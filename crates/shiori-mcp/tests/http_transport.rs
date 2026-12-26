mod common;

use base64::Engine as _;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{
    Fixture, McpClient, VisualStub, analyze_visual, clear_mcp_env, configure_visual_provider,
    insert_job_row, issue_session, sibling_bin,
};
use serde_json::{Value, json};
use shiori_api::{
    ApiClient, AssetGetRequest, AssetsGetParams, CapabilityTier, IssueSessionParams,
    IssueSessionResult, PrincipalKind, PrincipalRef, RevokeSessionParams, SessionListParams,
    SessionQuota, SetTierParams,
};

const ALL_TOOLS: [&str; 21] = [
    "search_assets",
    "get_assets",
    "get_previews",
    "read_content",
    "list_facets",
    "get_job",
    "update_metadata",
    "update_collections",
    "import_assets",
    "replace_asset_content",
    "set_frame_structure",
    "move_assets",
    "delete_assets",
    "restore_assets",
    "export_assets",
    "find_similar",
    "manage_candidates",
    "cancel_job",
    "get_capabilities",
    "get_rights",
    "inspect_content",
];

const READ_TOOLS: [&str; 6] = [
    "search_assets",
    "get_assets",
    "get_previews",
    "read_content",
    "list_facets",
    "get_job",
];

const METADATA_TOOLS: [&str; 2] = ["update_metadata", "update_collections"];

const CONTENT_TOOLS: [&str; 6] = [
    "import_assets",
    "replace_asset_content",
    "set_frame_structure",
    "move_assets",
    "delete_assets",
    "restore_assets",
];

fn visible_tools_for(tier: CapabilityTier) -> Vec<&'static str> {
    let mut tools: Vec<&'static str> = READ_TOOLS.to_vec();
    if matches!(
        tier,
        CapabilityTier::MetadataWrite | CapabilityTier::FullContentWrite
    ) {
        tools.extend(METADATA_TOOLS);
    }
    if tier == CapabilityTier::FullContentWrite {
        tools.extend(CONTENT_TOOLS);
    }
    tools.push("export_assets");
    tools.extend([
        "find_similar",
        "manage_candidates",
        "cancel_job",
        "get_capabilities",
        "get_rights",
        "inspect_content",
    ]);
    tools
}

struct RawRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct RawResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn has_header(&self, name: &str) -> bool {
        self.header(name).is_some()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|error| {
            panic!(
                "response body is not JSON ({error}): {:?}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

fn host_header(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), addr.port()),
        SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), addr.port()),
    }
}

fn set_header(request: &mut RawRequest, name: &str, value: &str) {
    request
        .headers
        .retain(|(header, _)| !header.eq_ignore_ascii_case(name));
    request.headers.push((name.to_string(), value.to_string()));
}

fn remove_header(request: &mut RawRequest, name: &str) {
    request
        .headers
        .retain(|(header, _)| !header.eq_ignore_ascii_case(name));
}

fn add_header(request: &mut RawRequest, name: &str, value: &str) {
    request.headers.push((name.to_string(), value.to_string()));
}

fn default_post_at(addr: SocketAddr, token: &str, body: &Value) -> RawRequest {
    let bytes = serde_json::to_vec(body).expect("encode json request");
    RawRequest {
        method: "POST".to_string(),
        target: "/mcp".to_string(),
        headers: vec![
            ("Host".to_string(), host_header(addr)),
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
            ("Authorization".to_string(), format!("Bearer {token}")),
            ("Content-Length".to_string(), bytes.len().to_string()),
        ],
        body: bytes,
    }
}

fn raw_post_at(addr: SocketAddr, token: &str, body: Vec<u8>) -> RawRequest {
    let length = body.len();
    let mut request = default_post_at(addr, token, &json!(null));
    request.body = body;
    set_header(&mut request, "Content-Length", &length.to_string());
    request
}

fn send_raw(addr: SocketAddr, request: &RawRequest) -> RawResponse {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .unwrap_or_else(|error| panic!("connect {addr}: {error}"));
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(15)))
        .expect("write timeout");
    let mut payload = Vec::new();
    payload.extend_from_slice(
        format!("{} {} HTTP/1.1\r\n", request.method, request.target).as_bytes(),
    );
    for (name, value) in &request.headers {
        payload.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    payload.extend_from_slice(b"\r\n");
    payload.extend_from_slice(&request.body);
    let write_result = stream.write_all(&payload).and_then(|()| stream.flush());
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .unwrap_or_else(|error| panic!("read response: {error}"));
    assert!(
        write_result.is_ok() || !response.is_empty(),
        "write failed without response: {write_result:?}"
    );
    parse_response(&response)
}

