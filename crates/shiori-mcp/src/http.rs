//! Authenticated loopback HTTP transport for the MCP adapter
//! (docs/contracts/mcp.md §1.2–§1.4).

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use shiori_api::{ApiError, ErrorCode};

use crate::server::{McpServer, ServerConfig, is_server_notification, rpc_error};

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_BATCH_ITEMS: usize = 32;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;
const WWW_AUTHENTICATE: &str = "Bearer realm=\"shiori-mcp\"";

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_signal: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    let handler = handle_shutdown_signal as *const () as usize as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
}

#[derive(Clone, Debug)]
pub struct AllowedOrigin {
    scheme: String,
    host: String,
    port: u16,
    canonical: String,
}

impl AllowedOrigin {
    pub fn canonical(&self) -> &str {
        &self.canonical
    }
}

/// Parses `IP:PORT` where the IP is a literal loopback address.
pub fn parse_listen(value: &str) -> Result<SocketAddr, ()> {
    let address: SocketAddr = value.parse().map_err(|_| ())?;
    if !address.ip().is_loopback() {
        return Err(());
    }
    Ok(address)
}

/// Parses an allowed Origin (`scheme://host[:port]`) without path, query,
/// fragment, userinfo or wildcard.
pub fn parse_allowed_origin(value: &str) -> Result<AllowedOrigin, ()> {
    let (scheme, host, port) = parse_origin(value)?;
    let default_port = default_port(&scheme);
    let canonical = if port == default_port {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    };
    Ok(AllowedOrigin {
        scheme,
        host,
        port,
        canonical,
    })
}

fn default_port(scheme: &str) -> u16 {
    if scheme == "http" { 80 } else { 443 }
}

fn parse_origin(value: &str) -> Result<(String, String, u16), ()> {
    if value.is_empty()
        || !value.is_ascii()
        || value
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(());
    }
    let (scheme_raw, rest) = value.split_once("://").ok_or(())?;
    if !scheme_raw.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return Err(());
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(());
    }
    if rest.is_empty() || rest.contains(['/', '?', '#', '@', '*', '\\', ',']) {
        return Err(());
    }
    let (host, port_text) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let (inside, tail) = after_bracket.split_once(']').ok_or(())?;
        if inside.is_empty() || !inside.contains(':') {
            return Err(());
        }
        let address: Ipv6Addr = inside.parse().map_err(|_| ())?;
        let port_text = if tail.is_empty() {
            None
        } else if let Some(port) = tail.strip_prefix(':') {
            if port.is_empty() {
                return Err(());
            }
            Some(port)
        } else {
            return Err(());
        };
        (format!("[{}]", address), port_text)
    } else {
        if rest.contains(['[', ']']) {
            return Err(());
        }
        let (host_raw, port_text) = match rest.split_once(':') {
            Some((host, port)) => {
                if host.is_empty() || port.is_empty() || port.contains(':') {
                    return Err(());
                }
                (host, Some(port))
            }
            None => (rest, None),
        };
        if host_raw.is_empty()
            || !host_raw
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        {
            return Err(());
        }
        (host_raw.to_ascii_lowercase(), port_text)
    };
    let port = match port_text {
        None => default_port(&scheme),
        Some(text) => {
            if !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(());
            }
            let parsed: u32 = text.parse().map_err(|_| ())?;
            if parsed == 0 || parsed > 65535 {
                return Err(());
            }
            parsed as u16
        }
    };
    Ok((scheme, host, port))
}

pub struct HttpOptions {
    pub config: ServerConfig,
    pub listen: SocketAddr,
    pub allowed_origins: Vec<AllowedOrigin>,
    pub ready_file: Option<PathBuf>,
}

struct HostMatcher {
    port: u16,
    extra_ipv4: Option<String>,
}

impl HostMatcher {
    fn new(bound: SocketAddr) -> Self {
        let extra_ipv4 = match bound.ip() {
            IpAddr::V4(ip) if ip != Ipv4Addr::new(127, 0, 0, 1) => Some(ip.to_string()),
            _ => None,
        };
        Self {
            port: bound.port(),
            extra_ipv4,
        }
    }

