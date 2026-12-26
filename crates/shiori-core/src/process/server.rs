//! Per-connection NDJSON framing and thread-per-connection dispatch.

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use shiori_api::{
    ApiError, ApiResponse, Channel, ErrorCode, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES,
};

use crate::process::dispatch::TransportKind;
use crate::process::endpoint::{Listener, Stream};
use crate::process::state::CoreState;

enum FrameRead {
    Frame(Vec<u8>),
    TooLarge,
    Timeout,
    Eof,
    Io(io::Error),
}

const READ_CHUNK: usize = 8192;
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_MAX_CONNECTIONS: usize = 128;
/// Wake read loops periodically so shutdown can close idle connections even
/// when their configured idle timeout is long.
const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy)]
pub(crate) struct ConnectionTimeouts {
    idle: Duration,
    write: Duration,
}

fn env_millis(name: &str, default: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or(default)
}

fn connection_timeouts() -> ConnectionTimeouts {
    ConnectionTimeouts {
        idle: env_millis("SHIORI_CONNECTION_IDLE_TIMEOUT_MS", DEFAULT_IDLE_TIMEOUT),
        write: env_millis("SHIORI_CONNECTION_WRITE_TIMEOUT_MS", DEFAULT_WRITE_TIMEOUT),
    }
}

fn max_connections() -> usize {
    std::env::var("SHIORI_MAX_CONNECTIONS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_CONNECTIONS)
}

fn read_frame(
    stream: &mut Stream,
    pending: &mut Vec<u8>,
    max: usize,
    idle: Duration,
    shutdown: &crate::process::shutdown::Shutdown,
) -> FrameRead {
    let deadline = Instant::now() + idle;
    loop {
        if let Some(position) = pending.iter().position(|byte| *byte == b'\n') {
            let line_len = position + 1;
            if line_len > max {
                pending.clear();
                return FrameRead::TooLarge;
            }
            let mut line: Vec<u8> = pending.drain(..line_len).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return FrameRead::Frame(line);
        }
        if pending.len() >= max {
            pending.clear();
            return FrameRead::TooLarge;
        }
        if shutdown.is_requested() {
            return FrameRead::Eof;
        }
        let now = Instant::now();
        if now >= deadline {
            return FrameRead::Timeout;
        }
        let remaining = deadline.saturating_duration_since(now);
        let slice = remaining
            .min(SHUTDOWN_POLL_INTERVAL)
            .max(Duration::from_millis(1));
        if let Err(error) = stream.set_read_timeout(Some(slice)) {
            return FrameRead::Io(error);
        }
        let mut chunk = [0u8; READ_CHUNK];
        match stream.read(&mut chunk) {
            Ok(0) => return FrameRead::Eof,
            Ok(read) => pending.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                if shutdown.is_requested() {
                    return FrameRead::Eof;
                }
                if Instant::now() >= deadline {
                    return FrameRead::Timeout;
                }
            }
            Err(error) => return FrameRead::Io(error),
        }
    }
}

fn send_response(stream: &mut Stream, response: &ApiResponse) -> io::Result<()> {
    let mut frame = serde_json::to_vec(response).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("response encode failed: {error}"),
        )
    })?;
    if frame.len() + 1 > MAX_RESPONSE_BYTES {
        let fallback = ApiResponse::failure(
            response.id.clone(),
            ApiError::new(ErrorCode::Internal, "response exceeds maximum size"),
        );
        frame = serde_json::to_vec(&fallback).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("response encode failed: {error}"),
            )
        })?;
    }
    frame.push(b'\n');
    stream.write_all(&frame)?;
    stream.flush()
}

fn log_response(channel: Channel, response: &ApiResponse, started: Instant) {
    let channel_name = match channel {
        Channel::Admin => "admin",
        Channel::Data => "data",
    };
    let mut fields: Vec<(&str, Value)> = vec![
        ("channel", Value::String(channel_name.to_string())),
        ("ok", Value::Bool(response.ok)),
        (
            "duration_ms",
            Value::from(started.elapsed().as_millis() as u64),
        ),
    ];
    if let Some(id) = &response.id {
        fields.push(("request_id", Value::String(id.clone())));
    }
    if let Some(error) = &response.error {
        fields.push(("error_code", Value::String(error.code.as_str().to_string())));
    }
    crate::process::log::info("request_completed", &fields);
}