fn parse_response(bytes: &[u8]) -> RawResponse {
    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or_else(|| {
            panic!(
                "response has no header terminator: {:?}",
                String::from_utf8_lossy(bytes)
            )
        });
    let head = String::from_utf8(bytes[..split].to_vec()).expect("response head utf8");
    let body = bytes[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let parts: Vec<&str> = status_line.split_whitespace().collect();
    assert!(parts.len() >= 2, "bad status line: {status_line:?}");
    assert!(
        parts[0].starts_with("HTTP/1."),
        "bad protocol: {status_line:?}"
    );
    let status: u16 = parts[1].parse().expect("status code");
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .unwrap_or_else(|| panic!("bad header line: {line:?}"));
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let response = RawResponse {
        status,
        headers,
        body,
    };
    if let Some(length) = response.header("content-length") {
        let expected: usize = length.parse().expect("content-length number");
        assert_eq!(
            response.body.len(),
            expected,
            "content-length mismatch: {:?}",
            response.headers
        );
    }
    response
}

fn rpc_request(id: Value, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn rpc_notification(method: &str) -> Value {
    json!({ "jsonrpc": "2.0", "method": method })
}

fn http_rpc_at(addr: SocketAddr, token: &str, body: &Value) -> Value {
    let response = send_raw(addr, &default_post_at(addr, token, body));
    assert_eq!(
        response.status,
        200,
        "unexpected HTTP status: {} body={}",
        response.status,
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(response.header("content-type"), Some("application/json"));
    response.json()
}

fn http_tool_at(addr: SocketAddr, token: &str, name: &str, arguments: Value) -> Value {
    http_rpc_at(
        addr,
        token,
        &rpc_request(
            json!(1),
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        ),
    )
}

fn http_raw_rpc_at(addr: SocketAddr, token: &str, body: &Value) -> RawResponse {
    send_raw(addr, &default_post_at(addr, token, body))
}

fn assert_api_error(
    response: &RawResponse,
    status: u16,
    code: &str,
    reason: Option<&str>,
) -> Value {
    assert_eq!(response.status, status);
    assert_eq!(
        response.header("content-type"),
        Some("application/json"),
        "error response must be application/json"
    );
    assert!(
        !response
            .headers
            .iter()
            .any(|(name, _)| name.starts_with("access-control-")),
        "HTTP transport must not emit CORS headers"
    );
    let value = response.json();
    let error = &value["error"];
    assert_eq!(error["code"], json!(code), "body: {value}");
    assert!(error["message"].is_string(), "body: {value}");
    assert_eq!(error["retryable"], json!(false), "body: {value}");
    assert!(error["details"].is_object(), "body: {value}");
    if let Some(reason) = reason {
        assert_eq!(error["details"]["reason"], json!(reason), "body: {value}");
    }
    value
}

fn parse_sse(response: &RawResponse) -> Vec<Value> {
    assert_eq!(response.status, 200);
    assert_eq!(
        response.header("content-type"),
        Some("text/event-stream"),
        "headers: {:?}",
        response.headers
    );
    assert_eq!(response.header("cache-control"), Some("no-cache"));
    let text = String::from_utf8(response.body.clone()).expect("SSE body UTF-8");
    if text.is_empty() {
        return Vec::new();
    }
    assert!(text.ends_with("\n\n"), "SSE body must end with blank line");
    let mut events = Vec::new();
    for block in text.split("\n\n") {
        if block.is_empty() {
            continue;
        }
        let mut event_name = None;
        let mut data = None;
        for line in block.lines() {
            if let Some(value) = line.strip_prefix("event: ") {
                event_name = Some(value.to_string());
            } else if let Some(value) = line.strip_prefix("data: ") {
                assert!(data.is_none(), "SSE event has multiple data lines");
                data = Some(value.to_string());
            } else {
                panic!("unexpected SSE line: {line:?}");
            }
        }
        assert_eq!(event_name.as_deref(), Some("message"));
        let data = data.expect("SSE data line");
        events.push(serde_json::from_str(&data).expect("SSE data is JSON"));
    }
    events
}

struct HttpServer {
    child: Child,
    addr: SocketAddr,
    stdout_path: std::path::PathBuf,
    stderr_path: std::path::PathBuf,
    token: String,
    finished: bool,
}

impl HttpServer {
    fn start(
        runtime: &Path,
        token: &str,
        allowed_origins: &[&str],
        listen: &str,
        ready_path: &Path,
        stdout_path: &Path,
        stderr_path: &Path,
    ) -> Self {
        Self::start_with_env(
            runtime,
            Some(token),
            &[],
            allowed_origins,
            listen,
            ready_path,
            stdout_path,
            stderr_path,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_with_env(
        runtime: &Path,
        token: Option<&str>,
        extra_envs: &[(&str, &str)],
        allowed_origins: &[&str],
        listen: &str,
        ready_path: &Path,
        stdout_path: &Path,
        stderr_path: &Path,
    ) -> Self {
        Self::start_configured(
            Some(runtime),
            None,
            token,
            extra_envs,
            allowed_origins,
            listen,
            ready_path,
            stdout_path,
            stderr_path,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_with_library(
        library: &Path,
        token: Option<&str>,
        extra_envs: &[(&str, &str)],
        listen: &str,
        ready_path: &Path,
        stdout_path: &Path,
        stderr_path: &Path,
    ) -> Self {
        Self::start_configured(
            None,
            Some(library),
            token,
            extra_envs,
            &[],
            listen,
            ready_path,
            stdout_path,
            stderr_path,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_configured(
        runtime: Option<&Path>,
        library: Option<&Path>,
        token: Option<&str>,
        extra_envs: &[(&str, &str)],
        allowed_origins: &[&str],
        listen: &str,
        ready_path: &Path,
        stdout_path: &Path,
        stderr_path: &Path,
    ) -> Self {
        let _ = fs::remove_file(ready_path);
        let stdout_file = fs::File::create(stdout_path).expect("create stdout log");
        let stderr_file = fs::File::create(stderr_path).expect("create stderr log");
        let mut command = Command::new(sibling_bin("shiori-mcp"));
        clear_mcp_env(&mut command);
        command.arg("http");
        if let Some(runtime) = runtime {
            command.arg("--runtime-dir").arg(runtime);
        }
        if let Some(library) = library {
            command.arg("--library").arg(library);
        }
        command
            .arg("--listen")
            .arg(listen)
            .arg("--ready-file")
            .arg(ready_path);
        for origin in allowed_origins {
            command.arg("--allow-origin").arg(origin);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file));
        if let Some(token) = token {
            command.env("SHIORI_SESSION_TOKEN", token);
        }
        for (key, value) in extra_envs {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn shiori-mcp http");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                let stderr = fs::read_to_string(stderr_path).unwrap_or_default();
                panic!("shiori-mcp http exited early ({status}): {stderr}");
            }
            if ready_path.is_file() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "shiori-mcp http did not become ready"
            );
            thread::sleep(Duration::from_millis(20));
        }
        let raw = fs::read_to_string(ready_path).expect("read ready file");
        let value: Value = serde_json::from_str(&raw).expect("ready file is JSON");
        assert_eq!(value["transport"], json!("http"));
        assert_eq!(value["pid"], json!(child.id()));
        let addr: SocketAddr = value["listen"]
            .as_str()
            .expect("ready listen")
            .parse()
            .expect("ready listen parses");
        assert_ne!(addr.port(), 0);
        assert_eq!(value["port"], json!(addr.port()));
        let bearer = match token {
            Some(token) => {
                assert!(value.get("token").is_none());
                token.to_string()
            }
            None => value["token"]
                .as_str()
                .expect("auto ready-file token")
                .to_string(),
        };
        Self {
            child,
            addr,
            stdout_path: stdout_path.to_path_buf(),
            stderr_path: stderr_path.to_path_buf(),
            token: bearer,
            finished: false,
        }
    }

    fn post(&self, body: &Value) -> RawResponse {
        send_raw(self.addr, &default_post_at(self.addr, &self.token, body))
    }

    fn rpc(&self, body: &Value) -> Value {
        http_rpc_at(self.addr, &self.token, body)
    }

    fn tool(&self, name: &str, arguments: Value) -> Value {
        http_tool_at(self.addr, &self.token, name, arguments)
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    fn stdout(&self) -> String {
        fs::read_to_string(&self.stdout_path).unwrap_or_default()
    }

    fn shutdown(mut self) -> ExitStatus {
        #[cfg(unix)]
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                return status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let status = self.child.wait().expect("wait after kill");
                self.finished = true;
                return status;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn run_http_without_env(args: &[&str], runtime: Option<&Path>, token: Option<&str>) -> Output {
    run_http_with_envs(args, runtime, token, &[])
}

fn run_http_with_envs(
    args: &[&str],
    runtime: Option<&Path>,
    token: Option<&str>,
    extra_envs: &[(&str, &str)],
) -> Output {
    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    command.arg("http").args(args).stdin(Stdio::null());
    if let Some(runtime) = runtime {
        command.env("SHIORI_RUNTIME_DIR", runtime);
    }
    if let Some(token) = token {
        command.env("SHIORI_SESSION_TOKEN", token);
    }
    for (key, value) in extra_envs {
        command.env(key, value);
    }
    command.output().expect("run shiori-mcp http")
}

fn issue_session_with_quota(
    admin: &mut ApiClient,
    subject: &str,
    tier: CapabilityTier,
    quota: Option<SessionQuota>,
) -> IssueSessionResult {
    admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: subject.to_string(),
                display_name: Some(format!("{subject}-display")),
            },
            adapter: "mcp".to_string(),
            client_name: Some(format!("{subject}-client")),
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota,
        })
        .expect("issue session")
}

fn wait_stderr_contains(server: &HttpServer, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let stderr = server.stderr();
        if stderr.contains(needle) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "stderr did not contain {needle:?}: {stderr}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn replace_number_after(text: &str, marker: &str) -> String {
    let mut output = String::new();
    let mut rest = text;
    while let Some(position) = rest.find(marker) {
        output.push_str(&rest[..position]);
        output.push_str(marker);
        output.push('0');
        let after = &rest[position + marker.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        rest = &after[digits..];
    }
    output.push_str(rest);
    output
}

fn normalize_search_result(mut result: Value) -> Value {
    if let Some(structured) = result["structuredContent"].as_object_mut() {
        structured.insert("index_generation".to_string(), json!(0));
        if let Some(coverage) = structured
            .get_mut("retrieval")
            .and_then(|retrieval| retrieval.get_mut("coverage"))
            .and_then(Value::as_object_mut)
        {
            coverage.insert("derived_features_indexed".to_string(), json!(0));
        }
        if let Some(notes) = structured
            .get_mut("retrieval")
            .and_then(|retrieval| retrieval.get_mut("notes"))
            .and_then(Value::as_array_mut)
        {
            for note in notes {
                if let Some(text) = note.as_str()
                    && text.starts_with("derived feature stats are partial")
                {
                    *note = json!("derived feature stats are partial");
                }
            }
        }
        if let Some(items) = structured.get_mut("items").and_then(Value::as_array_mut) {
            for item in items {
                if let Some(previews) = item
                    .get_mut("processing")
                    .and_then(|processing| processing.get_mut("previews"))
                {
                    *previews = json!("normalized");
                }
            }
        }
    }
    if let Some(blocks) = result["content"].as_array_mut() {
        for block in blocks {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                let mut normalized = replace_number_after(text, "index_generation=");
                normalized = replace_number_after(&normalized, "derived_features_indexed:");
                let mut output = String::new();
                let mut rest = normalized.as_str();
                while let Some(position) = rest.find("previews=") {
                    output.push_str(&rest[..position]);
                    output.push_str("previews=normalized");
                    let after = &rest[position + "previews=".len()..];
                    let token_len = after
                        .bytes()
                        .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                        .count();
                    rest = &after[token_len..];
                }
                output.push_str(rest);
                normalized = output;
                if let Some(position) = normalized.find("derived feature stats are partial (") {
                    let prefix_end = position + "derived feature stats are partial (".len();
                    if let Some(slash) = normalized[prefix_end..].find('/') {
                        normalized.replace_range(prefix_end..prefix_end + slash, "N");
                    }
                }
                block["text"] = json!(normalized);
            }
        }
    }
    result
}

fn assert_success_tool(response: &Value) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected JSON-RPC success, got: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(false),
        "tool returned error: {result}"
    );
    result.clone()
}

fn stdio_result_text(response: &Value) -> String {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn assert_tool_error_response(response: &Value) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected tool error result, got JSON-RPC error: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(true),
        "expected tool error: {result}"
    );
    result["structuredContent"]["error"].clone()
}

fn grid_frame_structure(fps: f64) -> Value {
    json!({
        "mode": "grid",
        "grid": {
            "columns": 4,
            "rows": 2,
            "origin": [0, 0],
            "cell": [64, 64],
            "gap": [0, 0],
            "order": "row_major"
        },
        "empty_keys": ["f07"],
        "sequences": [{
            "name": "default",
            "frames": ["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
            "fps": fps,
            "loop": false
        }]
    })
}

fn asset_revision(admin: &mut ApiClient, asset_id: &str) -> u64 {
    let result = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get");
    result.items[0]
        .asset
        .as_ref()
        .expect("asset")
        .metadata_revision
}

#[test]
fn http_startup_config_ready_file_shutdown_and_ipv6() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "startup", CapabilityTier::ReadOnly);
    let runtime = fixture.runtime.clone();
    let runtime_str = runtime.to_string_lossy().into_owned();

    // Missing required configuration fails with exit code 2; auto mode with
    // an unreachable Core fails with exit code 1 before binding.
    let output = run_http_without_env(&["--listen", "127.0.0.1:0"], None, None);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("SHIORI_RUNTIME_DIR"), "stderr: {stderr}");

    let missing_runtime = fixture._tmp.path().join("missing-runtime");
    let output = run_http_without_env(
        &[
            "--runtime-dir",
            &missing_runtime.to_string_lossy(),
            "--listen",
            "127.0.0.1:0",
        ],
        None,
        None,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to open session with Core"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains(&session.token));

    let output = run_http_with_envs(
        &["--runtime-dir", &runtime_str, "--listen", "127.0.0.1:0"],
        None,
        None,
        &[("SHIORI_PRINCIPAL_KIND", "robot")],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("SHIORI_PRINCIPAL_KIND"), "stderr: {stderr}");
    assert!(!stderr.contains(&session.token));

    let output = run_http_without_env(&["--listen", "127.0.0.1:0"], None, Some(&session.token));
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("SHIORI_RUNTIME_DIR"), "stderr: {stderr}");
    assert!(!stderr.contains(&session.token));

    // Invalid listen values, origins and token CLI arguments fail with code 2.
    let valid_runtime = runtime_str.clone();
    for listen in [
        "localhost:0",
        "0.0.0.0:0",
        "[::]:0",
        "192.0.2.1:0",
        "127.0.0.1",
        "127.0.0.1:99999",
    ] {
        let output = run_http_without_env(
            &["--runtime-dir", &valid_runtime, "--listen", listen],
            None,
            Some(&session.token),
        );
        assert_eq!(
            output.status.code(),
            Some(2),
            "listen {listen} should be rejected"
        );
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(&session.token));
    }
    for origin in [
        "*",
        "http://localhost:3000/path",
        "https://",
        "ftp://localhost:21",
        "http://user@localhost:3000",
        "http://*:3000",
        "null",
    ] {
        let output = run_http_without_env(
            &[
                "--runtime-dir",
                &valid_runtime,
                "--listen",
                "127.0.0.1:0",
                "--allow-origin",
                origin,
            ],
            None,
            Some(&session.token),
        );
        assert_eq!(
            output.status.code(),
            Some(2),
            "origin {origin} should be rejected"
        );
        assert!(output.stdout.is_empty());
    }
    for secret_arg in [format!("--token={}", session.token), session.token.clone()] {
        let output = run_http_without_env(
            &[
                "--runtime-dir",
                &valid_runtime,
                "--listen",
                "127.0.0.1:0",
                &secret_arg,
            ],
            None,
            Some(&session.token),
        );
        assert_eq!(output.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains(&session.token), "token leaked: {stderr}");
        assert!(!stderr.contains("token="), "token leaked: {stderr}");
    }

    // Binding failure exits 1 without leaking configuration.
    let occupied = TcpListener::bind("127.0.0.1:0").expect("bind occupied port");
    let occupied_addr = occupied.local_addr().expect("occupied addr");
    let output = run_http_without_env(
        &[
            "--runtime-dir",
            &valid_runtime,
            "--listen",
            &occupied_addr.to_string(),
        ],
        None,
        Some(&session.token),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(&session.token));
    assert!(!stderr.contains(&valid_runtime));
    drop(occupied);

    // Ready-file write failure exits 1.
    let tmp = tempfile::tempdir().expect("tmp");
    let missing_parent = tmp.path().join("missing-dir").join("ready.json");
    let output = run_http_without_env(
        &[
            "--runtime-dir",
            &valid_runtime,
            "--listen",
            "127.0.0.1:0",
            "--ready-file",
            &missing_parent.to_string_lossy(),
        ],
        None,
        Some(&session.token),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());

    // Successful startup with normalized ready-file, stderr address and cleanup.
    let ready_path = fixture._tmp.path().join("ready-http.json");
    let stdout_path = fixture._tmp.path().join("mcp-http.stdout");
    let stderr_path = fixture._tmp.path().join("mcp-http.stderr");
    fs::write(&ready_path, b"stale").expect("write stale ready file");
    let server = HttpServer::start(
        &runtime,
        &session.token,
        &["http://localhost:3000", "HTTPS://Example.COM:443"],
        "127.0.0.1:0",
        &ready_path,
        &stdout_path,
        &stderr_path,
    );
    let raw_ready = fs::read(ready_path.clone()).expect("read ready");
    let ready_value: Value = serde_json::from_slice(&raw_ready).expect("ready json");
    assert!(!raw_ready.ends_with(b"\n"), "no trailing newline");
    assert!(!raw_ready.contains(&b'\n'));
    assert!(!raw_ready.contains(&b' '));
    assert_eq!(
        raw_ready,
        serde_json::to_vec(&ready_value).expect("canonical json")
    );
    assert_eq!(ready_value["transport"], json!("http"));
    assert_eq!(ready_value["host"], json!("127.0.0.1"));
    assert_eq!(ready_value["port"], json!(server.addr.port()));
    assert_eq!(
        ready_value["listen"],
        json!(format!("127.0.0.1:{}", server.addr.port()))
    );
    assert_eq!(
        ready_value["allowed_origins"],
        json!(["http://localhost:3000", "https://example.com"])
    );
    assert_eq!(ready_value["pid"], json!(server.child.id()));
    let listening = format!(
        "shiori-mcp: listening on http://127.0.0.1:{}/mcp",
        server.addr.port()
    );
    wait_stderr_contains(&server, &listening);

    let ping = server.rpc(&rpc_request(json!(1), "ping", json!({})));
    assert_eq!(ping["result"], json!({}));
    assert!(
        server.stdout().is_empty(),
        "HTTP mode stdout must stay empty"
    );
    let stderr = server.stderr();
    assert!(!stderr.contains(&session.token), "token in stderr");
    assert!(!stderr.contains(&runtime_str), "runtime path in stderr");
    assert!(!stderr.contains("Authorization"), "auth header in stderr");
    assert!(!stderr.contains("Bearer"), "auth header in stderr");

    let status = server.shutdown();
    #[cfg(unix)]
    {
        assert!(status.success(), "SIGTERM should exit 0: {status}");
        assert!(!ready_path.exists(), "ready file must be removed on exit");
    }
    #[cfg(not(unix))]
    {
        let _ = (status, ready_path);
    }

    // IPv6 literal loopback binds and reports `[::1]:port`.
    if TcpListener::bind("[::1]:0").is_ok() {
        let ready6 = fixture._tmp.path().join("ready6.json");
        let stdout6 = fixture._tmp.path().join("mcp6.stdout");
        let stderr6 = fixture._tmp.path().join("mcp6.stderr");
        let server6 = HttpServer::start(
            &runtime,
            &session.token,
            &[],
            "[::1]:0",
            &ready6,
            &stdout6,
            &stderr6,
        );
        let ready6: Value =
            serde_json::from_slice(&fs::read(&ready6).expect("ready6")).expect("ready6 json");
        assert_eq!(ready6["host"], json!("::1"));
        assert_eq!(
            ready6["listen"],
            json!(format!("[::1]:{}", server6.addr.port()))
        );
        let mut request = default_post_at(
            server6.addr,
            &session.token,
            &rpc_request(json!(2), "ping", json!({})),
        );
        set_header(
            &mut request,
            "Host",
            &format!("[::1]:{}", server6.addr.port()),
        );
        let response = send_raw(server6.addr, &request);
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("application/json"));
        assert_eq!(response.json()["result"], json!({}));
        let mut origin_request = default_post_at(
            server6.addr,
            &session.token,
            &rpc_request(json!(3), "ping", json!({})),
        );
        set_header(
            &mut origin_request,
            "Host",
            &format!("[::1]:{}", server6.addr.port()),
        );
        set_header(&mut origin_request, "Origin", "http://localhost:3000");
        let origin_response = send_raw(server6.addr, &origin_request);
        assert_api_error(
            &origin_response,
            403,
            "invalid_request",
            Some("origin_not_allowed"),
        );
        let status = server6.shutdown();
        #[cfg(unix)]
        {
            assert!(status.success());
            assert!(!fixture._tmp.path().join("ready6.json").exists());
        }
        #[cfg(not(unix))]
        let _ = status;
    }

    fixture.stop();
}

