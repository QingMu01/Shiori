//! Desktop-managed loopback HTTP MCP endpoints.
//!
//! The shell starts `shiori-mcp http` on a literal loopback address with a
//! private ready-file, reads the bound address and token, and keeps the child
//! alive until stopped or the desktop exits. The token never enters logs,
//! preferences or command-line arguments.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use shiori_api::ApiError;

use crate::core::errors::{internal_error, invalid_request};

const START_TIMEOUT: Duration = Duration::from_secs(8);
const READY_POLL: Duration = Duration::from_millis(40);
const PORT_BASE: u16 = 39000;
const PORT_SPAN: u16 = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct McpHttpEndpoint {
    pub running: bool,
    pub principal_id: String,
    pub listen: String,
    pub url: String,
    pub token: String,
    pub pid: u32,
}

#[derive(Debug, Deserialize)]
struct ReadyFile {
    transport: String,
    listen: String,
    #[serde(default)]
    token: Option<String>,
}

struct HostedServer {
    child: Child,
    ready_file: PathBuf,
    endpoint: McpHttpEndpoint,
}

impl HostedServer {
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.ready_file);
    }
}

impl Drop for HostedServer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) struct McpHttpManager {
    servers: Mutex<HashMap<String, HostedServer>>,
}

impl Default for McpHttpManager {
    fn default() -> Self {
        Self::new()
    }
}

impl McpHttpManager {
    pub(crate) fn new() -> Self {
        Self {
            servers: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn stop_all(&self) {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, mut server) in servers.drain() {
            server.stop();
        }
    }
}

fn fnv1a(value: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn preferred_port(principal_id: &str) -> u16 {
    PORT_BASE + (fnv1a(principal_id) % u64::from(PORT_SPAN)) as u16
}

fn ready_file_name(principal_id: &str) -> String {
    format!("endpoint-{:016x}.json", fnv1a(principal_id))
}

fn validate_identity_value(value: &str, field: &str) -> Result<String, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid_request("missing_field", field, "值不能为空。"));
    }
    if trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
        return Err(invalid_request(
            "invalid_value",
            field,
            "值过长或包含控制字符。",
        ));
    }
    Ok(trimmed.to_string())
}

fn optional_identity_value(value: Option<&str>, field: &str) -> Result<Option<String>, ApiError> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some(_) => validate_identity_value(value.unwrap_or_default(), field).map(Some),
    }
}

fn endpoint_from_ready_value(
    principal_id: &str,
    value: &Value,
    pid: u32,
) -> Result<McpHttpEndpoint, ApiError> {
    let ready: ReadyFile = serde_json::from_value(value.clone()).map_err(|_| {
        internal_error(
            "mcp_http_ready_invalid",
            "MCP HTTP 服务写入的就绪信息无效。",
        )
    })?;
    if ready.transport != "http" || ready.listen.trim().is_empty() {
        return Err(internal_error(
            "mcp_http_ready_invalid",
            "MCP HTTP 服务写入的就绪信息无效。",
        ));
    }
    let token = ready
        .token
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            internal_error("mcp_http_token_missing", "MCP HTTP 服务没有返回会话令牌。")
        })?;
    let listen = ready.listen.trim().to_string();
    Ok(McpHttpEndpoint {
        running: true,
        principal_id: principal_id.to_string(),
        url: format!("http://{listen}/mcp"),
        listen,
        token,
        pid,
    })
}