    fn matches(&self, value: &str) -> bool {
        if value.is_empty()
            || value != value.trim()
            || value.contains([',', '/', '\\'])
            || value
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return false;
        }
        let (host, port_text) = if let Some(rest) = value.strip_prefix('[') {
            let Some((host, tail)) = rest.split_once(']') else {
                return false;
            };
            let Some(port_text) = tail.strip_prefix(':') else {
                return false;
            };
            if host.is_empty() || !host.contains(':') {
                return false;
            }
            (format!("[{}]", host.to_ascii_lowercase()), port_text)
        } else {
            let Some((host, port_text)) = value.rsplit_once(':') else {
                return false;
            };
            if host.is_empty()
                || host.contains(':')
                || host.contains(['[', ']'])
                || !host
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
            {
                return false;
            }
            (host.to_ascii_lowercase(), port_text)
        };
        if port_text.is_empty()
            || !port_text.bytes().all(|byte| byte.is_ascii_digit())
            || port_text != self.port.to_string()
        {
            return false;
        }
        if host == "localhost" || host == "127.0.0.1" || host == "[::1]" {
            return true;
        }
        self.extra_ipv4.as_ref().is_some_and(|extra| host == *extra)
    }
}

struct HttpState {
    token: String,
    host: HostMatcher,
    allowed_origins: Vec<AllowedOrigin>,
    server: Mutex<McpServer>,
}

struct ReadyFileGuard {
    path: PathBuf,
}

impl Drop for ReadyFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Workspace mode uses a process-level bearer token independent of any Core
/// session token. An explicit `SHIORI_MCP_HTTP_TOKEN` is honoured (and never
/// written to the ready-file); otherwise a high-entropy token is generated and
/// exposed only through the private ready-file `token` field.
fn workspace_http_token() -> Result<(String, bool), ()> {
    if let Ok(value) = std::env::var("SHIORI_MCP_HTTP_TOKEN") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Ok((trimmed.to_string(), false));
        }
    }
    let first = uuid::Uuid::new_v4().simple().to_string();
    let second = uuid::Uuid::new_v4().simple().to_string();
    Ok((format!("shiori_mcp_{first}{second}"), true))
}

/// Runs the HTTP listener until a shutdown signal or a fatal accept error.
pub fn serve(options: HttpOptions) -> i32 {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    install_signal_handlers();
    let (bearer_token, expose_token) = match &options.config {
        ServerConfig::Single(core) => {
            let token = match core.resolve_http_token() {
                Ok(token) => token,
                Err(_) => {
                    eprintln!("shiori-mcp: failed to open session with Core");
                    return 1;
                }
            };
            (token, core.is_auto())
        }
        ServerConfig::Workspace(_) => match workspace_http_token() {
            Ok(pair) => pair,
            Err(_) => {
                eprintln!("shiori-mcp: failed to initialize workspace HTTP token");
                return 1;
            }
        },
    };
    let listener = match TcpListener::bind(options.listen) {
        Ok(listener) => listener,
        Err(_) => {
            eprintln!("shiori-mcp: failed to bind listen address");
            return 1;
        }
    };
    let bound = match listener.local_addr() {
        Ok(bound) => bound,
        Err(_) => {
            eprintln!("shiori-mcp: failed to read listen address");
            return 1;
        }
    };
    let display_host = match bound.ip() {
        IpAddr::V4(ip) => format!("{ip}"),
        IpAddr::V6(ip) => format!("[{ip}]"),
    };
    eprintln!(
        "shiori-mcp: listening on http://{display_host}:{}/mcp",
        bound.port()
    );
    let allowed_origin_values: Vec<String> = options
        .allowed_origins
        .iter()
        .map(|origin| origin.canonical().to_string())
        .collect();
    let mut ready_guard: Option<ReadyFileGuard> = None;
    if let Some(path) = options.ready_file {
        let token = expose_token.then_some(bearer_token.as_str());
        if write_ready_file(&path, bound, &allowed_origin_values, token).is_err() {
            eprintln!("shiori-mcp: failed to write ready file");
            return 1;
        }
        ready_guard = Some(ReadyFileGuard { path });
    }
    if listener.set_nonblocking(true).is_err() {
        eprintln!("shiori-mcp: failed to configure listener");
        return 1;
    }
    let state = Arc::new(HttpState {
        token: bearer_token,
        host: HostMatcher::new(bound),
        allowed_origins: options.allowed_origins,
        server: Mutex::new(McpServer::new(options.config)),
    });
    let mut handles: Vec<thread::JoinHandle<()>> = Vec::new();
    let mut exit_code = 0;
    loop {
        if SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, _peer)) => {
                let _ = stream.set_nonblocking(false);
                handles.retain(|handle| !handle.is_finished());
                let shared = Arc::clone(&state);
                if let Ok(handle) = thread::Builder::new()
                    .name("shiori-mcp-http".to_string())
                    .spawn(move || handle_connection(stream, shared))
                {
                    handles.push(handle);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => {
                eprintln!("shiori-mcp: accept failed");
                exit_code = 1;
                break;
            }
        }
    }
    drop(listener);
    drop(handles);
    drop(ready_guard);
    exit_code
}