#[test]
fn http_request_validation_host_origin_auth_media_and_limits() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "validate", CapabilityTier::ReadOnly);
    let ready = fixture._tmp.path().join("validate-ready.json");
    let stdout = fixture._tmp.path().join("validate.stdout");
    let stderr = fixture._tmp.path().join("validate.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &["http://localhost:3000", "HTTPS://Example.COM:443"],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();
    let ping = rpc_request(json!(1), "ping", json!({}));

    // 1. Path must be exactly /mcp.
    for (method, target) in [
        ("POST", "/other"),
        ("POST", "/mcp/"),
        ("POST", "/mcp?x=1"),
        ("GET", "/other"),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        request.method = method.to_string();
        request.target = target.to_string();
        let response = send_raw(addr, &request);
        let error = assert_api_error(&response, 404, "not_found", None);
        assert_eq!(error["error"]["message"], json!("resource not found"));
        assert_eq!(error["error"]["details"], json!({}));
    }

    // 2. Non-POST methods on /mcp return 405 with Allow: POST.
    for method in ["GET", "DELETE", "OPTIONS", "PUT", "HEAD"] {
        let request = RawRequest {
            method: method.to_string(),
            target: "/mcp".to_string(),
            headers: vec![("Host".to_string(), host_header(addr))],
            body: Vec::new(),
        };
        let response = send_raw(addr, &request);
        assert_api_error(
            &response,
            405,
            "invalid_request",
            Some("method_not_allowed"),
        );
        assert_eq!(response.header("allow"), Some("POST"));
        assert!(!response.has_header("www-authenticate"));
    }

    // 3. Host must match the bound loopback authority.
    let mut request = default_post_at(addr, &token, &ping);
    remove_header(&mut request, "Host");
    let response = send_raw(addr, &request);
    assert_api_error(&response, 403, "invalid_request", Some("host_not_allowed"));
    for host in [
        format!("example.com:{}", addr.port()),
        format!("127.0.0.1:{}", addr.port() + 1),
        format!("127.0.0.1:{}:{}", addr.port(), addr.port()),
        format!("127.0.0.1:{},example.com", addr.port()),
        format!("localhost:0{}", addr.port()),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Host", &host);
        let response = send_raw(addr, &request);
        assert_api_error(&response, 403, "invalid_request", Some("host_not_allowed"));
    }
    let mut duplicate_host = default_post_at(addr, &token, &ping);
    add_header(&mut duplicate_host, "Host", &host_header(addr));
    let response = send_raw(addr, &duplicate_host);
    assert_api_error(&response, 403, "invalid_request", Some("host_not_allowed"));
    for host in [
        host_header(addr),
        format!("LOCALHOST:{}", addr.port()),
        format!("[::1]:{}", addr.port()),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Host", &host);
        let response = send_raw(addr, &request);
        assert_eq!(response.status, 200, "host {host} should be accepted");
        assert_eq!(response.json()["result"], json!({}));
    }

    // 4. Origin whitelist: absent allowed, exact normalized match required.
    let no_origin = send_raw(addr, &default_post_at(addr, &token, &ping));
    assert_eq!(no_origin.status, 200);
    for origin in [
        "http://localhost:3000",
        "http://LOCALHOST:3000",
        "https://example.com",
        "https://EXAMPLE.COM:443",
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Origin", origin);
        let response = send_raw(addr, &request);
        assert_eq!(response.status, 200, "origin {origin} should be accepted");
    }
    for origin in [
        "http://localhost",
        "http://localhost:3001",
        "https://localhost:3000",
        "http://127.0.0.1:3000",
        "http://evil.example:3000",
        "null",
        "",
        "http://localhost:3000, http://localhost:3000",
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Origin", origin);
        let response = send_raw(addr, &request);
        assert_api_error(
            &response,
            403,
            "invalid_request",
            Some("origin_not_allowed"),
        );
    }
    let mut duplicate_origin = default_post_at(addr, &token, &ping);
    set_header(&mut duplicate_origin, "Origin", "http://localhost:3000");
    add_header(&mut duplicate_origin, "Origin", "http://localhost:3000");
    let response = send_raw(addr, &duplicate_origin);
    assert_api_error(
        &response,
        403,
        "invalid_request",
        Some("origin_not_allowed"),
    );

    // 5-6. Authorization parsing and local token match.
    let mut request = default_post_at(addr, &token, &ping);
    remove_header(&mut request, "Authorization");
    let response = send_raw(addr, &request);
    assert_api_error(&response, 401, "unauthenticated", Some("missing_token"));
    assert_eq!(
        response.header("www-authenticate"),
        Some("Bearer realm=\"shiori-mcp\"")
    );
    let mut empty_auth = default_post_at(addr, &token, &ping);
    set_header(&mut empty_auth, "Authorization", "");
    let response = send_raw(addr, &empty_auth);
    assert_api_error(&response, 401, "unauthenticated", Some("missing_token"));
    assert_eq!(
        response.header("www-authenticate"),
        Some("Bearer realm=\"shiori-mcp\"")
    );
    for auth in [
        "Basic dXNlcjpwYXNz".to_string(),
        "Bearer".to_string(),
        "Bearer ".to_string(),
        "Bearer wrong-token".to_string(),
        format!("Bearer {} extra", token),
        format!("Bearer {}", token.replace("shiori_", "shiori_0")),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Authorization", &auth);
        let response = send_raw(addr, &request);
        assert_api_error(&response, 401, "unauthenticated", Some("invalid_token"));
        assert_eq!(
            response.header("www-authenticate"),
            Some("Bearer realm=\"shiori-mcp\"")
        );
        assert!(!String::from_utf8_lossy(&response.body).contains(&token));
    }
    let mut duplicate_auth = default_post_at(addr, &token, &ping);
    add_header(
        &mut duplicate_auth,
        "Authorization",
        &format!("Bearer {token}"),
    );
    let response = send_raw(addr, &duplicate_auth);
    assert_api_error(&response, 401, "unauthenticated", Some("invalid_token"));
    assert_eq!(
        response.header("www-authenticate"),
        Some("Bearer realm=\"shiori-mcp\"")
    );

    // 7. Content-Type must be application/json with optional charset=utf-8.
    let mut request = default_post_at(addr, &token, &ping);
    remove_header(&mut request, "Content-Type");
    let response = send_raw(addr, &request);
    assert_api_error(
        &response,
        415,
        "invalid_request",
        Some("unsupported_media_type"),
    );
    for content_type in [
        "text/plain",
        "application/json; charset=latin1",
        "application/json; foo=bar",
        "application/json; charset=utf-8; foo=bar",
        "application/problem+json",
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Content-Type", content_type);
        let response = send_raw(addr, &request);
        assert_api_error(
            &response,
            415,
            "invalid_request",
            Some("unsupported_media_type"),
        );
    }
    for content_type in [
        "application/json",
        "application/json; charset=utf-8",
        "Application/JSON; Charset=\"UTF-8\"",
        "application/json;charset=UTF-8",
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Content-Type", content_type);
        let response = send_raw(addr, &request);
        assert_eq!(
            response.status, 200,
            "content-type {content_type} should pass"
        );
    }
    let mut duplicate_ct = default_post_at(addr, &token, &ping);
    add_header(&mut duplicate_ct, "Content-Type", "application/json");
    let response = send_raw(addr, &duplicate_ct);
    assert_api_error(
        &response,
        415,
        "invalid_request",
        Some("unsupported_media_type"),
    );

    // 8. Accept negotiation.
    let mut missing_accept = default_post_at(addr, &token, &ping);
    remove_header(&mut missing_accept, "Accept");
    assert_eq!(send_raw(addr, &missing_accept).status, 200);
    for (accept, expected_ok) in [
        ("application/json", true),
        ("text/event-stream", true),
        ("*/*", true),
        ("text/plain, application/json;q=0.5", true),
        ("text/plain", false),
        ("application/json;q=0", false),
        ("*/*;q=0", false),
        ("text/plain, */*;q=0", false),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Accept", accept);
        let response = send_raw(addr, &request);
        if expected_ok {
            assert_eq!(response.status, 200, "accept {accept} should pass");
        } else {
            assert_api_error(&response, 406, "invalid_request", Some("not_acceptable"));
        }
    }

    // 9. Request body limit, Content-Length and chunked framing.
    let mut oversized = default_post_at(addr, &token, &ping);
    oversized.body.clear();
    set_header(&mut oversized, "Content-Length", "4194305");
    let response = send_raw(addr, &oversized);
    let error = assert_api_error(&response, 413, "invalid_request", Some("payload_too_large"));
    assert_eq!(error["error"]["details"]["max_bytes"], json!(4_194_304));

    let mut oversized_actual = default_post_at(addr, &token, &ping);
    oversized_actual.body = vec![b'a'; 4 * 1024 * 1024 + 1];
    set_header(
        &mut oversized_actual,
        "Content-Length",
        &(4 * 1024 * 1024 + 1).to_string(),
    );
    let response = send_raw(addr, &oversized_actual);
    let error = assert_api_error(&response, 413, "invalid_request", Some("payload_too_large"));
    assert_eq!(error["error"]["details"]["max_bytes"], json!(4_194_304));

    let mut chunked_oversized = default_post_at(addr, &token, &ping);
    remove_header(&mut chunked_oversized, "Content-Length");
    set_header(&mut chunked_oversized, "Transfer-Encoding", "chunked");
    chunked_oversized.body = b"500000\r\n".to_vec();
    let response = send_raw(addr, &chunked_oversized);
    let error = assert_api_error(&response, 413, "invalid_request", Some("payload_too_large"));
    assert_eq!(error["error"]["details"]["max_bytes"], json!(4_194_304));

    let chunk_body = serde_json::to_vec(&ping).expect("ping json");
    let (first, second) = chunk_body.split_at(chunk_body.len() / 2);
    let mut chunked_body = Vec::new();
    for chunk in [first, second] {
        chunked_body.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        chunked_body.extend_from_slice(chunk);
        chunked_body.extend_from_slice(b"\r\n");
    }
    chunked_body.extend_from_slice(b"0\r\n\r\n");
    let mut chunked = default_post_at(addr, &token, &ping);
    remove_header(&mut chunked, "Content-Length");
    set_header(&mut chunked, "Transfer-Encoding", "chunked");
    chunked.body = chunked_body;
    let response = send_raw(addr, &chunked);
    assert_eq!(response.status, 200);
    assert_eq!(response.json()["result"], json!({}));

    // No CORS headers on any response and no secrets in logs.
    let stderr_text = server.stderr();
    assert!(!stderr_text.contains(&token), "token leaked to stderr");
    assert!(!stderr_text.contains("Authorization"), "auth header logged");
    assert!(!stderr_text.contains("Bearer"), "auth header logged");
    assert!(
        !stderr_text.contains(&fixture.runtime.to_string_lossy().to_string()),
        "runtime path logged"
    );
    assert!(server.stdout().is_empty());

    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

#[test]
fn http_jsonrpc_batch_errors_and_core_rate_limit_stay_200() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "jsonrpc-http", CapabilityTier::ReadOnly);
    let ready = fixture._tmp.path().join("rpc-ready.json");
    let stdout = fixture._tmp.path().join("rpc.stdout");
    let stderr = fixture._tmp.path().join("rpc.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();

    // 10. Invalid JSON/UTF-8 -> HTTP 400 with JSON-RPC -32700.
    for body in [b"{not json".to_vec(), vec![0xff, 0xfe, 0xfd], Vec::new()] {
        let request = raw_post_at(addr, &token, body);
        let response = send_raw(addr, &request);
        assert_eq!(response.status, 400);
        assert_eq!(response.header("content-type"), Some("application/json"));
        let value = response.json();
        assert!(value["id"].is_null());
        assert_eq!(value["jsonrpc"], json!("2.0"));
        assert_eq!(value["error"]["code"], json!(-32700));
    }

    // 11. Top-level shape, empty batches, oversized batches.
    for body in [
        json!("string").to_string(),
        json!(123).to_string(),
        json!(null).to_string(),
        json!(true).to_string(),
    ] {
        let response = send_raw(addr, &raw_post_at(addr, &token, body.into_bytes()));
        assert_eq!(response.status, 400);
        let value = response.json();
        assert!(value["id"].is_null());
        assert_eq!(value["error"]["code"], json!(-32600));
        assert!(value["error"].get("data").is_none());
    }
    let response = send_raw(addr, &raw_post_at(addr, &token, b"[]".to_vec()));
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["error"]["code"], json!(-32600));
    assert!(response.json()["error"].get("data").is_none());

    let too_many: Vec<Value> = (0..33)
        .map(|index| rpc_request(json!(index), "ping", json!({})))
        .collect();
    let response = send_raw(
        addr,
        &raw_post_at(addr, &token, serde_json::to_vec(&too_many).expect("json")),
    );
    assert_eq!(response.status, 400);
    let value = response.json();
    assert!(value["id"].is_null());
    assert_eq!(value["error"]["code"], json!(-32600));
    assert_eq!(value["error"]["data"]["reason"], json!("batch_too_large"));
    assert_eq!(value["error"]["data"]["max_batch"], json!(32));

    let exactly_thirty_two: Vec<Value> = (0..32)
        .map(|index| rpc_request(json!(index), "ping", json!({})))
        .collect();
    let request = raw_post_at(
        addr,
        &token,
        serde_json::to_vec(&exactly_thirty_two).expect("json"),
    );
    let response = send_raw(addr, &request);
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    let values = response.json();
    let items = values.as_array().expect("batch response array");
    assert_eq!(items.len(), 32);
    for (index, item) in items.iter().enumerate() {
        assert_eq!(item["id"], json!(index));
        assert_eq!(item["result"], json!({}));
    }

    // Single request, notifications and 202.
    let response = server.post(&rpc_request(json!("p1"), "ping", json!({})));
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    assert_eq!(response.json()["id"], json!("p1"));
    let response = server.post(&rpc_notification("notifications/initialized"));
    assert_eq!(response.status, 202);
    assert_eq!(response.header("content-length"), Some("0"));
    assert!(response.body.is_empty());
    let response = server.post(&json!([
        rpc_notification("notifications/initialized"),
        rpc_notification("ping")
    ]));
    assert_eq!(response.status, 202);
    assert_eq!(response.header("content-length"), Some("0"));
    assert!(response.body.is_empty());

    // initialize/ping/unknown-method/error responses match stdio.
    let mut stdio = McpClient::start(&fixture.runtime, &token);
    let init_body = |id: Value| {
        rpc_request(
            id,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0.0" }
            }),
        )
    };
    for request in [
        init_body(json!(41)),
        rpc_request(json!(42), "no/such/method", json!({})),
        rpc_request(json!(43), "tools/call", json!("bad-params")),
        json!({"jsonrpc":"1.0","id":44,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":45,"method":42}),
    ] {
        let stdio_response = stdio.request_value(request.clone());
        let http_response = server.rpc(&request);
        assert_eq!(http_response, stdio_response, "request {request}");
    }
    for version in ["2025-03-26", "2024-11-05", "1999-01-01"] {
        let http_response = server.rpc(&rpc_request(
            json!(46),
            "initialize",
            json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": { "name": "c", "version": "1" }
            }),
        ));
        let stdio_response = stdio.request_value(rpc_request(
            json!(46),
            "initialize",
            json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": { "name": "c", "version": "1" }
            }),
        ));
        assert_eq!(http_response, stdio_response);
    }

    // Batch ordering: responses only for id-bearing messages, invalid members
    // and invalid jsonrpc produce -32600 with null id at their positions.
    let batch = json!([
        rpc_request(json!(1), "ping", json!({})),
        rpc_notification("notifications/initialized"),
        "not-an-object",
        {"jsonrpc":"1.0","id":2,"method":"ping"},
        rpc_request(json!(3), "no/such", json!({})),
        rpc_request(json!(4), "tools/call", json!({"name":"unknown_tool","arguments":{}})),
        rpc_notification("ping")
    ]);
    let response = server.post(&batch);
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    let values = response.json();
    let items = values.as_array().expect("array");
    assert_eq!(items.len(), 5);
    assert_eq!(items[0]["id"], json!(1));
    assert_eq!(items[0]["result"], json!({}));
    assert!(items[1]["id"].is_null());
    assert_eq!(items[1]["error"]["code"], json!(-32600));
    assert!(items[2]["id"].is_null());
    assert_eq!(items[2]["error"]["code"], json!(-32600));
    assert_eq!(items[3]["id"], json!(3));
    assert_eq!(items[3]["error"]["code"], json!(-32601));
    assert_eq!(items[4]["id"], json!(4));
    assert_eq!(items[4]["result"]["isError"], json!(true));
    let unknown = &items[4]["result"]["structuredContent"]["error"];
    assert_eq!(unknown["code"], json!("invalid_request"));
    assert_eq!(unknown["details"]["reason"], json!("unknown_tool"));
    assert_eq!(unknown["details"]["tool"], json!("unknown_tool"));

    // Tool/Core errors stay HTTP 200 JSON; not_found must not leak.
    let missing_id = "018f4c2a-0000-7000-8000-000000000099";
    for (request, tool_error) in [
        (
            rpc_request(
                json!(51),
                "tools/call",
                json!({"name":"get_assets","arguments":{"items":[{"asset_id": missing_id}]}}),
            ),
            false,
        ),
        (
            rpc_request(
                json!(52),
                "tools/call",
                json!({"name":"get_job","arguments":{"job_id":"job-missing"}}),
            ),
            true,
        ),
        (
            rpc_request(
                json!(53),
                "tools/call",
                json!({"name":"get_previews","arguments":{"asset_id":missing_id,"kind":"filmstrip"}}),
            ),
            true,
        ),
    ] {
        let http_response = server.rpc(&request);
        let stdio_response = stdio.request_value(request.clone());
        assert_eq!(http_response, stdio_response, "request {request}");
        let result = http_response["result"].clone();
        assert_eq!(result["isError"], json!(tool_error));
        let error = if tool_error {
            result["structuredContent"]["error"].clone()
        } else {
            result["structuredContent"]["items"][0]["error"].clone()
        };
        assert_eq!(error["code"], json!("not_found"), "error: {error}");
        assert_eq!(error["message"], json!("resource not found"));
        assert_eq!(error["details"], json!({}));
    }

    drop(stdio);

    // Session RPM quota exhaustion maps to HTTP 200 JSON-RPC and tool errors.
    let rpm_session = issue_session_with_quota(
        &mut fixture.admin,
        "quota-rpm",
        CapabilityTier::ReadOnly,
        Some(SessionQuota {
            max_requests_per_minute: Some(1),
            ..SessionQuota::default()
        }),
    );
    let rpm_ready = fixture._tmp.path().join("rpm-ready.json");
    let rpm_stdout = fixture._tmp.path().join("rpm.stdout");
    let rpm_stderr = fixture._tmp.path().join("rpm.stderr");
    let rpm_server = HttpServer::start(
        &fixture.runtime,
        &rpm_session.token,
        &[],
        "127.0.0.1:0",
        &rpm_ready,
        &rpm_stdout,
        &rpm_stderr,
    );
    let init = rpm_server.rpc(&rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "quota", "version": "1" }
        }),
    ));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    let listed = rpm_server.post(&rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(listed.status, 200);
    assert_eq!(listed.header("content-type"), Some("application/json"));
    let listed_value = listed.json();
    assert_eq!(listed_value["error"]["code"], json!(-32000));
    assert_eq!(listed_value["error"]["data"]["code"], json!("rate_limited"));
    assert_eq!(listed_value["error"]["data"]["retryable"], json!(true));
    assert_eq!(
        listed_value["error"]["data"]["details"]["limit"],
        json!("max_requests_per_minute")
    );
    assert!(
        listed_value["error"]["data"]["details"]["retry_after_ms"].is_number(),
        "retry_after_ms must be numeric"
    );
    let called = rpm_server.tool("search_assets", json!({}));
    let error = assert_tool_error_response(&called);
    assert_eq!(error["code"], json!("rate_limited"));
    assert_eq!(error["retryable"], json!(true));
    assert_eq!(error["details"]["limit"], json!("max_requests_per_minute"));
    assert!(error["details"]["retry_after_ms"].is_number());
    let status = rpm_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    // max_batch_size is enforced by Core for batch write tools.
    let batch_session = issue_session_with_quota(
        &mut fixture.admin,
        "quota-batch",
        CapabilityTier::MetadataWrite,
        Some(SessionQuota {
            max_batch_size: Some(1),
            ..SessionQuota::default()
        }),
    );
    let rev_a = asset_revision(&mut fixture.admin, &fixture.a.asset_id);
    let rev_b = asset_revision(&mut fixture.admin, &fixture.b.asset_id);
    let batch_ready = fixture._tmp.path().join("batch-ready.json");
    let batch_stdout = fixture._tmp.path().join("batch.stdout");
    let batch_stderr = fixture._tmp.path().join("batch.stderr");
    let batch_server = HttpServer::start(
        &fixture.runtime,
        &batch_session.token,
        &[],
        "127.0.0.1:0",
        &batch_ready,
        &batch_stdout,
        &batch_stderr,
    );
    let init = batch_server.rpc(&rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "quota-batch", "version": "1" }
        }),
    ));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    let rejected = batch_server.tool(
        "update_metadata",
        json!({
            "dry_run": true,
            "idempotency_key": "quota-batch-1",
            "items": [
                {"asset_id": fixture.a.asset_id, "expected_metadata_revision": rev_a, "patch": {"notes": "a"}},
                {"asset_id": fixture.b.asset_id, "expected_metadata_revision": rev_b, "patch": {"notes": "b"}}
            ]
        }),
    );
    let error = assert_tool_error_response(&rejected);
    assert_eq!(error["code"], json!("rate_limited"));
    assert_eq!(error["retryable"], json!(true));
    assert_eq!(error["details"]["limit"], json!("max_batch_size"));
    assert_eq!(error["details"]["retry_after_ms"], json!(0));
    let status = batch_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