fn ensure_ready_dir(runtime_dir: &Path) -> Result<PathBuf, ApiError> {
    let directory = runtime_dir.join("mcp-http");
    fs::create_dir_all(&directory).map_err(|error| {
        internal_error(
            "mcp_http_dir",
            format!("无法创建 MCP HTTP 运行时目录：{error}"),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&directory, fs::Permissions::from_mode(0o700));
    }
    Ok(directory)
}

fn configure_hidden_process(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
}

fn spawn_endpoint(
    binary: &Path,
    runtime_dir: &Path,
    ready_file: &Path,
    listen: &str,
    principal_id: &str,
    display_name: Option<&str>,
    client_name: Option<&str>,
) -> Result<HostedServer, ApiError> {
    let _ = fs::remove_file(ready_file);
    let runtime_text = runtime_dir.to_string_lossy().into_owned();
    let ready_text = ready_file.to_string_lossy().into_owned();
    let mut command = Command::new(binary);
    command
        .args([
            "http",
            "--runtime-dir",
            &runtime_text,
            "--listen",
            listen,
            "--ready-file",
            &ready_text,
        ])
        .env_remove("SHIORI_SESSION_TOKEN")
        .env_remove("SHIORI_LIBRARY_DIR")
        .env_remove("SHIORI_PRINCIPAL_DISPLAY_NAME")
        .env_remove("SHIORI_CLIENT_NAME")
        .env("SHIORI_PRINCIPAL_KIND", "ai")
        .env("SHIORI_PRINCIPAL_ID", principal_id)
        .env("SHIORI_ADAPTER", "mcp");
    if let Some(display_name) = display_name {
        command.env("SHIORI_PRINCIPAL_DISPLAY_NAME", display_name);
    }
    if let Some(client_name) = client_name {
        command.env("SHIORI_CLIENT_NAME", client_name);
    }
    configure_hidden_process(&mut command);
    let mut child = command.spawn().map_err(|error| {
        internal_error(
            "mcp_http_spawn",
            format!("无法启动 {}：{error}", binary.display()),
        )
    })?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if ready_file.is_file() {
            let parsed = fs::read(ready_file)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .ok_or_else(|| {
                    internal_error(
                        "mcp_http_ready_invalid",
                        "MCP HTTP 服务写入的就绪信息无效。",
                    )
                })
                .and_then(|value| endpoint_from_ready_value(principal_id, &value, child.id()));
            match parsed {
                Ok(endpoint) => {
                    return Ok(HostedServer {
                        child,
                        ready_file: ready_file.to_path_buf(),
                        endpoint,
                    });
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = fs::remove_file(ready_file);
                    return Err(error);
                }
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = fs::remove_file(ready_file);
                return Err(internal_error(
                    "mcp_http_exited",
                    format!("MCP HTTP 服务在就绪前退出（{status}）。"),
                )
                .with_detail("exited", true));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(ready_file);
                return Err(internal_error(
                    "mcp_http_wait",
                    format!("无法检查 MCP HTTP 服务状态：{error}"),
                ));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(ready_file);
            return Err(internal_error(
                "mcp_http_timeout",
                "等待 MCP HTTP 服务就绪超时。",
            ));
        }
        std::thread::sleep(READY_POLL);
    }
}

pub(crate) fn start(
    manager: &McpHttpManager,
    binary: &Path,
    runtime_dir: &Path,
    principal_id: &str,
    display_name: Option<&str>,
    client_name: Option<&str>,
) -> Result<McpHttpEndpoint, ApiError> {
    let principal_id = validate_identity_value(principal_id, "principal_id")?;
    let display_name = optional_identity_value(display_name, "display_name")?;
    let client_name = optional_identity_value(client_name, "client_name")?;
    if !binary.is_file() {
        return Err(internal_error(
            "mcp_binary_not_found",
            format!("找不到独立的 shiori-mcp 可执行文件：{}", binary.display()),
        ));
    }

    {
        let mut servers = manager
            .servers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(server) = servers.get_mut(&principal_id) {
            match server.child.try_wait() {
                Ok(None) => return Ok(server.endpoint.clone()),
                _ => {
                    if let Some(mut stale) = servers.remove(&principal_id) {
                        stale.stop();
                    }
                }
            }
        }
    }

    let ready_dir = ensure_ready_dir(runtime_dir)?;
    let ready_file = ready_dir.join(ready_file_name(&principal_id));
    let preferred = format!("127.0.0.1:{}", preferred_port(&principal_id));
    let attempts = [preferred.as_str(), "127.0.0.1:0"];
    let mut last_error = None;
    let mut started: Option<HostedServer> = None;
    for (index, listen) in attempts.iter().enumerate() {
        match spawn_endpoint(
            binary,
            runtime_dir,
            &ready_file,
            listen,
            &principal_id,
            display_name.as_deref(),
            client_name.as_deref(),
        ) {
            Ok(server) => {
                started = Some(server);
                break;
            }
            Err(error) => {
                let retryable = error.details.get("exited").and_then(Value::as_bool) == Some(true);
                last_error = Some(error);
                if !(retryable && index == 0) {
                    break;
                }
            }
        }
    }
    let server = started.ok_or_else(|| {
        last_error.unwrap_or_else(|| internal_error("mcp_http_start", "无法启动 MCP HTTP 服务。"))
    })?;
    let endpoint = server.endpoint.clone();
    let mut servers = manager
        .servers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(existing) = servers.get_mut(&principal_id) {
        match existing.child.try_wait() {
            Ok(None) => return Ok(existing.endpoint.clone()),
            _ => {
                if let Some(mut stale) = servers.remove(&principal_id) {
                    stale.stop();
                }
            }
        }
    }
    servers.insert(principal_id, server);
    Ok(endpoint)
}

pub(crate) fn status(
    manager: &McpHttpManager,
    principal_id: &str,
) -> Result<Option<McpHttpEndpoint>, ApiError> {
    let principal_id = validate_identity_value(principal_id, "principal_id")?;
    let mut servers = manager
        .servers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let Some(server) = servers.get_mut(&principal_id) else {
        return Ok(None);
    };
    if matches!(server.child.try_wait(), Ok(None)) {
        return Ok(Some(server.endpoint.clone()));
    }
    if let Some(mut stale) = servers.remove(&principal_id) {
        stale.stop();
    }
    Ok(None)
}

pub(crate) fn stop(manager: &McpHttpManager, principal_id: &str) -> Result<(), ApiError> {
    let principal_id = validate_identity_value(principal_id, "principal_id")?;
    let mut servers = manager
        .servers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(mut server) = servers.remove(&principal_id) {
        server.stop();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    #[test]
    fn preferred_port_and_ready_name_are_stable_and_bounded() {
        let port = preferred_port("agent-dsh");
        assert!((PORT_BASE..PORT_BASE + PORT_SPAN).contains(&port));
        assert_eq!(port, preferred_port("agent-dsh"));
        assert_eq!(ready_file_name("agent-dsh"), ready_file_name("agent-dsh"));
        assert!(ready_file_name("agent-dsh").ends_with(".json"));
    }

    #[test]
    fn ready_value_requires_http_transport_listen_and_token() {
        let endpoint = endpoint_from_ready_value(
            "agent-dsh",
            &json!({
                "transport": "http",
                "listen": "127.0.0.1:39123",
                "token": "shiori_test",
                "pid": 42
            }),
            99,
        )
        .unwrap();
        assert_eq!(endpoint.listen, "127.0.0.1:39123");
        assert_eq!(endpoint.url, "http://127.0.0.1:39123/mcp");
        assert_eq!(endpoint.token, "shiori_test");
        assert_eq!(endpoint.pid, 99);

        let missing_token = endpoint_from_ready_value(
            "agent-dsh",
            &json!({"transport": "http", "listen": "127.0.0.1:39123"}),
            99,
        )
        .unwrap_err();
        assert_eq!(
            missing_token.details.get("reason").and_then(Value::as_str),
            Some("mcp_http_token_missing")
        );
        let wrong_transport = endpoint_from_ready_value(
            "agent-dsh",
            &json!({"transport": "stdio", "listen": "127.0.0.1:39123", "token": "x"}),
            99,
        )
        .unwrap_err();
        assert_eq!(
            wrong_transport
                .details
                .get("reason")
                .and_then(Value::as_str),
            Some("mcp_http_ready_invalid")
        );
    }

    #[test]
    fn identity_validation_rejects_empty_and_control_values() {
        assert!(validate_identity_value("  ", "principal_id").is_err());
        assert!(validate_identity_value("bad\nvalue", "principal_id").is_err());
        assert_eq!(
            validate_identity_value(" agent-dsh ", "principal_id").unwrap(),
            "agent-dsh"
        );
        assert!(
            optional_identity_value(Some("  "), "display_name")
                .unwrap()
                .is_none()
        );
    }
}