fn write_ready_file(
    path: &Path,
    bound: SocketAddr,
    origins: &[String],
    token: Option<&str>,
) -> io::Result<()> {
    let host = bound.ip().to_string();
    let listen = bound.to_string();
    let origins_json = serde_json::to_string(origins).map_err(io::Error::other)?;
    let host_json = serde_json::to_string(&host).map_err(io::Error::other)?;
    let listen_json = serde_json::to_string(&listen).map_err(io::Error::other)?;
    let token_field = match token {
        Some(token) => format!(
            ",\"token\":{}",
            serde_json::to_string(token).map_err(io::Error::other)?
        ),
        None => String::new(),
    };
    // Keys are emitted in UTF-8 byte order with no whitespace or trailing newline.
    let body = format!(
        "{{\"allowed_origins\":{origins_json},\"host\":{host_json},\"listen\":{listen_json},\"pid\":{},\"port\":{}{token_field},\"transport\":\"http\"}}",
        std::process::id(),
        bound.port()
    );
    write_atomic_private(path, body.as_bytes())
}

fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid ready file name"))?;
    let temp_path = parent.join(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write_result = (|| -> io::Result<()> {
        let mut file = options.open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        match fs::rename(&temp_path, path) {
            Ok(()) => Ok(()),
            Err(error) => {
                #[cfg(windows)]
                {
                    if path.exists() {
                        let _ = fs::remove_file(path);
                        if fs::rename(&temp_path, path).is_ok() {
                            return Ok(());
                        }
                    }
                }
                Err(error)
            }
        }
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn handle_connection(stream: TcpStream, state: Arc<HttpState>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let read_stream = match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    };
    let mut reader = BufReader::new(read_stream);
    let mut writer = stream;
    let head = match read_head(&mut reader) {
        Ok(Some(head)) => head,
        Ok(None) => return,
        Err(()) => {
            let response = api_error_response(
                400,
                "Bad Request",
                invalid_request("invalid_request", "invalid HTTP request"),
                Vec::new(),
            );
            write_response(&mut writer, response);
            drop(reader);
            drain_after_error_response(&mut writer);
            return;
        }
    };
    let response = process_request(&mut writer, &mut reader, head, &state);
    let status = response.status;
    write_response(&mut writer, response);
    if status != 200 && status != 202 {
        drop(reader);
        drain_after_error_response(&mut writer);
    }
}

/// Drains an unread request body after an early error response so closing the
/// socket does not reset the connection before the client reads the response.
fn drain_after_error_response(stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut buffer = [0u8; 8192];
    let mut total = 0usize;
    loop {
        if total >= 8 * 1024 * 1024 {
            break;
        }
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => total += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

struct RequestHead {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

fn read_head(reader: &mut BufReader<TcpStream>) -> Result<Option<RequestHead>, ()> {
    let mut total = 0usize;
    let Some(first_line) = read_header_line(reader, &mut total)? else {
        return Ok(None);
    };
    let first_line = first_line.trim_end_matches(['\r', '\n']);
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    if parts.len() != 3 {
        return Err(());
    }
    if parts[2] != "HTTP/1.1" && parts[2] != "HTTP/1.0" {
        return Err(());
    }
    let method = parts[0].to_string();
    let target = parts[1].to_string();
    let mut headers = Vec::new();
    loop {
        let Some(line) = read_header_line(reader, &mut total)? else {
            return Err(());
        };
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(());
        };
        let name = name.trim();
        if name.is_empty()
            || name
                .bytes()
                .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        {
            return Err(());
        }
        let value = value.trim_matches(|character| character == ' ' || character == '\t');
        headers.push((name.to_ascii_lowercase(), value.to_string()));
    }
    Ok(Some(RequestHead {
        method,
        target,
        headers,
    }))
}

fn read_header_line(
    reader: &mut BufReader<TcpStream>,
    total: &mut usize,
) -> Result<Option<String>, ()> {
    let mut buffer = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(()),
        };
        if available.is_empty() {
            if buffer.is_empty() {
                return Ok(None);
            }
            return Err(());
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            let take = position + 1;
            if *total + take > MAX_HEADER_BYTES || buffer.len() + take > MAX_HEADER_LINE_BYTES {
                return Err(());
            }
            buffer.extend_from_slice(&available[..take]);
            reader.consume(take);
            *total += take;
            return String::from_utf8(buffer).map(Some).map_err(|_| ());
        }
        let take = available.len();
        if *total + take > MAX_HEADER_BYTES || buffer.len() + take > MAX_HEADER_LINE_BYTES {
            return Err(());
        }
        buffer.extend_from_slice(available);
        reader.consume(take);
        *total += take;
    }
}

fn read_chunk_line(reader: &mut BufReader<TcpStream>) -> Result<String, ()> {
    let mut buffer = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(()),
        };
        if available.is_empty() {
            return Err(());
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            let take = position + 1;
            if buffer.len() + take > MAX_CHUNK_LINE_BYTES {
                return Err(());
            }
            buffer.extend_from_slice(&available[..take]);
            reader.consume(take);
            return String::from_utf8(buffer).map_err(|_| ());
        }
        let take = available.len();
        if buffer.len() + take > MAX_CHUNK_LINE_BYTES {
            return Err(());
        }
        buffer.extend_from_slice(available);
        reader.consume(take);
    }
}