#[test]
fn http_sse_notifications_batch_order_and_accept_negotiation() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "sse-http", CapabilityTier::ReadOnly);
    let ready = fixture._tmp.path().join("sse-ready.json");
    let stdout = fixture._tmp.path().join("sse.stdout");
    let stderr = fixture._tmp.path().join("sse.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();
    let init_request = |id: u64| {
        rpc_request(
            json!(id),
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": { "listChanged": true } },
                "clientInfo": { "name": "sse-client", "version": "1.0.0" }
            }),
        )
    };

    let http_init = http_rpc_at(addr, &token, &init_request(1));
    assert_eq!(http_init["result"]["protocolVersion"], json!("2025-06-18"));
    assert_eq!(
        http_init["result"]["capabilities"]["tools"]["listChanged"],
        json!(true)
    );
    let response = http_raw_rpc_at(addr, &token, &rpc_notification("notifications/initialized"));
    assert_eq!(response.status, 202);

    // First list has no previous visible set, so no notification -> JSON.
    let first_list_response = http_raw_rpc_at(
        addr,
        &token,
        &rpc_request(json!(2), "tools/list", json!({})),
    );
    assert_eq!(first_list_response.status, 200);
    assert_eq!(
        first_list_response.header("content-type"),
        Some("application/json")
    );
    let first_list = first_list_response.json();
    assert_eq!(first_list["result"]["tools"].as_array().unwrap().len(), 13);

    // Tier change between tools/list calls -> notification before response, SSE.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set tier metadata");
    let mut changed_list_request = default_post_at(
        addr,
        &token,
        &rpc_request(json!(3), "tools/list", json!({})),
    );
    set_header(&mut changed_list_request, "Accept", "text/event-stream");
    let changed_list_response = send_raw(addr, &changed_list_request);
    let events = parse_sse(&changed_list_response);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["jsonrpc"], json!("2.0"));
    assert_eq!(
        events[0]["method"],
        json!("notifications/tools/list_changed")
    );
    assert_eq!(events[1]["id"], json!(3));
    assert_eq!(events[1]["result"]["tools"].as_array().unwrap().len(), 15);

    // Tier change observed during tools/call -> response before notification, SSE.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session.session.session_id.clone(),
                tier: CapabilityTier::FullContentWrite,
            },
            None,
        )
        .expect("set tier full");
    let mut call_request = default_post_at(
        addr,
        &token,
        &rpc_request(
            json!(4),
            "tools/call",
            json!({ "name": "search_assets", "arguments": {} }),
        ),
    );
    set_header(&mut call_request, "Accept", "*/*");
    let call_response = send_raw(addr, &call_request);
    let events = parse_sse(&call_response);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["id"], json!(4));
    assert_eq!(events[0]["result"]["isError"], json!(false));
    assert_eq!(
        events[1]["method"],
        json!("notifications/tools/list_changed")
    );

    // No tier change now -> JSON response even with Accept: */*.
    let json_call = http_raw_rpc_at(
        addr,
        &token,
        &rpc_request(
            json!(5),
            "tools/call",
            json!({"name":"get_assets","arguments":{"items":[{"asset_id": fixture.a.asset_id}]}}),
        ),
    );
    assert_eq!(json_call.status, 200);
    assert_eq!(json_call.header("content-type"), Some("application/json"));
    assert_eq!(json_call.json()["result"]["isError"], json!(false));

    // The same notification sequence over stdio.
    let stdio_session = issue_session(&mut fixture.admin, "sse-stdio", CapabilityTier::ReadOnly);
    let mut stdio = McpClient::start(&fixture.runtime, &stdio_session.token);
    let stdio_init = stdio.request_value(init_request(1));
    assert_eq!(http_init, stdio_init);
    stdio.write_value(&rpc_notification("notifications/initialized"));
    let stdio_first = stdio.request_value(rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(first_list, stdio_first);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: stdio_session.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set stdio tier metadata");
    stdio.write_value(&rpc_request(json!(3), "tools/list", json!({})));
    let stdio_notification = stdio.read_message();
    let stdio_list = stdio.read_message();
    assert_eq!(
        stdio_notification["method"],
        json!("notifications/tools/list_changed")
    );
    assert_eq!(stdio_list["result"]["tools"].as_array().unwrap().len(), 15);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: stdio_session.session.session_id.clone(),
                tier: CapabilityTier::FullContentWrite,
            },
            None,
        )
        .expect("set stdio tier full");
    stdio.write_value(&rpc_request(
        json!(4),
        "tools/call",
        json!({"name":"search_assets","arguments":{}}),
    ));
    let stdio_call = stdio.read_message();
    let stdio_after = stdio.read_message();
    assert_eq!(stdio_call["id"], json!(4));
    assert_eq!(stdio_call["result"]["isError"], json!(false));
    assert_eq!(
        stdio_after["method"],
        json!("notifications/tools/list_changed")
    );
    drop(stdio);

    // Batch with a server notification streams every message in processing
    // order: response, notification, response, response.
    let batch_session = issue_session(&mut fixture.admin, "sse-batch", CapabilityTier::ReadOnly);
    let batch_ready = fixture._tmp.path().join("sse-batch-ready.json");
    let batch_stdout = fixture._tmp.path().join("sse-batch.stdout");
    let batch_stderr = fixture._tmp.path().join("sse-batch.stderr");
    let batch_server = HttpServer::start(
        &fixture.runtime,
        &batch_session.token,
        &[],
        "127.0.0.1:0",
        &batch_ready,
        &batch_stdout,
        &batch_stderr,
    );
    let batch_init = batch_server.rpc(&init_request(1));
    assert_eq!(batch_init["result"]["protocolVersion"], json!("2025-06-18"));
    let initial = batch_server.rpc(&rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(initial["result"]["tools"].as_array().unwrap().len(), 13);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: batch_session.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set batch tier");
    let mut batch_request = default_post_at(
        batch_server.addr,
        &batch_session.token,
        &json!([
            rpc_request(json!(10), "ping", json!({})),
            rpc_notification("notifications/initialized"),
            rpc_request(json!(11), "tools/list", json!({})),
            rpc_request(json!(12), "ping", json!({}))
        ]),
    );
    set_header(&mut batch_request, "Accept", "text/event-stream");
    let batch_response = send_raw(batch_server.addr, &batch_request);
    let events = parse_sse(&batch_response);
    assert_eq!(events.len(), 4, "events: {events:?}");
    assert_eq!(events[0]["id"], json!(10));
    assert_eq!(events[0]["result"], json!({}));
    assert!(events[1].get("id").is_none());
    assert_eq!(
        events[1]["method"],
        json!("notifications/tools/list_changed")
    );
    assert_eq!(events[2]["id"], json!(11));
    assert_eq!(events[2]["result"]["tools"].as_array().unwrap().len(), 15);
    assert_eq!(events[3]["id"], json!(12));
    assert_eq!(events[3]["result"], json!({}));
    let notifications_only = batch_server.post(&json!([
        rpc_notification("notifications/initialized"),
        rpc_notification("ping")
    ]));
    assert_eq!(notifications_only.status, 202);
    assert_eq!(notifications_only.header("content-length"), Some("0"));
    assert!(notifications_only.body.is_empty());
    let get_response = send_raw(
        batch_server.addr,
        &RawRequest {
            method: "GET".to_string(),
            target: "/mcp".to_string(),
            headers: vec![("Host".to_string(), host_header(batch_server.addr))],
            body: Vec::new(),
        },
    );
    assert_eq!(get_response.status, 405);
    assert_eq!(get_response.header("allow"), Some("POST"));
    let status = batch_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    // tools/list and tools/call with Accept: application/json are rejected
    // with 406 before any Core call, proven by exhausting the session quota.
    let quota_session = issue_session_with_quota(
        &mut fixture.admin,
        "accept-json-only",
        CapabilityTier::ReadOnly,
        Some(SessionQuota {
            max_requests_per_minute: Some(1),
            ..SessionQuota::default()
        }),
    );
    let quota_ready = fixture._tmp.path().join("accept-ready.json");
    let quota_stdout = fixture._tmp.path().join("accept.stdout");
    let quota_stderr = fixture._tmp.path().join("accept.stderr");
    let quota_server = HttpServer::start(
        &fixture.runtime,
        &quota_session.token,
        &[],
        "127.0.0.1:0",
        &quota_ready,
        &quota_stdout,
        &quota_stderr,
    );
    let init = quota_server.rpc(&rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "accept", "version": "1" }
        }),
    ));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    for accept in [
        "application/json",
        "application/json, text/event-stream;q=0",
        "application/json;q=1, */*;q=0",
    ] {
        for body in [
            rpc_request(json!(2), "tools/list", json!({})),
            rpc_request(
                json!(3),
                "tools/call",
                json!({"name":"search_assets","arguments":{}}),
            ),
            rpc_request(
                json!(4),
                "tools/call",
                json!({"name":"not_an_existing_tool","arguments":{}}),
            ),
        ] {
            let mut request = default_post_at(quota_server.addr, &quota_session.token, &body);
            set_header(&mut request, "Accept", accept);
            let response = send_raw(quota_server.addr, &request);
            let error = assert_api_error(&response, 406, "invalid_request", Some("not_acceptable"));
            assert_eq!(
                error["error"]["details"]["required_media_type"],
                json!("text/event-stream")
            );
        }
    }
    let status = quota_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