pub(crate) fn handle_connection(
    state: Arc<CoreState>,
    channel: Channel,
    mut stream: Stream,
    timeouts: ConnectionTimeouts,
) {
    if let Err(error) = stream.set_write_timeout(Some(timeouts.write)) {
        crate::process::log::warn(
            "connection_write_timeout_set_failed",
            &[("detail", Value::String(error.to_string()))],
        );
    }
    let transport = if stream.is_tcp() {
        TransportKind::Tcp
    } else {
        TransportKind::Local
    };
    let mut pending = Vec::new();
    loop {
        if state.shutdown.is_requested() {
            break;
        }
        match read_frame(
            &mut stream,
            &mut pending,
            MAX_REQUEST_BYTES,
            timeouts.idle,
            &state.shutdown,
        ) {
            FrameRead::Frame(line) => {
                let guard = state.shutdown.enter();
                let started = Instant::now();
                let outcome = crate::process::dispatch::handle_line_on_with_peer(
                    &state,
                    channel,
                    transport,
                    &line,
                    Some(&|| stream.peer_closed()),
                );
                let write_result = send_response(&mut stream, &outcome.response);
                log_response(channel, &outcome.response, started);
                drop(guard);
                if let Err(error) = write_result {
                    if error.kind() != io::ErrorKind::BrokenPipe
                        && error.kind() != io::ErrorKind::ConnectionReset
                    {
                        crate::process::log::warn(
                            "response_write_failed",
                            &[
                                (
                                    "channel",
                                    Value::String(
                                        match channel {
                                            Channel::Admin => "admin",
                                            Channel::Data => "data",
                                        }
                                        .to_string(),
                                    ),
                                ),
                                ("detail", Value::String(error.to_string())),
                            ],
                        );
                    }
                    break;
                }
                if outcome.close_connection || state.shutdown.is_requested() {
                    break;
                }
            }
            FrameRead::TooLarge => {
                let guard = state.shutdown.enter();
                let started = Instant::now();
                let response = ApiResponse::failure(
                    None,
                    ApiError::new(ErrorCode::InvalidRequest, "request frame is too large")
                        .with_detail("reason", "frame_too_large")
                        .with_detail("max_bytes", MAX_REQUEST_BYTES as u64),
                );
                let _ = send_response(&mut stream, &response);
                log_response(channel, &response, started);
                drop(guard);
                break;
            }
            FrameRead::Timeout => break,
            FrameRead::Eof => break,
            FrameRead::Io(error) => {
                if error.kind() != io::ErrorKind::ConnectionReset {
                    crate::process::log::warn(
                        "connection_read_failed",
                        &[("detail", Value::String(error.to_string()))],
                    );
                }
                break;
            }
        }
    }
}

pub fn spawn_accept_loop(state: Arc<CoreState>, channel: Channel, listener: Listener) {
    let timeouts = connection_timeouts();
    let max_connections = max_connections();
    let result = thread::Builder::new()
        .name(match channel {
            Channel::Admin => "shiori-admin-accept".to_string(),
            Channel::Data => "shiori-data-accept".to_string(),
        })
        .spawn(move || {
            let shutdown = state.shutdown.clone();
            while let Some(stream) = listener.accept(&shutdown) {
                if shutdown.is_requested() {
                    break;
                }
                let Some(connection_guard) = shutdown.try_register_connection(max_connections)
                else {
                    crate::process::log::warn(
                        "connection_limit_reached",
                        &[
                            (
                                "channel",
                                Value::String(
                                    match channel {
                                        Channel::Admin => "admin",
                                        Channel::Data => "data",
                                    }
                                    .to_string(),
                                ),
                            ),
                            ("limit", Value::from(max_connections as u64)),
                        ],
                    );
                    drop(stream);
                    continue;
                };
                let connection_state = state.clone();
                let spawn_result = thread::Builder::new()
                    .name("shiori-connection".to_string())
                    .spawn(move || {
                        let _guard = connection_guard;
                        handle_connection(connection_state, channel, stream, timeouts);
                    });
                if let Err(error) = spawn_result {
                    crate::process::log::error(
                        "connection_thread_spawn_failed",
                        &[("detail", Value::String(error.to_string()))],
                    );
                }
            }
        });
    if let Err(error) = result {
        crate::process::log::error(
            "accept_thread_spawn_failed",
            &[
                (
                    "channel",
                    Value::String(
                        match channel {
                            Channel::Admin => "admin",
                            Channel::Data => "data",
                        }
                        .to_string(),
                    ),
                ),
                ("detail", Value::String(error.to_string())),
            ],
        );
    }
}