enum BodyReadError {
    TooLarge,
    Invalid,
}

fn read_chunked_body(reader: &mut BufReader<TcpStream>) -> Result<Vec<u8>, BodyReadError> {
    let mut body = Vec::new();
    loop {
        let line = read_chunk_line(reader).map_err(|_| BodyReadError::Invalid)?;
        let line = line.trim_end_matches(['\r', '\n']);
        let size_text = line.split(';').next().unwrap_or("").trim();
        if size_text.is_empty() || !size_text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(BodyReadError::Invalid);
        }
        let size = match u128::from_str_radix(size_text, 16) {
            Ok(size) => size,
            Err(_) => return Err(BodyReadError::TooLarge),
        };
        if size == 0 {
            loop {
                let trailer = read_chunk_line(reader).map_err(|_| BodyReadError::Invalid)?;
                if trailer.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            return Ok(body);
        }
        let total = (body.len() as u128)
            .checked_add(size)
            .ok_or(BodyReadError::TooLarge)?;
        if total > MAX_BODY_BYTES as u128 {
            return Err(BodyReadError::TooLarge);
        }
        let mut chunk = vec![0u8; size as usize];
        reader
            .read_exact(&mut chunk)
            .map_err(|_| BodyReadError::Invalid)?;
        body.extend_from_slice(&chunk);
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|_| BodyReadError::Invalid)?;
        if &crlf != b"\r\n" {
            return Err(BodyReadError::Invalid);
        }
    }
}