fn matrix_tool_args(
    tool: &str,
    fixture: &Fixture,
    revision: u64,
    target_dir: &str,
    relative_dir: &str,
    cancel_job_id: &str,
) -> Value {
    match tool {
        "search_assets" => json!({ "query": "向上爆发", "limit": 2 }),
        "get_assets" => json!({ "items": [{ "asset_id": fixture.a.asset_id }] }),
        "get_previews" => json!({
            "asset_id": fixture.a.asset_id,
            "version_id": fixture.a.version_id,
            "kind": "filmstrip"
        }),
        "read_content" => json!({ "asset_id": fixture.a.asset_id }),
        "list_facets" => json!({ "fields": ["asset_class", "completeness"] }),
        "get_job" => json!({ "job_id": fixture.import_job_id }),
        "update_metadata" => json!({
            "dry_run": true,
            "items": [{
                "asset_id": fixture.a.asset_id,
                "expected_metadata_revision": revision,
                "mode": "fill_missing",
                "patch": { "notes": "matrix" }
            }]
        }),
        "update_collections" => json!({
            "dry_run": true,
            "operations": [{ "op": "create", "name": "matrix-collection" }]
        }),
        "import_assets" => json!({
            "dry_run": true,
            "root_id": fixture.root_id,
            "manifest": {
                "items": [{
                    "source": "a/upward_burst.png",
                    "frame_structure": grid_frame_structure(12.0)
                }]
            },
            "idempotency_key": "matrix-import-1"
        }),
        "replace_asset_content" => json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "root_id": fixture.root_id,
            "source": "a/upward_burst.png",
            "reuse_frame_structure": true,
            "dry_run": true
        }),
        "set_frame_structure" => json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "frame_structure": grid_frame_structure(24.0),
            "dry_run": true
        }),
        "move_assets" => json!({
            "dry_run": true,
            "items": [{
                "asset_id": fixture.a.asset_id,
                "placement": { "path": "/matrix/a" }
            }]
        }),
        "delete_assets" => json!({
            "dry_run": true,
            "items": [{
                "asset_id": fixture.a.asset_id,
                "expected_version": fixture.a.version_id
            }]
        }),
        "restore_assets" => json!({
            "dry_run": true,
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
        "export_assets" => json!({
            "target_dir": target_dir,
            "relative_dir": relative_dir,
            "spec": { "mode": "frames", "selection": { "scope": "sequence", "sequence": "default" } },
            "items": [{ "asset_id": fixture.a.asset_id }],
            "idempotency_key": "matrix-export-1"
        }),
        "find_similar" => json!({
            "reference": { "asset_id": fixture.a.asset_id },
            "granularity": "asset",
            "limit": 2,
            "include_identical_sources": true
        }),
        "manage_candidates" => json!({ "action": "list" }),
        "cancel_job" => json!({ "job_id": cancel_job_id }),
        "get_capabilities" => json!({}),
        "get_rights" => json!({ "asset_id": fixture.a.asset_id }),
        "inspect_content" => json!({ "action": "formats" }),
        _ => panic!("no matrix args for {tool}"),
    }
}

fn wait_http_job(addr: SocketAddr, token: &str, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let response = http_rpc_at(
            addr,
            token,
            &rpc_request(
                json!(1),
                "tools/call",
                json!({ "name": "get_job", "arguments": { "job_id": job_id } }),
            ),
        );
        let result = assert_success_tool(&response);
        let status = result["structuredContent"]["status"].as_str().unwrap_or("");
        if matches!(status, "succeeded" | "partial" | "failed" | "cancelled") {
            return result;
        }
        assert!(Instant::now() < deadline, "job did not finish: {result}");
        thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn http_and_stdio_21_tool_matrix_permissions_idempotency_revocation() {
    let mut fixture = Fixture::setup();
    let out_dir = fixture._tmp.path().join("matrix-out");
    fs::create_dir_all(&out_dir).expect("create output dir");
    let out_dir_text = out_dir.to_string_lossy().into_owned();
    let ro = issue_session(&mut fixture.admin, "matrix-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(
        &mut fixture.admin,
        "matrix-mw",
        CapabilityTier::MetadataWrite,
    );
    let fw = issue_session_with_quota(
        &mut fixture.admin,
        "matrix-fw",
        CapabilityTier::FullContentWrite,
        None,
    );
    let revision_a = asset_revision(&mut fixture.admin, &fixture.a.asset_id);
    let revision_d = asset_revision(&mut fixture.admin, &fixture.d.asset_id);
    let visual_stub = VisualStub::start();
    configure_visual_provider(&mut fixture.admin, &visual_stub.endpoint);
    let analyzed = analyze_visual(
        &mut fixture.admin,
        &[
            fixture.a.asset_id.clone(),
            fixture.b.asset_id.clone(),
            fixture.c.asset_id.clone(),
            fixture.d.asset_id.clone(),
        ],
    );
    assert_eq!(
        analyzed.status,
        shiori_api::JobStatus::Succeeded,
        "{analyzed:?}"
    );

    for (label, session, tier) in [
        ("ro", &ro, CapabilityTier::ReadOnly),
        ("mw", &mw, CapabilityTier::MetadataWrite),
        ("fw", &fw, CapabilityTier::FullContentWrite),
    ] {
        let expected_tools = visible_tools_for(tier);
        let cancel_job_id = match label {
            "ro" => "018f4c2a-0000-7000-8000-0000000000b1",
            "mw" => "018f4c2a-0000-7000-8000-0000000000b2",
            _ => "018f4c2a-0000-7000-8000-0000000000b3",
        };
        insert_job_row(
            &fixture.library,
            cancel_job_id,
            "export_assets",
            "succeeded",
            "session",
            Some(&session.session.session_id),
            false,
            json!({}),
            None,
            &[],
        );
        let ready = fixture
            ._tmp
            .path()
            .join(format!("matrix-{label}-ready.json"));
        let stdout = fixture._tmp.path().join(format!("matrix-{label}.stdout"));
        let stderr = fixture._tmp.path().join(format!("matrix-{label}.stderr"));
        let server = HttpServer::start(
            &fixture.runtime,
            &session.token,
            &[],
            "127.0.0.1:0",
            &ready,
            &stdout,
            &stderr,
        );
        let addr = server.addr;
        let token = session.token.clone();
        let mut stdio = McpClient::start(&fixture.runtime, &token);
        let init_params = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "matrix", "version": "1.0.0" }
        });
        let stdio_init =
            stdio.request_value(rpc_request(json!(1), "initialize", init_params.clone()));
        let http_init = http_rpc_at(
            addr,
            &token,
            &rpc_request(json!(1), "initialize", init_params),
        );
        assert_eq!(stdio_init, http_init, "initialize mismatch for {label}");
        assert!(
            http_init["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("export_assets")
        );
        stdio.write_value(&rpc_notification("notifications/initialized"));
        let notify = http_raw_rpc_at(addr, &token, &rpc_notification("notifications/initialized"));
        assert_eq!(notify.status, 202);

        let stdio_list = stdio.request_value(rpc_request(json!(2), "tools/list", json!({})));
        let http_list = http_rpc_at(
            addr,
            &token,
            &rpc_request(json!(2), "tools/list", json!({})),
        );
        assert_eq!(stdio_list, http_list, "tools/list mismatch for {label}");
        let tools = http_list["result"]["tools"].as_array().expect("tools");
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name"))
            .collect();
        assert_eq!(names, expected_tools, "tool visibility for {label}");
        assert_eq!(
            names.len(),
            match tier {
                CapabilityTier::ReadOnly => 13,
                CapabilityTier::MetadataWrite => 15,
                CapabilityTier::FullContentWrite => 21,
            }
        );

        let mut export_job_id: Option<String> = None;
        let matrix_relative = format!("matrix-{label}");
        for tool in ALL_TOOLS {
            let arguments = matrix_tool_args(
                tool,
                &fixture,
                revision_a,
                &out_dir_text,
                &matrix_relative,
                cancel_job_id,
            );
            let body = rpc_request(
                json!(100),
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            );
            let stdio_response = stdio.request_value(body.clone());
            let http_response = http_rpc_at(addr, &token, &body);
            let visible = expected_tools.contains(&tool);
            if visible {
                let stdio_result = assert_success_tool(&stdio_response);
                let http_result = assert_success_tool(&http_response);
                if tool == "search_assets" {
                    assert_eq!(
                        normalize_search_result(stdio_result.clone()),
                        normalize_search_result(http_result.clone()),
                        "visible tool {tool} mismatch for {label}"
                    );
                } else if tool == "delete_assets" {
                    assert_eq!(stdio_result["structuredContent"]["dry_run"], json!(true));
                    assert_eq!(http_result["structuredContent"]["dry_run"], json!(true));
                    assert_eq!(
                        stdio_result["structuredContent"]["status"],
                        http_result["structuredContent"]["status"]
                    );
                    assert_eq!(
                        stdio_result["structuredContent"]["items"][0]["status"],
                        json!("would_trash")
                    );
                    assert_eq!(
                        http_result["structuredContent"]["items"][0]["status"],
                        json!("would_trash")
                    );
                    assert_eq!(
                        stdio_result["structuredContent"]["success_count"],
                        http_result["structuredContent"]["success_count"]
                    );
                    let stdio_text = stdio_result["content"][0]["text"].as_str().unwrap();
                    let http_text = http_result["content"][0]["text"].as_str().unwrap();
                    assert!(stdio_text.starts_with("dry_run=true status=succeeded"));
                    assert!(http_text.starts_with("dry_run=true status=succeeded"));
                } else {
                    assert_eq!(
                        stdio_result, http_result,
                        "visible tool {tool} mismatch for {label}"
                    );
                }
                if tool == "export_assets" {
                    export_job_id = http_result["structuredContent"]["job_id"]
                        .as_str()
                        .map(str::to_string);
                }
            } else {
                let stdio_error = assert_tool_error_response(&stdio_response);
                let http_error = assert_tool_error_response(&http_response);
                assert_eq!(
                    stdio_error["code"],
                    json!("capability_required"),
                    "hidden tool {tool} on {label}: {stdio_error}"
                );
                assert_eq!(http_error["code"], json!("capability_required"));
                for key in ["required_tier", "present_tier", "method"] {
                    assert_eq!(
                        stdio_error["details"][key], http_error["details"][key],
                        "hidden tool {tool} details {key} mismatch"
                    );
                }
                assert_eq!(
                    stdio_result_text(&stdio_response),
                    stdio_result_text(&http_response)
                );
            }
        }

        // Unknown tool name is adapter-side and never reaches Core.
        let unknown_body = rpc_request(
            json!(101),
            "tools/call",
            json!({ "name": "not_a_tool", "arguments": { "bogus": true } }),
        );
        let stdio_unknown = stdio.request_value(unknown_body.clone());
        let http_unknown = http_rpc_at(addr, &token, &unknown_body);
        let stdio_error = assert_tool_error_response(&stdio_unknown);
        let http_error = assert_tool_error_response(&http_unknown);
        assert_eq!(stdio_error, http_error);
        assert_eq!(stdio_error["code"], json!("invalid_request"));
        assert_eq!(stdio_error["details"]["reason"], json!("unknown_tool"));
        assert_eq!(stdio_error["details"]["tool"], json!("not_a_tool"));

        if label == "fw" {
            // Export completes and get_job summarizes it identically.
            let job_id = export_job_id.expect("export job id");
            let http_job = wait_http_job(addr, &token, &job_id);
            assert_eq!(
                http_job["structuredContent"]["kind"],
                json!("export_assets")
            );
            assert_eq!(http_job["structuredContent"]["status"], json!("succeeded"));
            assert_eq!(
                http_job["structuredContent"]["result"]["export_assets"]["success_count"],
                json!(1)
            );
            let stdio_job = stdio.request_value(rpc_request(
                json!(102),
                "tools/call",
                json!({"name":"get_job","arguments":{"job_id":job_id}}),
            ));
            let stdio_job = assert_success_tool(&stdio_job);
            assert_eq!(stdio_job, http_job);

            // Per-item failure shapes are identical across transports.
            let missing_id = "018f4c2a-0000-7000-8000-000000000077";
            let get_body = rpc_request(
                json!(103),
                "tools/call",
                json!({"name":"get_assets","arguments":{"items":[
                    {"asset_id": fixture.a.asset_id},
                    {"asset_id": missing_id}
                ]}}),
            );
            let stdio_get = assert_success_tool(&stdio.request_value(get_body.clone()));
            let http_get = assert_success_tool(&http_rpc_at(addr, &token, &get_body));
            assert_eq!(stdio_get, http_get);
            let missing_item = &http_get["structuredContent"]["items"][1];
            assert_eq!(missing_item["ok"], json!(false));
            assert_eq!(missing_item["error"]["code"], json!("not_found"));
            assert_eq!(
                missing_item["error"]["message"],
                json!("resource not found")
            );
            assert_eq!(missing_item["error"]["details"], json!({}));

            let move_body = rpc_request(
                json!(104),
                "tools/call",
                json!({"name":"move_assets","arguments":{"dry_run":true,"items":[
                    {"asset_id": fixture.a.asset_id, "placement":{"path":"/per-item/a"}},
                    {"asset_id": missing_id, "placement":{"path":"/per-item/missing"}}
                ]}}),
            );
            let stdio_move = assert_success_tool(&stdio.request_value(move_body.clone()));
            let http_move = assert_success_tool(&http_rpc_at(addr, &token, &move_body));
            assert_eq!(stdio_move, http_move);
            assert_eq!(
                http_move["structuredContent"]["items"][1]["ok"],
                json!(false)
            );
            assert_eq!(
                http_move["structuredContent"]["items"][1]["error"]["code"],
                json!("not_found")
            );

            // Idempotent retry across transports returns the original result.
            let idem_body = rpc_request(
                json!(105),
                "tools/call",
                json!({
                    "name": "update_metadata",
                    "arguments": {
                        "idempotency_key": "matrix-idem-1",
                        "items": [{
                            "asset_id": fixture.d.asset_id,
                            "expected_metadata_revision": revision_d,
                            "mode": "merge",
                            "patch": { "notes": "跨传输幂等" }
                        }]
                    }
                }),
            );
            let stdio_write = assert_success_tool(&stdio.request_value(idem_body.clone()));
            let http_write = assert_success_tool(&http_rpc_at(addr, &token, &idem_body));
            assert_eq!(stdio_write, http_write);
            assert_eq!(
                http_write["structuredContent"]["status"],
                json!("succeeded")
            );
            assert_eq!(
                asset_revision(&mut fixture.admin, &fixture.d.asset_id),
                revision_d + 1
            );

            // Idempotency key reuse with different parameters is a conflict.
            let conflict_body = rpc_request(
                json!(106),
                "tools/call",
                json!({
                    "name": "update_metadata",
                    "arguments": {
                        "idempotency_key": "matrix-idem-1",
                        "items": [{
                            "asset_id": fixture.d.asset_id,
                            "expected_metadata_revision": revision_d,
                            "mode": "merge",
                            "patch": { "notes": "不同参数" }
                        }]
                    }
                }),
            );
            let stdio_conflict = stdio.request_value(conflict_body.clone());
            let http_conflict = http_rpc_at(addr, &token, &conflict_body);
            assert_eq!(stdio_conflict, http_conflict);
            let conflict_error = assert_tool_error_response(&http_conflict);
            assert_eq!(conflict_error["code"], json!("conflict"));
            assert_eq!(
                conflict_error["details"]["reason"],
                json!("idempotency_key_reused_with_different_params")
            );

            // Protected target paths fail identically across transports.
            let protected_body = rpc_request(
                json!(107),
                "tools/call",
                json!({
                    "name": "export_assets",
                    "arguments": {
                        "target_dir": fixture.library.to_string_lossy(),
                        "items": [{ "asset_id": fixture.a.asset_id }]
                    }
                }),
            );
            let stdio_scope = stdio.request_value(protected_body.clone());
            let http_scope = http_rpc_at(addr, &token, &protected_body);
            assert_eq!(stdio_scope, http_scope);
            let scope_error = assert_tool_error_response(&http_scope);
            assert_eq!(scope_error["code"], json!("invalid_request"));
            assert_eq!(scope_error["details"]["field"], json!("target_dir"));
            assert_eq!(scope_error["details"]["reason"], json!("path_not_allowed"));

            // Revoked session: all mapped tools fail before schema validation,
            // unknown names remain unknown_tool, and RPC errors stay HTTP 200.
            fixture
                .admin
                .admin_session_revoke(
                    &RevokeSessionParams {
                        session_id: session.session.session_id.clone(),
                    },
                    None,
                )
                .expect("revoke full session");
            for tool in ALL_TOOLS {
                let body = rpc_request(
                    json!(201),
                    "tools/call",
                    json!({ "name": tool, "arguments": {} }),
                );
                let stdio_revoked = stdio.request_value(body.clone());
                let http_raw = http_raw_rpc_at(addr, &token, &body);
                assert_eq!(http_raw.status, 200);
                assert_eq!(http_raw.header("content-type"), Some("application/json"));
                let http_revoked = http_raw.json();
                assert_eq!(stdio_revoked, http_revoked, "revoked tool {tool}");
                let error = assert_tool_error_response(&http_revoked);
                assert_eq!(error["code"], json!("unauthenticated"), "tool {tool}");
                assert_eq!(error["message"], json!("session revoked"));
                assert_eq!(error["details"]["reason"], json!("session_revoked"));
            }
            let unknown_revoked = rpc_request(
                json!(202),
                "tools/call",
                json!({ "name": "not_a_tool", "arguments": { "bogus": true } }),
            );
            let stdio_unknown = stdio.request_value(unknown_revoked.clone());
            let http_unknown = http_rpc_at(addr, &token, &unknown_revoked);
            assert_eq!(stdio_unknown, http_unknown);
            let unknown_error = assert_tool_error_response(&http_unknown);
            assert_eq!(unknown_error["code"], json!("invalid_request"));
            assert_eq!(unknown_error["details"]["reason"], json!("unknown_tool"));

            let list_body = rpc_request(json!(203), "tools/list", json!({}));
            let stdio_list_revoked = stdio.request_value(list_body.clone());
            let http_list_raw = http_raw_rpc_at(addr, &token, &list_body);
            assert_eq!(http_list_raw.status, 200);
            assert_eq!(
                http_list_raw.header("content-type"),
                Some("application/json")
            );
            let http_list_revoked = http_list_raw.json();
            assert_eq!(stdio_list_revoked, http_list_revoked);
            assert_eq!(http_list_revoked["error"]["code"], json!(-32000));
            assert_eq!(
                http_list_revoked["error"]["data"]["code"],
                json!("unauthenticated")
            );
            assert_eq!(
                http_list_revoked["error"]["data"]["details"]["reason"],
                json!("session_revoked")
            );
        }

        drop(stdio);
        let status = server.shutdown();
        #[cfg(unix)]
        assert!(status.success());
        #[cfg(not(unix))]
        let _ = status;
    }

    fixture.stop();
}

