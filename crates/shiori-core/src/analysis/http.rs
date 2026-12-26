//! Minimal HTTP/1.1 POST client used for provider calls.

use std::io::Read;
use std::io::Write;
use std::net::ToSocketAddrs;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crate::fault;

pub(super) const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn http_timeout() -> Duration {
    fault::http_timeout_override().unwrap_or(HTTP_TIMEOUT)
}

struct ParsedEndpoint {
    host: String,
    port: u16,
    authority: String,
    path: String,
}

fn parse_endpoint(endpoint: &str) -> Result<ParsedEndpoint, ()> {
    let rest = endpoint.strip_prefix("http://").ok_or(())?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, tail)) => (authority, format!("/{tail}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let Some((host, rest)) = stripped.split_once(']') else {
            return Err(());
        };
        let port = match rest.strip_prefix(':') {
            Some(port) => port.parse::<u16>().map_err(|_| ())?,
            None => 80,
        };
        (host.to_string(), port)
    } else if let Some((host, port)) = authority.split_once(':') {
        let port = port.parse::<u16>().map_err(|_| ())?;
        (host.to_string(), port)
    } else {
        (authority.to_string(), 80)
    };
    Ok(ParsedEndpoint {
        host,
        port,
        authority: authority.to_string(),
        path,
    })
}

pub(super) struct HttpResponse {
    pub(super) status: u16,
    pub(super) body: Vec<u8>,
    pub(super) response_bytes: usize,
}

#[derive(Debug)]
pub(super) enum HttpError {
    Unreachable,
    Timeout,
    ResponseTooLarge,
    Protocol,
}

pub(super) fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut output = Vec::new();
    loop {
        let Some(line_end) = data.windows(2).position(|w| w == b"\r\n") else {
            return Err(HttpError::Protocol);
        };
        let size_text = std::str::from_utf8(&data[..line_end]).map_err(|_| HttpError::Protocol)?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        if size_text.is_empty() {
            return Err(HttpError::Protocol);
        }
        let size = usize::from_str_radix(size_text, 16).map_err(|_| HttpError::Protocol)?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(output);
        }
        let Some(output_len) = output.len().checked_add(size) else {
            return Err(HttpError::ResponseTooLarge);
        };
        if output_len > MAX_RESPONSE_BYTES {
            return Err(HttpError::ResponseTooLarge);
        }
        let Some(chunk_end) = size.checked_add(2) else {
            return Err(HttpError::ResponseTooLarge);
        };
        if data.len() < chunk_end {
            return Err(HttpError::Protocol);
        }
        output.extend_from_slice(&data[..size]);
        if &data[size..chunk_end] != b"\r\n" {
            return Err(HttpError::Protocol);
        }
        data = &data[chunk_end..];
    }
}

fn remaining_before(deadline: Instant) -> Result<Duration, HttpError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(HttpError::Timeout);
    }
    Ok((deadline - now).max(Duration::from_millis(1)))
}

pub(super) fn http_post(
    endpoint: &str,
    body: &[u8],
    authorization: Option<&str>,
) -> Result<HttpResponse, HttpError> {
    let parsed = parse_endpoint(endpoint).map_err(|_| HttpError::Protocol)?;
    let address_text = if parsed.host.contains(':') {
        format!("[{}]:{}", parsed.host, parsed.port)
    } else {
        format!("{}:{}", parsed.host, parsed.port)
    };
    let addresses: Vec<SocketAddr> = address_text
        .to_socket_addrs()
        .map_err(|_| HttpError::Unreachable)?
        .collect();
    let deadline = Instant::now() + http_timeout();
    let mut stream = None;
    let mut last_error = HttpError::Unreachable;
    for address in addresses {
        let remaining = remaining_before(deadline)?;
        match TcpStream::connect_timeout(&address, remaining) {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                last_error = HttpError::Timeout;
            }
            Err(_) => {
                last_error = HttpError::Unreachable;
            }
        }
    }
    let Some(mut stream) = stream else {
        return Err(last_error);
    };
    let _ = stream.set_read_timeout(Some(remaining_before(deadline)?));
    let _ = stream.set_write_timeout(Some(remaining_before(deadline)?));
    let mut head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        parsed.path,
        parsed.authority,
        body.len()
    );
    if let Some(token) = authorization {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.set_write_timeout(Some(remaining_before(deadline)?));
    stream.write_all(head.as_bytes()).map_err(|error| {
        if matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            HttpError::Timeout
        } else {
            HttpError::Unreachable
        }
    })?;
    let _ = stream.set_write_timeout(Some(remaining_before(deadline)?));
    stream.write_all(body).map_err(|error| {
        if matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            HttpError::Timeout
        } else {
            HttpError::Unreachable
        }
    })?;
    stream.flush().map_err(|error| {
        if matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            HttpError::Timeout
        } else {
            HttpError::Unreachable
        }
    })?;

    let max_raw = MAX_RESPONSE_BYTES + 64 * 1024;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut header_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    loop {
        let remaining = remaining_before(deadline)?;
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if raw.len() > max_raw {
                    return Err(HttpError::ResponseTooLarge);
                }
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    header_end = Some(end);
                    let head_text = String::from_utf8_lossy(&raw[..pos]);
                    for line in head_text.lines().skip(1) {
                        if let Some((name, value)) = line.split_once(':') {
                            let name = name.trim().to_ascii_lowercase();
                            let value = value.trim().to_ascii_lowercase();
                            if name == "content-length" {
                                let length =
                                    value.parse::<usize>().map_err(|_| HttpError::Protocol)?;
                                if length > MAX_RESPONSE_BYTES {
                                    return Err(HttpError::ResponseTooLarge);
                                }
                                content_length = Some(length);
                            } else if name == "transfer-encoding" && value.contains("chunked") {
                                chunked = true;
                            }
                        }
                    }
                }
                if let Some(end) = header_end
                    && !chunked
                    && let Some(length) = content_length
                {
                    let Some(total) = end.checked_add(length) else {
                        return Err(HttpError::Protocol);
                    };
                    if raw.len() >= total {
                        break;
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(HttpError::Timeout);
            }
            Err(_) => return Err(HttpError::Unreachable),
        }
    }
    if Instant::now() >= deadline {
        return Err(HttpError::Timeout);
    }
    let Some(end) = header_end else {
        return Err(HttpError::Protocol);
    };
    let head_text = String::from_utf8_lossy(&raw[..end - 4]);
    let mut lines = head_text.lines();
    let Some(status_line) = lines.next() else {
        return Err(HttpError::Protocol);
    };
    let mut parts = status_line.split_whitespace();
    let _version = parts.next().ok_or(HttpError::Protocol)?;
    let status = parts
        .next()
        .and_then(|text| text.parse::<u16>().ok())
        .ok_or(HttpError::Protocol)?;
    let raw_body = &raw[end..];
    let response_bytes = raw_body.len();
    let body = if chunked {
        decode_chunked(raw_body)?
    } else if let Some(length) = content_length {
        if raw_body.len() < length {
            return Err(HttpError::Protocol);
        }
        raw_body[..length].to_vec()
    } else {
        raw_body.to_vec()
    };
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(HttpError::ResponseTooLarge);
    }
    Ok(HttpResponse {
        status,
        body,
        response_bytes,
    })
}