struct HttpResponse {
    status: u16,
    reason: &'static str,
    headers: Vec<(&'static str, String)>,
    body: Option<Vec<u8>>,
}

impl HttpResponse {
    fn new(
        status: u16,
        reason: &'static str,
        headers: Vec<(&'static str, String)>,
        body: Option<Vec<u8>>,
    ) -> Self {
        Self {
            status,
            reason,
            headers,
            body,
        }
    }

    fn json(status: u16, reason: &'static str, value: &Value) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_else(|_| b"null".to_vec());
        Self::new(
            status,
            reason,
            vec![("Content-Type", "application/json".to_string())],
            Some(body),
        )
    }
}

fn write_response(stream: &mut TcpStream, response: HttpResponse) {
    let body = response.body.unwrap_or_default();
    let mut head = format!("HTTP/1.1 {} {}\r\n", response.status, response.reason);
    let mut has_content_length = false;
    for (name, value) in response.headers {
        if name.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        head.push_str(name);
        head.push_str(": ");
        head.push_str(&value);
        head.push_str("\r\n");
    }
    if !has_content_length {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("Connection: close\r\n\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    if !body.is_empty() && stream.write_all(&body).is_err() {
        return;
    }
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn header_values<'a>(headers: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    headers
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

fn invalid_request(reason: &str, message: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message).with_detail("reason", reason)
}

fn api_error_response(
    status: u16,
    reason: &'static str,
    error: ApiError,
    extra_headers: Vec<(&'static str, String)>,
) -> HttpResponse {
    let mut headers = vec![("Content-Type", "application/json".to_string())];
    headers.extend(extra_headers);
    let body = json!({ "error": error });
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"null".to_vec());
    HttpResponse::new(status, reason, headers, Some(bytes))
}

fn payload_too_large() -> HttpResponse {
    let error = invalid_request("payload_too_large", "payload too large")
        .with_detail("max_bytes", MAX_BODY_BYTES as u64);
    api_error_response(413, "Payload Too Large", error, Vec::new())
}

fn unauthorized(reason: &str, message: &str) -> HttpResponse {
    let error = ApiError::new(ErrorCode::Unauthenticated, message).with_detail("reason", reason);
    api_error_response(
        401,
        "Unauthorized",
        error,
        vec![("WWW-Authenticate", WWW_AUTHENTICATE.to_string())],
    )
}

fn rpc_http_error(status: u16, reason: &'static str, value: Value) -> HttpResponse {
    HttpResponse::json(status, reason, &value)
}

enum BodyFraming {
    Length(u64),
    Chunked,
}

fn body_framing(headers: &[(String, String)]) -> Result<BodyFraming, ()> {
    let transfer_encodings = header_values(headers, "transfer-encoding");
    let content_lengths = header_values(headers, "content-length");
    if !transfer_encodings.is_empty() {
        if !content_lengths.is_empty() {
            return Err(());
        }
        if transfer_encodings.len() != 1
            || !transfer_encodings[0].trim().eq_ignore_ascii_case("chunked")
        {
            return Err(());
        }
        return Ok(BodyFraming::Chunked);
    }
    if content_lengths.is_empty() {
        return Ok(BodyFraming::Length(0));
    }
    if content_lengths.len() != 1 {
        return Err(());
    }
    let text = content_lengths[0].trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    let length: u64 = text.parse().map_err(|_| ())?;
    Ok(BodyFraming::Length(length))
}

fn content_type_is_json(value: &str) -> bool {
    let mut parts = value.split(';');
    let media_type = parts.next().unwrap_or("").trim();
    if !media_type.eq_ignore_ascii_case("application/json") {
        return false;
    }
    let mut charset_seen = false;
    for parameter in parts {
        let parameter = parameter.trim();
        if parameter.is_empty() {
            return false;
        }
        let Some((name, value)) = parameter.split_once('=') else {
            return false;
        };
        if !name.trim().eq_ignore_ascii_case("charset") || charset_seen {
            return false;
        }
        let charset = value.trim().trim_matches('"');
        if !charset.eq_ignore_ascii_case("utf-8") {
            return false;
        }
        charset_seen = true;
    }
    true
}

struct AcceptInfo {
    accepts_json: bool,
    accepts_sse: bool,
}

impl AcceptInfo {
    fn any_allowed(&self) -> bool {
        self.accepts_json || self.accepts_sse
    }
}

fn parse_accept(headers: &[(String, String)]) -> AcceptInfo {
    let values = header_values(headers, "accept");
    if values.is_empty() {
        return AcceptInfo {
            accepts_json: true,
            accepts_sse: true,
        };
    }
    let mut info = AcceptInfo {
        accepts_json: false,
        accepts_sse: false,
    };
    for value in values {
        for part in value.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let mut segments = part.split(';');
            let media_type = segments.next().unwrap_or("").trim().to_ascii_lowercase();
            let mut quality = 1.0f32;
            for parameter in segments {
                let parameter = parameter.trim();
                if parameter.is_empty() {
                    continue;
                }
                if let Some((name, value)) = parameter.split_once('=')
                    && name.trim().eq_ignore_ascii_case("q")
                {
                    let quality_text = value.trim().trim_matches('"');
                    quality = quality_text.parse::<f32>().unwrap_or(0.0);
                }
            }
            if quality.is_nan() || quality <= 0.0 {
                continue;
            }
            match media_type.as_str() {
                "application/json" => info.accepts_json = true,
                "text/event-stream" => info.accepts_sse = true,
                "*/*" => {
                    info.accepts_json = true;
                    info.accepts_sse = true;
                }
                _ => {}
            }
        }
    }
    info
}

enum AuthFailure {
    Missing,
    Invalid,
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left_byte, right_byte) in left.iter().zip(right) {
        difference |= left_byte ^ right_byte;
    }
    difference == 0
}

fn check_authorization(
    headers: &[(String, String)],
    expected_token: &str,
) -> Result<(), AuthFailure> {
    let values = header_values(headers, "authorization");
    if values.is_empty() {
        return Err(AuthFailure::Missing);
    }
    if values.len() > 1 {
        return Err(AuthFailure::Invalid);
    }
    let value = values[0].trim();
    if value.is_empty() {
        return Err(AuthFailure::Missing);
    }
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.len() != 2 || !parts[0].eq_ignore_ascii_case("bearer") || parts[1].is_empty() {
        return Err(AuthFailure::Invalid);
    }
    if constant_time_eq(parts[1].as_bytes(), expected_token.as_bytes()) {
        Ok(())
    } else {
        Err(AuthFailure::Invalid)
    }
}

fn origin_not_allowed() -> HttpResponse {
    api_error_response(
        403,
        "Forbidden",
        invalid_request("origin_not_allowed", "origin not allowed"),
        Vec::new(),
    )
}

fn check_origin(headers: &[(String, String)], allowed: &[AllowedOrigin]) -> Option<HttpResponse> {
    let origins = header_values(headers, "origin");
    if origins.is_empty() {
        return None;
    }
    if origins.len() != 1 {
        return Some(origin_not_allowed());
    }
    match parse_origin(origins[0]) {
        Ok((scheme, host, port))
            if allowed.iter().any(|origin| {
                origin.scheme == scheme && origin.host == host && origin.port == port
            }) =>
        {
            None
        }
        _ => Some(origin_not_allowed()),
    }
}

fn is_tool_method(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|object| object.get("method"))
        .and_then(Value::as_str)
        .is_some_and(|method| method == "tools/list" || method == "tools/call")
}