#[test]
fn http_search_pagination_missing_fields_errors_and_stale_version() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "search-http", CapabilityTier::ReadOnly);
    let ready = fixture._tmp.path().join("search-ready.json");
    let stdout = fixture._tmp.path().join("search.stdout");
    let stderr = fixture._tmp.path().join("search.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();
    let mut stdio = McpClient::start(&fixture.runtime, &token);
    let init = stdio.request_value(rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "search", "version": "1" }
        }),
    ));
    assert_eq!(
        http_rpc_at(
            addr,
            &token,
            &rpc_request(
                json!(1),
                "initialize",
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "search", "version": "1" }
                })
            )
        ),
        init
    );

    // limit/next_cursor paging over the four fixture assets.
    let first_body = rpc_request(
        json!(2),
        "tools/call",
        json!({"name":"search_assets","arguments":{"limit":2}}),
    );
    let stdio_first = assert_success_tool(&stdio.request_value(first_body.clone()));
    let http_first = assert_success_tool(&http_rpc_at(addr, &token, &first_body));
    assert_eq!(
        normalize_search_result(stdio_first.clone()),
        normalize_search_result(http_first.clone())
    );
    let first_structured = &http_first["structuredContent"];
    assert_eq!(first_structured["has_more"], json!(true));
    let cursor = first_structured["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_string();
    let first_ids: Vec<String> = first_structured["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["asset_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(first_ids.len(), 2);

    let second_body = rpc_request(
        json!(3),
        "tools/call",
        json!({"name":"search_assets","arguments":{"limit":2,"cursor":cursor}}),
    );
    let stdio_second = assert_success_tool(&stdio.request_value(second_body.clone()));
    let http_second = assert_success_tool(&http_rpc_at(addr, &token, &second_body));
    assert_eq!(
        normalize_search_result(stdio_second),
        normalize_search_result(http_second.clone())
    );
    let second_structured = &http_second["structuredContent"];
    assert_eq!(second_structured["has_more"], json!(false));
    assert!(
        second_structured
            .get("next_cursor")
            .is_none_or(Value::is_null)
    );
    let second_ids: Vec<String> = second_structured["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["asset_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(second_ids.len(), 2);
    assert!(second_ids.iter().all(|id| !first_ids.contains(id)));

    // Missing-field keyset paging uses asset_id order and the same cursor.
    let mut missing_ids = Vec::new();
    let mut next_cursor: Option<String> = None;
    for page in 0..4 {
        let mut arguments = json!({
            "filters": { "missing_fields": ["notes"] },
            "limit": 1
        });
        if let Some(cursor) = next_cursor.take() {
            arguments["cursor"] = json!(cursor);
        }
        let body = rpc_request(
            json!(10 + page),
            "tools/call",
            json!({"name":"search_assets","arguments":arguments}),
        );
        let result = assert_success_tool(&http_rpc_at(addr, &token, &body));
        if page == 0 {
            let stdio_result = assert_success_tool(&stdio.request_value(body.clone()));
            assert_eq!(
                normalize_search_result(stdio_result),
                normalize_search_result(result.clone())
            );
        }
        let structured = &result["structuredContent"];
        let items = structured["items"].as_array().expect("items");
        assert_eq!(items.len(), 1, "page {page}: {structured}");
        missing_ids.push(items[0]["asset_id"].as_str().unwrap().to_string());
        let has_more = structured["has_more"].as_bool().expect("has_more");
        if has_more {
            next_cursor = structured["next_cursor"].as_str().map(str::to_string);
            assert!(next_cursor.is_some());
        } else {
            assert!(next_cursor.is_none());
            break;
        }
    }
    missing_ids.sort();
    missing_ids.dedup();
    assert_eq!(missing_ids.len(), 4, "ids: {missing_ids:?}");
    let mut sorted = missing_ids.clone();
    sorted.sort();
    assert_eq!(missing_ids, sorted);

    // Invalid cursor and schema errors stay HTTP 200 tool errors and match stdio.
    for body in [
        rpc_request(
            json!(20),
            "tools/call",
            json!({"name":"search_assets","arguments":{"cursor":"not-a-valid-cursor"}}),
        ),
        rpc_request(
            json!(21),
            "tools/call",
            json!({"name":"search_assets","arguments":{"limit":51}}),
        ),
        rpc_request(
            json!(22),
            "tools/call",
            json!({"name":"get_assets","arguments":{}}),
        ),
    ] {
        let stdio_response = stdio.request_value(body.clone());
        let http_response = http_rpc_at(addr, &token, &body);
        assert_eq!(stdio_response, http_response);
        let error = assert_tool_error_response(&http_response);
        assert_eq!(error["code"], json!("invalid_request"));
    }
    let bad_cursor = http_tool_at(
        addr,
        &token,
        "search_assets",
        json!({"cursor":"not-a-valid-cursor"}),
    );
    let bad_cursor_error = assert_tool_error_response(&bad_cursor);
    assert_eq!(
        bad_cursor_error["details"]["reason"],
        json!("invalid_cursor")
    );
    assert_eq!(bad_cursor_error["details"]["field"], json!("cursor"));

    let bad_limit = http_tool_at(addr, &token, "search_assets", json!({"limit":51}));
    let bad_limit_error = assert_tool_error_response(&bad_limit);
    assert_eq!(bad_limit_error["details"]["field"], json!("limit"));
    assert_eq!(bad_limit_error["details"]["reason"], json!("out_of_range"));

    let bad_get = http_tool_at(addr, &token, "get_assets", json!({}));
    let bad_get_error = assert_tool_error_response(&bad_get);
    assert_eq!(bad_get_error["details"]["field"], json!("items"));
    assert_eq!(bad_get_error["details"]["reason"], json!("missing_field"));

    drop(stdio);
    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    // Stale version error is mapped identically over both transports.
    let full = issue_session(
        &mut fixture.admin,
        "stale-http",
        CapabilityTier::FullContentWrite,
    );
    let stale_ready = fixture._tmp.path().join("stale-ready.json");
    let stale_stdout = fixture._tmp.path().join("stale.stdout");
    let stale_stderr = fixture._tmp.path().join("stale.stderr");
    let stale_server = HttpServer::start(
        &fixture.runtime,
        &full.token,
        &[],
        "127.0.0.1:0",
        &stale_ready,
        &stale_stdout,
        &stale_stderr,
    );
    let mut stale_stdio = McpClient::start(&fixture.runtime, &full.token);
    stale_stdio.initialize_and_notify();
    let stale_body = rpc_request(
        json!(30),
        "tools/call",
        json!({
            "name": "set_frame_structure",
            "arguments": {
                "asset_id": fixture.a.asset_id,
                "expected_version": fixture.b.version_id,
                "frame_structure": grid_frame_structure(24.0),
                "dry_run": true
            }
        }),
    );
    let stdio_stale = stale_stdio.request_value(stale_body.clone());
    let http_stale = http_rpc_at(stale_server.addr, &full.token, &stale_body);
    assert_eq!(stdio_stale, http_stale);
    let stale_error = assert_tool_error_response(&http_stale);
    assert_eq!(stale_error["code"], json!("stale_version"));
    assert_eq!(
        stale_error["details"]["current"]["current_version_id"],
        json!(fixture.a.version_id)
    );
    drop(stale_stdio);
    let status = stale_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

#[test]
fn http_resources_content_preview_errors_and_revocation() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "resource-http",
        CapabilityTier::ReadOnly,
    );
    let ready = fixture._tmp.path().join("res-ready.json");
    let stdout = fixture._tmp.path().join("res.stdout");
    let stderr = fixture._tmp.path().join("res.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();
    let mut stdio = McpClient::start(&fixture.runtime, &token);
    let init = rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "resources", "version": "1" }
        }),
    );
    assert_eq!(
        stdio.request_value(init.clone()),
        http_rpc_at(addr, &token, &init)
    );

    // get_previews returns text, image and resource_link blocks on HTTP.
    let preview_body = rpc_request(
        json!(2),
        "tools/call",
        json!({"name":"get_previews","arguments":{
            "asset_id": fixture.a.asset_id,
            "version_id": fixture.a.version_id,
            "kind": "filmstrip"
        }}),
    );
    let stdio_preview = assert_success_tool(&stdio.request_value(preview_body.clone()));
    let http_preview = assert_success_tool(&http_rpc_at(addr, &token, &preview_body));
    assert_eq!(stdio_preview, http_preview);
    let preview_blocks = http_preview["content"].as_array().expect("blocks");
    let block_types: Vec<&str> = preview_blocks
        .iter()
        .map(|block| block["type"].as_str().expect("block type"))
        .collect();
    assert_eq!(block_types, vec!["text", "image", "resource_link"]);
    assert_eq!(preview_blocks[1]["mimeType"], json!("image/png"));
    assert!(preview_blocks[1]["data"].as_str().is_some());
    let preview_id = http_preview["structuredContent"]["preview"]["preview_id"]
        .as_str()
        .expect("preview id")
        .to_string();
    let preview_uri = format!("shiori://preview/{preview_id}");
    assert_eq!(preview_blocks[2]["uri"], json!(preview_uri));
    assert_eq!(
        preview_blocks[2]["name"],
        json!(format!("preview {preview_id}"))
    );

    // resources/list is static empty without touching Core.
    let listed_body = rpc_request(json!(3), "resources/list", json!({}));
    let stdio_list = stdio.request_value(listed_body.clone());
    let http_list = http_rpc_at(addr, &token, &listed_body);
    assert_eq!(stdio_list, http_list);
    assert_eq!(http_list["result"], json!({ "resources": [] }));

    // resources/read preview resource matches stdio and carries manifest meta.
    let preview_read_body = rpc_request(json!(4), "resources/read", json!({ "uri": preview_uri }));
    let stdio_preview_read = stdio.request_value(preview_read_body.clone());
    let http_preview_read = http_rpc_at(addr, &token, &preview_read_body);
    assert_eq!(stdio_preview_read, http_preview_read);
    let preview_contents = http_preview_read["result"]["contents"].as_array().unwrap();
    assert_eq!(preview_contents.len(), 1);
    assert_eq!(preview_contents[0]["uri"], json!(preview_uri));
    assert_eq!(preview_contents[0]["mimeType"], json!("image/png"));
    assert_eq!(preview_contents[0]["blob"], preview_blocks[1]["data"]);
    assert_eq!(
        preview_contents[0]["_meta"]["shiori"]["preview"],
        http_preview["structuredContent"]["preview"]
    );

    // resources/read content resource returns the original bytes and metadata.
    let content_uri = format!(
        "shiori://content/{}/{}/primary",
        fixture.a.asset_id, fixture.a.version_id
    );
    let content_read_body = rpc_request(json!(5), "resources/read", json!({ "uri": content_uri }));
    let stdio_content_read = stdio.request_value(content_read_body.clone());
    let http_content_read = http_rpc_at(addr, &token, &content_read_body);
    assert_eq!(stdio_content_read, http_content_read);
    let entry = &http_content_read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(content_uri));
    assert_eq!(entry["mimeType"], json!("image/png"));
    assert!(entry["blob"].as_str().is_some());
    let meta = &entry["_meta"]["shiori"];
    assert_eq!(meta["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(meta["version_id"], json!(fixture.a.version_id));
    assert_eq!(meta["file_role"], json!("primary"));
    assert_eq!(meta["ordinal"], json!(0));
    assert_eq!(meta["sha256"], json!(fixture.samples.atlas_sha256));
    assert_eq!(meta["size_bytes"], json!(fixture.samples.atlas_len));

    // Resource errors: malformed URI -> -32602; missing/invisible -> generic -32000 not_found.
    for uri in [
        "shiori://content/not-a-uuid/not-a-uuid/primary",
        "shiori://content/018f4c2a-0000-7000-8000-000000000001/018f4c2a-0000-7000-8000-000000000002",
        "shiori://content/018f4c2a-0000-7000-8000-000000000001/018f4c2a-0000-7000-8000-000000000002/primary?x=1",
        "shiori://preview/not-a-preview-id",
        "shiori://preview/pv_0123456789abcdef0123456789abcdef/extra",
    ] {
        let body = rpc_request(json!(6), "resources/read", json!({ "uri": uri }));
        let stdio_response = stdio.request_value(body.clone());
        let http_response = http_rpc_at(addr, &token, &body);
        assert_eq!(stdio_response, http_response, "uri {uri}");
        assert_eq!(http_response["error"]["code"], json!(-32602), "uri {uri}");
    }
    let bad_params = rpc_request(json!(7), "resources/read", json!({}));
    assert_eq!(
        stdio.request_value(bad_params.clone()),
        http_rpc_at(addr, &token, &bad_params)
    );
    assert_eq!(
        http_rpc_at(addr, &token, &bad_params)["error"]["code"],
        json!(-32602)
    );
    for uri in [
        "shiori://preview/dpv_0123456789abcdef0123456789abcdef".to_string(),
        "shiori://preview/pv_ffffffffffffffffffffffffffffffff".to_string(),
        format!(
            "shiori://content/{}/{}/primary",
            "018f4c2a-0000-7000-8000-000000000099", fixture.a.version_id
        ),
    ] {
        let body = rpc_request(json!(8), "resources/read", json!({ "uri": uri }));
        let stdio_response = stdio.request_value(body.clone());
        let http_response = http_rpc_at(addr, &token, &body);
        assert_eq!(stdio_response, http_response, "uri {uri}");
        let error = &http_response["error"];
        assert_eq!(error["code"], json!(-32000), "uri {uri}");
        assert_eq!(error["message"], json!("resource read failed"));
        assert_eq!(error["data"]["code"], json!("not_found"));
        assert_eq!(error["data"]["message"], json!("resource not found"));
        assert_eq!(error["data"]["details"], json!({}));
    }

    // read_content full image vs ranged/truncated blocks on HTTP.
    let read_full_body = rpc_request(
        json!(9),
        "tools/call",
        json!({"name":"read_content","arguments":{"asset_id":fixture.a.asset_id}}),
    );
    let stdio_full = assert_success_tool(&stdio.request_value(read_full_body.clone()));
    let http_full = assert_success_tool(&http_rpc_at(addr, &token, &read_full_body));
    assert_eq!(stdio_full, http_full);
    let full_blocks = http_full["content"].as_array().unwrap();
    let full_types: Vec<&str> = full_blocks
        .iter()
        .map(|block| block["type"].as_str().unwrap())
        .collect();
    assert_eq!(full_types, vec!["text", "image", "resource_link"]);
    assert_eq!(http_full["structuredContent"]["encoding"], json!("base64"));
    assert!(http_full["structuredContent"].get("data_base64").is_none());
    assert_eq!(
        http_full["structuredContent"]["resource_uri"],
        json!(content_uri)
    );

    let read_range_body = rpc_request(
        json!(10),
        "tools/call",
        json!({"name":"read_content","arguments":{
            "asset_id": fixture.a.asset_id,
            "offset": 0,
            "max_bytes": 128
        }}),
    );
    let stdio_range = assert_success_tool(&stdio.request_value(read_range_body.clone()));
    let http_range = assert_success_tool(&http_rpc_at(addr, &token, &read_range_body));
    assert_eq!(stdio_range, http_range);
    assert_eq!(http_range["structuredContent"]["truncated"], json!(true));
    assert_eq!(
        http_range["structuredContent"]["bytes_returned"],
        json!(128)
    );
    assert!(http_range["structuredContent"]["data_base64"].is_string());
    assert!(
        http_range["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] != json!("image"))
    );

    // Revocation invalidates resources/read while resources/list stays static.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke resource session");
    let revoked_list_body = rpc_request(json!(11), "resources/list", json!({}));
    let stdio_revoked_list = stdio.request_value(revoked_list_body.clone());
    let http_revoked_list = http_rpc_at(addr, &token, &revoked_list_body);
    assert_eq!(stdio_revoked_list, http_revoked_list);
    assert_eq!(http_revoked_list["result"], json!({ "resources": [] }));
    for uri in [content_uri, preview_uri] {
        let body = rpc_request(json!(12), "resources/read", json!({ "uri": uri }));
        let stdio_revoked = stdio.request_value(body.clone());
        let http_revoked = http_rpc_at(addr, &token, &body);
        assert_eq!(stdio_revoked, http_revoked, "revoked uri {uri}");
        assert_eq!(http_revoked["error"]["code"], json!(-32000));
        assert_eq!(
            http_revoked["error"]["data"]["code"],
            json!("unauthenticated")
        );
        assert_eq!(
            http_revoked["error"]["data"]["details"]["reason"],
            json!("session_revoked")
        );
    }
    let revoked_init_body = rpc_request(
        json!(13),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "resources", "version": "1" }
        }),
    );
    let stdio_revoked_init = stdio.request_value(revoked_init_body.clone());
    let http_revoked_init = http_rpc_at(addr, &token, &revoked_init_body);
    assert_eq!(stdio_revoked_init, http_revoked_init);
    assert_eq!(http_revoked_init["error"]["code"], json!(-32000));
    assert_eq!(
        http_revoked_init["error"]["data"]["code"],
        json!("unauthenticated")
    );
    assert_eq!(
        http_revoked_init["error"]["data"]["details"]["reason"],
        json!("session_revoked")
    );

    drop(stdio);
    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

