use super::*;

pub(crate) const ALL_TOOLS: [&str; 21] = [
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

pub(crate) const READ_TOOLS: [&str; 6] = [
    "search_assets",
    "get_assets",
    "get_previews",
    "read_content",
    "list_facets",
    "get_job",
];

pub(crate) const METADATA_TOOLS: [&str; 2] = ["update_metadata", "update_collections"];

pub(crate) const CONTENT_TOOLS: [&str; 6] = [
    "import_assets",
    "replace_asset_content",
    "set_frame_structure",
    "move_assets",
    "delete_assets",
    "restore_assets",
];

pub(crate) fn visible_tools_for(tier: CapabilityTier) -> Vec<&'static str> {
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

pub(crate) struct RawRequest {
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

pub(crate) struct RawResponse {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl RawResponse {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn has_header(&self, name: &str) -> bool {
        self.header(name).is_some()
    }

    pub(crate) fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|error| {
            panic!(
                "response body is not JSON ({error}): {:?}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

pub(crate) fn host_header(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), addr.port()),
        SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), addr.port()),
    }
}

pub(crate) fn set_header(request: &mut RawRequest, name: &str, value: &str) {
    request
        .headers
        .retain(|(header, _)| !header.eq_ignore_ascii_case(name));
    request.headers.push((name.to_string(), value.to_string()));
}

pub(crate) fn remove_header(request: &mut RawRequest, name: &str) {
    request
        .headers
        .retain(|(header, _)| !header.eq_ignore_ascii_case(name));
}

pub(crate) fn add_header(request: &mut RawRequest, name: &str, value: &str) {
    request.headers.push((name.to_string(), value.to_string()));
}

pub(crate) fn default_post_at(addr: SocketAddr, token: &str, body: &Value) -> RawRequest {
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

pub(crate) fn raw_post_at(addr: SocketAddr, token: &str, body: Vec<u8>) -> RawRequest {
    let length = body.len();
    let mut request = default_post_at(addr, token, &json!(null));
    request.body = body;
    set_header(&mut request, "Content-Length", &length.to_string());
    request
}

pub(crate) fn send_raw(addr: SocketAddr, request: &RawRequest) -> RawResponse {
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

pub(crate) fn parse_response(bytes: &[u8]) -> RawResponse {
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

pub(crate) fn rpc_request(id: Value, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub(crate) fn rpc_notification(method: &str) -> Value {
    json!({ "jsonrpc": "2.0", "method": method })
}

pub(crate) fn http_rpc_at(addr: SocketAddr, token: &str, body: &Value) -> Value {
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

pub(crate) fn http_tool_at(addr: SocketAddr, token: &str, name: &str, arguments: Value) -> Value {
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

pub(crate) fn http_raw_rpc_at(addr: SocketAddr, token: &str, body: &Value) -> RawResponse {
    send_raw(addr, &default_post_at(addr, token, body))
}

pub(crate) fn assert_api_error(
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

pub(crate) fn parse_sse(response: &RawResponse) -> Vec<Value> {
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

pub(crate) struct HttpServer {
    pub(crate) child: Child,
    pub(crate) addr: SocketAddr,
    pub(crate) stdout_path: std::path::PathBuf,
    pub(crate) stderr_path: std::path::PathBuf,
    pub(crate) token: String,
    pub(crate) finished: bool,
}

impl HttpServer {
    pub(crate) fn start(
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
    pub(crate) fn start_with_env(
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
    pub(crate) fn start_with_library(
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
    pub(crate) fn start_configured(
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

    pub(crate) fn post(&self, body: &Value) -> RawResponse {
        send_raw(self.addr, &default_post_at(self.addr, &self.token, body))
    }

    pub(crate) fn rpc(&self, body: &Value) -> Value {
        http_rpc_at(self.addr, &self.token, body)
    }

    pub(crate) fn tool(&self, name: &str, arguments: Value) -> Value {
        http_tool_at(self.addr, &self.token, name, arguments)
    }

    pub(crate) fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    pub(crate) fn stdout(&self) -> String {
        fs::read_to_string(&self.stdout_path).unwrap_or_default()
    }

    pub(crate) fn shutdown(mut self) -> ExitStatus {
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

pub(crate) fn run_http_without_env(
    args: &[&str],
    runtime: Option<&Path>,
    token: Option<&str>,
) -> Output {
    run_http_with_envs(args, runtime, token, &[])
}

pub(crate) fn run_http_with_envs(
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

pub(crate) fn issue_session_with_quota(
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

pub(crate) fn wait_stderr_contains(server: &HttpServer, needle: &str) {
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

pub(crate) fn replace_number_after(text: &str, marker: &str) -> String {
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

pub(crate) fn normalize_search_result(mut result: Value) -> Value {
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

pub(crate) fn assert_success_tool(response: &Value) -> Value {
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

pub(crate) fn stdio_result_text(response: &Value) -> String {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

pub(crate) fn assert_tool_error_response(response: &Value) -> Value {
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

pub(crate) fn asset_revision(admin: &mut ApiClient, asset_id: &str) -> u64 {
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

pub(crate) fn matrix_tool_args(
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

pub(crate) fn wait_http_job(addr: SocketAddr, token: &str, job_id: &str) -> Value {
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

pub(crate) struct AutoCoreGuard {
    pub(crate) runtime: std::path::PathBuf,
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