fn process_request(
    writer: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    head: RequestHead,
    state: &HttpState,
) -> HttpResponse {
    // 1. Path.
    if head.target != "/mcp" {
        return api_error_response(
            404,
            "Not Found",
            ApiError::new(ErrorCode::NotFound, "resource not found"),
            Vec::new(),
        );
    }
    // 2. Method.
    if head.method != "POST" {
        return api_error_response(
            405,
            "Method Not Allowed",
            invalid_request("method_not_allowed", "method not allowed"),
            vec![("Allow", "POST".to_string())],
        );
    }
    // 3. Host.
    let hosts = header_values(&head.headers, "host");
    if hosts.len() != 1 || !state.host.matches(hosts[0]) {
        return api_error_response(
            403,
            "Forbidden",
            invalid_request("host_not_allowed", "host not allowed"),
            Vec::new(),
        );
    }
    // 4. Origin.
    if let Some(response) = check_origin(&head.headers, &state.allowed_origins) {
        return response;
    }
    // 5-6. Authorization.
    match check_authorization(&head.headers, &state.token) {
        Ok(()) => {}
        Err(AuthFailure::Missing) => return unauthorized("missing_token", "missing token"),
        Err(AuthFailure::Invalid) => return unauthorized("invalid_token", "invalid token"),
    }
    // 7. Content-Type.
    let content_types = header_values(&head.headers, "content-type");
    if content_types.len() != 1 || !content_type_is_json(content_types[0]) {
        return api_error_response(
            415,
            "Unsupported Media Type",
            invalid_request("unsupported_media_type", "unsupported media type"),
            Vec::new(),
        );
    }
    // 8. Accept.
    let accept = parse_accept(&head.headers);
    if !accept.any_allowed() {
        return api_error_response(
            406,
            "Not Acceptable",
            invalid_request("not_acceptable", "not acceptable"),
            Vec::new(),
        );
    }
    // 9. Body framing and size.
    let framing = match body_framing(&head.headers) {
        Ok(framing) => framing,
        Err(()) => {
            return api_error_response(
                400,
                "Bad Request",
                invalid_request("invalid_request", "invalid request framing"),
                Vec::new(),
            );
        }
    };
    match &framing {
        BodyFraming::Length(length) if *length > MAX_BODY_BYTES as u64 => {
            return payload_too_large();
        }
        _ => {}
    }
    let expects_continue = header_values(&head.headers, "expect")
        .iter()
        .any(|value| value.trim().eq_ignore_ascii_case("100-continue"));
    if expects_continue
        && writer
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .and_then(|()| writer.flush())
            .is_err()
    {
        return HttpResponse::new(500, "Internal Server Error", Vec::new(), None);
    }
    let body = match framing {
        BodyFraming::Length(length) => {
            let mut body = vec![0u8; length as usize];
            if reader.read_exact(&mut body).is_err() {
                return rpc_http_error(
                    400,
                    "Bad Request",
                    rpc_error(Value::Null, -32700, "Parse error", None),
                );
            }
            body
        }
        BodyFraming::Chunked => match read_chunked_body(reader) {
            Ok(body) => body,
            Err(BodyReadError::TooLarge) => return payload_too_large(),
            Err(BodyReadError::Invalid) => {
                return rpc_http_error(
                    400,
                    "Bad Request",
                    rpc_error(Value::Null, -32700, "Parse error", None),
                );
            }
        },
    };
    // 10. JSON syntax / UTF-8.
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return rpc_http_error(
                400,
                "Bad Request",
                rpc_error(Value::Null, -32700, "Parse error", None),
            );
        }
    };
    // 11. Top-level shape and batch limits.
    let (is_batch, input) = match parsed {
        value @ Value::Object(_) => (false, Input::Single(value)),
        Value::Array(items) => {
            if items.is_empty() {
                return rpc_http_error(
                    400,
                    "Bad Request",
                    rpc_error(Value::Null, -32600, "Invalid Request", None),
                );
            }
            if items.len() > MAX_BATCH_ITEMS {
                return rpc_http_error(
                    400,
                    "Bad Request",
                    rpc_error(
                        Value::Null,
                        -32600,
                        "Invalid Request",
                        Some(json!({ "reason": "batch_too_large", "max_batch": MAX_BATCH_ITEMS })),
                    ),
                );
            }
            (true, Input::Batch(items))
        }
        _ => {
            return rpc_http_error(
                400,
                "Bad Request",
                rpc_error(Value::Null, -32600, "Invalid Request", None),
            );
        }
    };
    // 12. Methods that can emit server notifications require SSE support.
    let contains_tool_method = match &input {
        Input::Single(value) => is_tool_method(value),
        Input::Batch(items) => items.iter().any(is_tool_method),
    };
    if contains_tool_method && !accept.accepts_sse {
        let error = invalid_request("not_acceptable", "not acceptable")
            .with_detail("required_media_type", "text/event-stream");
        return api_error_response(406, "Not Acceptable", error, Vec::new());
    }
    let mut messages = Vec::new();
    match input {
        Input::Single(value) => {
            let mut server = state
                .server
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            messages.extend(server.handle_value(value, false));
        }
        Input::Batch(items) => {
            let mut server = state
                .server
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for item in items {
                messages.extend(server.handle_value(item, true));
            }
        }
    }
    if messages.is_empty() {
        return HttpResponse::new(202, "Accepted", Vec::new(), None);
    }
    if messages.iter().any(is_server_notification) {
        let mut body = Vec::new();
        for message in &messages {
            let serialized = serde_json::to_string(message).unwrap_or_else(|_| "null".to_string());
            body.extend_from_slice(b"event: message\ndata: ");
            body.extend_from_slice(serialized.as_bytes());
            body.extend_from_slice(b"\n\n");
        }
        return HttpResponse::new(
            200,
            "OK",
            vec![
                ("Content-Type", "text/event-stream".to_string()),
                ("Cache-Control", "no-cache".to_string()),
            ],
            Some(body),
        );
    }
    let response_value = if is_batch {
        Value::Array(messages)
    } else {
        messages.into_iter().next().unwrap_or(Value::Null)
    };
    HttpResponse::json(200, "OK", &response_value)
}

enum Input {
    Single(Value),
    Batch(Vec<Value>),
}