fn large_noise_png(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    let mut state: u32 = 0x9E37_79B9;
    for byte in &mut rgba {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = (state >> 24) as u8;
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&rgba).expect("png data");
    }
    output
}

#[test]
fn http_resources_content_too_large_and_ranged_content_read() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    let sample_dir = samples_root.join("large");
    fs::create_dir_all(&sample_dir).expect("sample dir");
    let png = large_noise_png(2304, 2304);
    assert!(png.len() > 16 * 1024 * 1024);
    fs::write(sample_dir.join("noise.png"), &png).expect("sample write");

    let (core, mut admin) = common::CoreProc::start(&library, &runtime, &log);
    let root_id = common::add_root(&mut admin, &samples_root);
    let manifest = shiori_api::ImportManifest {
        items: vec![shiori_api::ImportManifestItem {
            source: "large/noise.png".to_string(),
            metadata: Some(shiori_api::MetadataFields::default()),
            frame_structure: Some(shiori_api::FrameStructureSpec {
                mode: shiori_api::FrameStructureMode::Single,
                grid: None,
                empty_keys: None,
                sequences: None,
                frames: None,
            }),
            files: None,
            placement: None,
        }],
    };
    let (_job_id, items) = common::commit_manifest(&mut admin, &root_id, manifest);
    let asset_id = items[0].asset_id.clone().expect("asset id");
    let version_id = items[0].version_id.clone().expect("version id");
    let session = issue_session(&mut admin, "http-large", CapabilityTier::ReadOnly);

    let ready = tmp.path().join("large-ready.json");
    let stdout = tmp.path().join("large.stdout");
    let stderr = tmp.path().join("large.stderr");
    let server = HttpServer::start(
        &runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let token = session.token.clone();
    let addr = server.addr;
    let init = rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "large", "version": "1" }
        }),
    );
    assert_eq!(
        http_rpc_at(addr, &token, &init)["result"]["protocolVersion"],
        json!("2025-06-18")
    );

    let uri = format!("shiori://content/{asset_id}/{version_id}/primary");
    let body = rpc_request(json!(2), "resources/read", json!({ "uri": uri }));
    let response = http_rpc_at(addr, &token, &body);
    assert_eq!(response["error"]["code"], json!(-32000));
    assert_eq!(response["error"]["message"], json!("resource read failed"));
    let data = &response["error"]["data"];
    assert_eq!(data["code"], json!("invalid_request"));
    assert_eq!(data["details"]["reason"], json!("content_too_large"));
    assert_eq!(data["details"]["max_bytes"], json!(16 * 1024 * 1024));
    assert_eq!(data["details"]["total_size"], json!(png.len() as u64));

    let boundary_offset: u64 = 16 * 1024 * 1024;
    let body = rpc_request(
        json!(3),
        "tools/call",
        json!({
            "name": "read_content",
            "arguments": {
                "asset_id": asset_id,
                "offset": boundary_offset,
                "max_bytes": 1024
            }
        }),
    );
    let response = assert_success_tool(&http_rpc_at(addr, &token, &body));
    let structured = &response["structuredContent"];
    assert_eq!(structured["offset"], json!(boundary_offset));
    assert_eq!(structured["bytes_returned"], json!(1024));
    assert_eq!(structured["truncated"], json!(true));
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(structured["data_base64"].as_str().expect("data_base64"))
        .expect("base64");
    assert_eq!(
        bytes,
        &png[boundary_offset as usize..boundary_offset as usize + 1024]
    );
    assert!(
        response["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] != json!("image"))
    );

    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    core.stop();
}

#[test]
fn http_shared_server_state_restart_and_concurrent_requests() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "state-http", CapabilityTier::ReadOnly);
    let token = session.token.clone();

    let init_request = |id: u64| {
        rpc_request(
            json!(id),
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": { "listChanged": true } },
                "clientInfo": { "name": "state", "version": "1" }
            }),
        )
    };

    // One initialize establishes shared state for subsequent HTTP requests.
    let ready1 = fixture._tmp.path().join("state1-ready.json");
    let stdout1 = fixture._tmp.path().join("state1.stdout");
    let stderr1 = fixture._tmp.path().join("state1.stderr");
    let server1 = HttpServer::start(
        &fixture.runtime,
        &token,
        &[],
        "127.0.0.1:0",
        &ready1,
        &stdout1,
        &stderr1,
    );
    let addr1 = server1.addr;
    assert_eq!(
        http_rpc_at(addr1, &token, &init_request(1))["result"]["protocolVersion"],
        json!("2025-06-18")
    );
    let first_list = http_rpc_at(
        addr1,
        &token,
        &rpc_request(json!(2), "tools/list", json!({})),
    );
    assert_eq!(first_list["result"]["tools"].as_array().unwrap().len(), 13);
    let called = http_tool_at(addr1, &token, "list_facets", json!({}));
    assert_eq!(assert_success_tool(&called)["isError"], json!(false));

    // Concurrent requests are serialized through the single Server instance.
    let mut threads = Vec::new();
    for index in 0..8u64 {
        let addr = addr1;
        let token = token.clone();
        let asset_id = fixture.a.asset_id.clone();
        threads.push(thread::spawn(move || {
            let body = if index % 2 == 0 {
                rpc_request(json!(1000 + index), "ping", json!({}))
            } else {
                rpc_request(
                    json!(1000 + index),
                    "tools/call",
                    json!({
                        "name": "get_assets",
                        "arguments": { "items": [{ "asset_id": asset_id }] }
                    }),
                )
            };
            let response = http_rpc_at(addr, &token, &body);
            (index, response)
        }));
    }
    for handle in threads {
        let (index, response) = handle.join().expect("join concurrent request");
        assert_eq!(response["id"], json!(1000 + index));
        if index % 2 == 0 {
            assert_eq!(response["result"], json!({}));
        } else {
            assert_eq!(response["result"]["isError"], json!(false));
            assert_eq!(
                response["result"]["structuredContent"]["items"][0]["asset_id"],
                json!(fixture.a.asset_id)
            );
        }
    }
    let status = server1.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    // A restarted server resets in-process state and works after initialize.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set tier before restart");
    let ready2 = fixture._tmp.path().join("state2-ready.json");
    let stdout2 = fixture._tmp.path().join("state2.stdout");
    let stderr2 = fixture._tmp.path().join("state2.stderr");
    let server2 = HttpServer::start(
        &fixture.runtime,
        &token,
        &[],
        "127.0.0.1:0",
        &ready2,
        &stdout2,
        &stderr2,
    );
    let addr2 = server2.addr;
    assert_eq!(
        http_rpc_at(addr2, &token, &init_request(1))["result"]["protocolVersion"],
        json!("2025-06-18")
    );
    let restarted = http_raw_rpc_at(
        addr2,
        &token,
        &rpc_request(json!(2), "tools/list", json!({})),
    );
    assert_eq!(restarted.status, 200);
    assert_eq!(restarted.header("content-type"), Some("application/json"));
    let restarted_value = restarted.json();
    assert_eq!(
        restarted_value["result"]["tools"].as_array().unwrap().len(),
        15
    );
    let status = server2.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

#[test]
fn http_auto_session_ready_file_token_reuse_and_revoke_reopen() {
    let mut fixture = Fixture::setup();
    let state_dir = fixture._tmp.path().join("http-auto-state");
    let state = state_dir.to_string_lossy().into_owned();
    let envs = [
        ("SHIORI_STATE_DIR", state.as_str()),
        ("SHIORI_PRINCIPAL_ID", "http-auto"),
        ("SHIORI_CLIENT_NAME", "auto-http"),
    ];
    let ready1 = fixture._tmp.path().join("http-auto-ready-1.json");
    let stdout1 = fixture._tmp.path().join("http-auto-1.stdout");
    let stderr1 = fixture._tmp.path().join("http-auto-1.stderr");
    let server = HttpServer::start_with_env(
        &fixture.runtime,
        None,
        &envs,
        &[],
        "127.0.0.1:0",
        &ready1,
        &stdout1,
        &stderr1,
    );
    assert!(server.token.starts_with("shiori_"));
    assert!(!server.stderr().contains(&server.token));
    let raw = fs::read(&ready1).expect("read auto ready file");
    let ready_value: Value = serde_json::from_slice(&raw).expect("ready json");
    assert_eq!(ready_value["token"], json!(server.token));

    let init = server.rpc(&rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "auto-http", "version": "1" }
        }),
    ));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    let listed = server.rpc(&rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);

    let sessions = fixture
        .admin
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions")
        .sessions;
    let auto = sessions
        .iter()
        .find(|session| session.principal.id == "http-auto")
        .expect("auto session");
    assert_eq!(auto.tier, CapabilityTier::ReadOnly);
    assert_eq!(auto.adapter, "mcp");
    assert_eq!(auto.client_name.as_deref(), Some("auto-http"));
    assert!(auto.never_expires);
    let first_session_id = auto.session_id.clone();

    let ready2 = fixture._tmp.path().join("http-auto-ready-2.json");
    let stdout2 = fixture._tmp.path().join("http-auto-2.stdout");
    let stderr2 = fixture._tmp.path().join("http-auto-2.stderr");
    let server2 = HttpServer::start_with_env(
        &fixture.runtime,
        None,
        &envs,
        &[],
        "127.0.0.1:0",
        &ready2,
        &stdout2,
        &stderr2,
    );
    assert_eq!(server2.token, server.token);
    let count = fixture
        .admin
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions")
        .sessions
        .iter()
        .filter(|session| session.principal.id == "http-auto")
        .count();
    assert_eq!(count, 1);
    let _ = server2.shutdown();

    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: first_session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("elevate auto session");
    let listed = server.rpc(&rpc_request(json!(3), "tools/list", json!({})));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 15);

    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: first_session_id.clone(),
            },
            None,
        )
        .expect("revoke auto session");
    let listed = server.rpc(&rpc_request(json!(4), "tools/list", json!({})));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);
    let sessions = fixture
        .admin
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions")
        .sessions;
    let auto_sessions: Vec<_> = sessions
        .iter()
        .filter(|session| session.principal.id == "http-auto")
        .collect();
    assert_eq!(auto_sessions.len(), 2);
    assert!(
        auto_sessions
            .iter()
            .any(|session| session.session_id != first_session_id && session.never_expires)
    );

    let status = server.shutdown();
    #[cfg(unix)]
    {
        assert!(status.success());
        assert!(!ready1.exists(), "ready file must be removed on exit");
    }
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

struct AutoCoreGuard {
    runtime: std::path::PathBuf,
}

impl Drop for AutoCoreGuard {
    fn drop(&mut self) {
        if let Ok(mut admin) = ApiClient::connect_admin(&self.runtime) {
            let _ = admin.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while ApiClient::connect_admin(&self.runtime).is_ok() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn http_library_directory_autostarts_core_and_serves_library() {
    let temp = tempfile::tempdir().expect("tempdir");
    let library = temp.path().join("library");
    let seed_runtime = temp.path().join("seed-runtime");
    let seed_log = temp.path().join("seed-core.log");
    let (seed, mut seed_admin) = common::CoreProc::start(&library, &seed_runtime, &seed_log);
    let library_id = seed_admin
        .admin_server_info()
        .expect("seed admin server info")
        .server
        .library_id;
    drop(seed_admin);
    seed.stop();

    let runtime_root = temp.path().join("run-root");
    fs::create_dir_all(&runtime_root).expect("runtime root");
    let state_root = temp.path().join("state-root");
    let runtime_root_text = runtime_root.to_string_lossy().into_owned();
    let state_root_text = state_root.to_string_lossy().into_owned();
    let runtime_key = if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "XDG_RUNTIME_DIR"
    };
    let runtime = if cfg!(windows) {
        runtime_root.join("Shiori").join("runtime")
    } else {
        runtime_root.join("shiori")
    };
    let _guard = AutoCoreGuard {
        runtime: runtime.clone(),
    };
    let ready_path = temp.path().join("ready.json");
    let stdout_path = temp.path().join("http.stdout");
    let stderr_path = temp.path().join("http.stderr");
    let envs = [
        (runtime_key, runtime_root_text.as_str()),
        ("SHIORI_STATE_DIR", state_root_text.as_str()),
        ("SHIORI_PRINCIPAL_ID", "gateway-http"),
        ("SHIORI_ADAPTER", "mcp"),
    ];
    let server = HttpServer::start_with_library(
        &library,
        None,
        &envs,
        "127.0.0.1:0",
        &ready_path,
        &stdout_path,
        &stderr_path,
    );
    let init = server.rpc(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "http-library-test", "version": "1.0" }
        }
    }));
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    let listed = server.rpc(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    }));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);

    let mut admin =
        ApiClient::connect_admin(&runtime).expect("auto-started Core at default runtime");
    let info = admin.admin_server_info().expect("admin server info");
    assert_eq!(info.server.library_id, library_id);
    let first_pid = info.server.pid;

    // A second HTTP adapter reuses the same library Core.
    let ready2 = temp.path().join("ready2.json");
    let stdout2 = temp.path().join("http2.stdout");
    let stderr2 = temp.path().join("http2.stderr");
    let server2 = HttpServer::start_with_library(
        &library,
        None,
        &envs,
        "127.0.0.1:0",
        &ready2,
        &stdout2,
        &stderr2,
    );
    let init2 = server2.rpc(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "http-library-test-2", "version": "1.0" }
        }
    }));
    assert!(
        init2.get("error").is_none(),
        "second initialize failed: {init2}"
    );
    let info_again = admin
        .admin_server_info()
        .expect("admin server info after reuse");
    if let (Some(first), Some(second)) = (first_pid, info_again.server.pid) {
        assert_eq!(first, second, "second HTTP adapter must reuse the Core");
    }
    let stdout_text = server.stdout();
    let stderr_text = server.stderr();
    let token_text = server.token.clone();
    assert!(
        stdout_text.is_empty(),
        "HTTP adapter stdout must stay empty"
    );
    for secret in [
        library.to_string_lossy().into_owned(),
        runtime.to_string_lossy().into_owned(),
        runtime_root.to_string_lossy().into_owned(),
        token_text,
    ] {
        assert!(
            !stderr_text.contains(&secret),
            "HTTP adapter stderr leaked sensitive text: {stderr_text}"
        );
    }
    let status2 = server2.shutdown();
    let status = server.shutdown();
    #[cfg(unix)]
    {
        assert!(
            status2.success(),
            "second server exit status: {status2}; stderr: {stderr2:?}"
        );
        assert!(
            status.success(),
            "server exit status: {status}; stderr: {stderr_path:?}"
        );
        assert!(!ready_path.exists(), "ready file must be removed on exit");
        assert!(
            !ready2.exists(),
            "second ready file must be removed on exit"
        );
    }
    #[cfg(not(unix))]
    {
        let _ = (status2, status, ready_path, ready2, stderr2, stderr_path);
    }

    // Core stays alive after the HTTP adapter exits.
    let mut admin_again =
        ApiClient::connect_admin(&runtime).expect("Core remains running after HTTP exit");
    assert_eq!(
        admin_again
            .admin_server_info()
            .expect("admin server info after exit")
            .server
            .library_id,
        library_id
    );
    let _ = admin_again.admin_shutdown();
    let deadline = Instant::now() + Duration::from_secs(5);
    while ApiClient::connect_admin(&runtime).is_ok() {
        assert!(Instant::now() < deadline, "auto-started Core did not stop");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn http_tools_call_and_resources_read_accept_meta() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "params-meta-http",
        CapabilityTier::ReadOnly,
    );
    let ready = fixture._tmp.path().join("params-meta-ready.json");
    let stdout = fixture._tmp.path().join("params-meta.stdout");
    let stderr = fixture._tmp.path().join("params-meta.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();
    let init = rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "params-meta-http", "version": "1" }
        }),
    );
    let init_response = http_rpc_at(addr, &token, &init);
    assert!(
        init_response.get("error").is_none() || init_response["error"].is_null(),
        "initialize failed: {init_response}"
    );

    // tools/call accepts RequestParams `_meta` with and without arguments.
    let with_arguments = rpc_request(
        json!(2),
        "tools/call",
        json!({
            "name": "search_assets",
            "arguments": { "query": "向上爆发" },
            "_meta": { "progressToken": "http-p1" }
        }),
    );
    let search = assert_success_tool(&http_rpc_at(addr, &token, &with_arguments));
    assert!(
        !search["structuredContent"]["items"]
            .as_array()
            .expect("items")
            .is_empty()
    );
    let without_arguments = rpc_request(
        json!(3),
        "tools/call",
        json!({
            "name": "get_capabilities",
            "_meta": { "progressToken": "http-p2" }
        }),
    );
    assert_success_tool(&http_rpc_at(addr, &token, &without_arguments));

    // resources/read accepts `_meta` and reads the resource.
    let content_uri = format!(
        "shiori://content/{}/{}/primary",
        fixture.a.asset_id, fixture.a.version_id
    );
    let read = rpc_request(
        json!(4),
        "resources/read",
        json!({
            "uri": content_uri,
            "_meta": { "progressToken": "http-p3" }
        }),
    );
    let read_response = http_rpc_at(addr, &token, &read);
    assert!(
        read_response.get("error").is_none() || read_response["error"].is_null(),
        "resources/read failed: {read_response}"
    );
    assert_eq!(
        read_response["result"]["contents"][0]["mimeType"],
        json!("image/png")
    );

    // Unknown params keys remain Invalid params; argument validation is unchanged.
    let unknown_call = rpc_request(
        json!(5),
        "tools/call",
        json!({ "name": "get_capabilities", "arguments": {}, "extra": true }),
    );
    assert_eq!(
        http_rpc_at(addr, &token, &unknown_call)["error"]["code"],
        json!(-32602)
    );
    let unknown_read = rpc_request(
        json!(6),
        "resources/read",
        json!({
            "uri": content_uri,
            "_meta": { "progressToken": "http-p4" },
            "extra": true
        }),
    );
    assert_eq!(
        http_rpc_at(addr, &token, &unknown_read)["error"]["code"],
        json!(-32602)
    );
    let invalid_arguments = rpc_request(
        json!(7),
        "tools/call",
        json!({
            "name": "get_capabilities",
            "arguments": { "bogus": true },
            "_meta": { "progressToken": "http-p5" }
        }),
    );
    let error = assert_tool_error_response(&http_rpc_at(addr, &token, &invalid_arguments));
    assert_eq!(error["code"], json!("invalid_request"));
    assert_eq!(error["details"]["reason"], json!("unknown_field"));

    let _ = server.shutdown();
    fixture.stop();
}
