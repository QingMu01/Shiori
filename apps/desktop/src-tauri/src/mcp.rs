//! Desktop information helpers and safe MCP client config installation.
//!
//! Installing an MCP entry merges only the `shiori` server into `mcpServers`,
//! preserves unrelated configuration, backs up an existing file before
//! rewriting it, and writes atomically.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};
use shiori_api::ApiError;

use crate::core::errors::{internal_error, invalid_request};
use crate::fsutil::write_atomic;

const DEFAULT_LIBRARY_DIR_NAME: &str = "Shiori";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct McpConfigInstallResult {
    pub written_path: String,
    pub config_path: String,
    pub backup_path: Option<String>,
    pub changed: bool,
    pub created: bool,
    pub written: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct McpConfigPreviewResult {
    pub config_path: String,
    pub merged_text: String,
    pub changed: bool,
    pub created: bool,
}

pub(crate) fn mcp_binary_name() -> &'static str {
    if cfg!(windows) {
        "shiori-mcp.exe"
    } else {
        "shiori-mcp"
    }
}

/// Resolves the MCP adapter path and whether that file exists.
///
/// An explicit `SHIORI_MCP_BIN` wins even if it points at a missing or oddly
/// named file so the UI can show what will be written into client configs.
pub(crate) fn resolve_mcp_binary(
    current_exe: Option<&Path>,
    env_override: Option<&Path>,
) -> (PathBuf, &'static str, bool) {
    let expected_name = mcp_binary_name();
    if let Some(path) = env_override {
        return (path.to_path_buf(), "env", path.is_file());
    }
    let candidate = current_exe
        .and_then(Path::parent)
        .map(|parent| parent.join(expected_name))
        .unwrap_or_else(|| PathBuf::from(expected_name));
    let exists = candidate.is_file();
    (candidate, "sibling", exists)
}

pub(crate) fn default_library_parent(
    document_dir: Option<PathBuf>,
    home_dir: Option<PathBuf>,
    temp_dir: PathBuf,
) -> PathBuf {
    let base = document_dir
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| home_dir.filter(|path| !path.as_os_str().is_empty()))
        .unwrap_or(temp_dir);
    base.join(DEFAULT_LIBRARY_DIR_NAME)
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn validate_config_path(config_path: &Path) -> Result<(), ApiError> {
    if config_path.as_os_str().is_empty() {
        return Err(invalid_request(
            "missing_field",
            "config_path",
            "请填写 MCP 配置文件路径。",
        ));
    }
    if config_path.to_string_lossy().contains('\0') {
        return Err(invalid_request(
            "invalid_value",
            "config_path",
            "MCP 配置文件路径包含无效字符。",
        ));
    }
    if !config_path.is_absolute() {
        return Err(invalid_request(
            "not_absolute",
            "config_path",
            "MCP 配置文件路径必须是绝对路径。",
        ));
    }
    if config_path.file_name().is_none() {
        return Err(invalid_request(
            "invalid_path",
            "config_path",
            "MCP 配置文件路径无效。",
        ));
    }
    let parent = config_path
        .parent()
        .ok_or_else(|| invalid_request("invalid_path", "config_path", "MCP 配置文件路径无效。"))?;
    match fs::metadata(parent) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(invalid_request(
                "parent_not_directory",
                "config_path",
                "MCP 配置文件的上级路径不是文件夹。",
            ));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(invalid_request(
                "parent_missing",
                "config_path",
                "MCP 配置文件所在的文件夹不存在。",
            ));
        }
        Err(error) => {
            return Err(invalid_request(
                "not_readable",
                "config_path",
                format!("无法访问 MCP 配置文件所在文件夹：{error}"),
            ));
        }
    }
    Ok(())
}

fn read_existing_config(
    config_path: &Path,
) -> Result<Option<(Vec<u8>, fs::Permissions)>, ApiError> {
    match fs::metadata(config_path) {
        Ok(metadata) if metadata.is_dir() => Err(invalid_request(
            "is_directory",
            "config_path",
            "MCP 配置路径指向的是文件夹。",
        )),
        Ok(metadata) if metadata.is_file() => {
            let bytes = fs::read(config_path).map_err(|error| {
                internal_error(
                    "config_read_failed",
                    format!("无法读取 MCP 配置文件：{error}"),
                )
            })?;
            Ok(Some((bytes, metadata.permissions())))
        }
        Ok(_) => Err(invalid_request(
            "not_a_regular_file",
            "config_path",
            "MCP 配置文件必须是常规文件。",
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if fs::symlink_metadata(config_path).is_ok() {
                return Err(invalid_request(
                    "invalid_path",
                    "config_path",
                    "MCP 配置文件路径无效。",
                ));
            }
            Ok(None)
        }
        Err(error) => Err(internal_error(
            "config_read_failed",
            format!("无法读取 MCP 配置文件信息：{error}"),
        )),
    }
}

const DEFAULT_SERVER_KEY: &str = "shiori";
const MAX_SERVER_KEY_CHARS: usize = 128;

fn resolve_server_key(server_key: Option<&str>) -> Result<String, ApiError> {
    let trimmed = server_key.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return Ok(DEFAULT_SERVER_KEY.to_string());
    }
    if trimmed.chars().count() > MAX_SERVER_KEY_CHARS {
        return Err(invalid_request(
            "invalid_value",
            "server_key",
            format!("MCP server key must be at most {MAX_SERVER_KEY_CHARS} characters."),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(invalid_request(
            "invalid_value",
            "server_key",
            "MCP server key contains control characters.",
        ));
    }
    Ok(trimmed.to_string())
}

fn build_new_document(entry: &Value, server_key: &str) -> Value {
    let mut servers = Map::new();
    servers.insert(server_key.to_string(), entry.clone());
    let mut root = Map::new();
    root.insert("mcpServers".to_string(), Value::Object(servers));
    Value::Object(root)
}

fn merge_existing_document(
    existing: &Value,
    entry: &Value,
    server_key: &str,
) -> Result<Value, ApiError> {
    let Some(root) = existing.as_object() else {
        return Err(invalid_request(
            "invalid_config",
            "config_path",
            "现有配置的根节点必须是 JSON 对象。",
        ));
    };
    let mut merged_root = root.clone();
    let mut servers = match root.get("mcpServers") {
        None => Map::new(),
        Some(Value::Object(servers)) => servers.clone(),
        Some(_) => {
            return Err(invalid_request(
                "invalid_config",
                "config_path",
                "现有配置中的 mcpServers 必须是 JSON 对象。",
            ));
        }
    };
    servers.insert(server_key.to_string(), entry.clone());
    merged_root.insert("mcpServers".to_string(), Value::Object(servers));
    Ok(Value::Object(merged_root))
}

fn encode_document(document: &Value) -> Result<String, ApiError> {
    let mut text = serde_json::to_string_pretty(document)
        .map_err(|error| internal_error("config_encode", format!("无法生成 MCP 配置：{error}")))?;
    text.push('\n');
    Ok(text)
}

fn create_backup(config_path: &Path, bytes: &[u8], timestamp: i64) -> Result<PathBuf, ApiError> {
    let file_name = config_path
        .file_name()
        .ok_or_else(|| invalid_request("invalid_path", "config_path", "MCP 配置文件路径无效。"))?;
    let base = format!("{}.bak-{}", file_name.to_string_lossy(), timestamp.max(0));
    for suffix in 0..1_000 {
        let candidate_name = if suffix == 0 {
            base.clone()
        } else {
            format!("{base}-{suffix}")
        };
        let candidate = config_path.with_file_name(candidate_name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(&candidate) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(internal_error(
                    "backup_failed",
                    format!("备份现有 MCP 配置失败：{error}"),
                ));
            }
        };
        let result = file.write_all(bytes).and_then(|_| file.sync_all());
        drop(file);
        if let Err(error) = result {
            let _ = fs::remove_file(&candidate);
            return Err(internal_error(
                "backup_failed",
                format!("写入 MCP 配置备份失败：{error}"),
            ));
        }
        return Ok(candidate);
    }
    Err(internal_error(
        "backup_failed",
        "无法创建唯一的 MCP 配置备份文件。",
    ))
}

pub(crate) fn preview_mcp_config_at(
    config_path: &Path,
    entry: &Value,
    server_key: Option<&str>,
) -> Result<McpConfigPreviewResult, ApiError> {
    validate_config_path(config_path)?;
    if !entry.is_object() {
        return Err(invalid_request(
            "invalid_type",
            "entry",
            "MCP 服务器配置必须是 JSON 对象。",
        ));
    }
    let server_key = resolve_server_key(server_key)?;
    let display_path = path_to_string(config_path);
    match read_existing_config(config_path)? {
        None => {
            let document = build_new_document(entry, &server_key);
            let merged_text = encode_document(&document)?;
            Ok(McpConfigPreviewResult {
                config_path: display_path,
                merged_text,
                changed: true,
                created: true,
            })
        }
        Some((bytes, _permissions)) => {
            let text = std::str::from_utf8(&bytes).map_err(|_| {
                invalid_request("invalid_json", "config_path", "现有配置不是合法的 JSON。")
            })?;
            let existing_value: Value = serde_json::from_str(text).map_err(|_| {
                invalid_request("invalid_json", "config_path", "现有配置不是合法的 JSON。")
            })?;
            let merged = merge_existing_document(&existing_value, entry, &server_key)?;
            let changed = merged != existing_value;
            let merged_text = if changed {
                encode_document(&merged)?
            } else {
                // Keep the byte-for-byte existing document when nothing changes.
                text.to_string()
            };
            Ok(McpConfigPreviewResult {
                config_path: display_path,
                merged_text,
                changed,
                created: false,
            })
        }
    }
}

pub(crate) fn install_mcp_config_at(
    config_path: &Path,
    entry: &Value,
    timestamp: i64,
    server_key: Option<&str>,
) -> Result<McpConfigInstallResult, ApiError> {
    validate_config_path(config_path)?;
    if !entry.is_object() {
        return Err(invalid_request(
            "invalid_type",
            "entry",
            "MCP 服务器配置必须是 JSON 对象。",
        ));
    }
    let server_key = resolve_server_key(server_key)?;
    let display_path = path_to_string(config_path);
    match read_existing_config(config_path)? {
        None => {
            let document = build_new_document(entry, &server_key);
            let text = encode_document(&document)?;
            write_atomic(config_path, text.as_bytes(), false).map_err(|error| {
                internal_error("config_write_failed", format!("写入 MCP 配置失败：{error}"))
            })?;
            Ok(McpConfigInstallResult {
                written_path: display_path.clone(),
                config_path: display_path,
                backup_path: None,
                changed: true,
                created: true,
                written: true,
            })
        }
        Some((bytes, permissions)) => {
            let text = std::str::from_utf8(&bytes).map_err(|_| {
                invalid_request("invalid_json", "config_path", "现有配置不是合法的 JSON。")
            })?;
            let existing_value: Value = serde_json::from_str(text).map_err(|_| {
                invalid_request("invalid_json", "config_path", "现有配置不是合法的 JSON。")
            })?;
            let merged = merge_existing_document(&existing_value, entry, &server_key)?;
            if merged == existing_value {
                return Ok(McpConfigInstallResult {
                    written_path: display_path.clone(),
                    config_path: display_path,
                    backup_path: None,
                    changed: false,
                    created: false,
                    written: false,
                });
            }
            let backup = create_backup(config_path, &bytes, timestamp)?;
            let merged_text = encode_document(&merged)?;
            write_atomic(config_path, merged_text.as_bytes(), false).map_err(|error| {
                internal_error("config_write_failed", format!("写入 MCP 配置失败：{error}"))
            })?;
            let _ = fs::set_permissions(config_path, permissions);
            Ok(McpConfigInstallResult {
                written_path: display_path.clone(),
                config_path: display_path,
                backup_path: Some(path_to_string(&backup)),
                changed: true,
                created: false,
                written: true,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::test_support::TempDir;

    fn detail<'a>(error: &'a ApiError, key: &str) -> Option<&'a str> {
        error.details.get(key).and_then(Value::as_str)
    }

    #[test]
    fn mcp_binary_prefers_env_then_sibling() {
        let dir = TempDir::new("mcp-binary");
        let exe = dir.path().join(if cfg!(windows) {
            "shiori-desktop.exe"
        } else {
            "shiori-desktop"
        });
        let sibling = dir.path().join(mcp_binary_name());
        fs::write(&sibling, b"").unwrap();
        let (path, source, exists) = resolve_mcp_binary(Some(&exe), None);
        assert_eq!(path, sibling);
        assert_eq!(source, "sibling");
        assert!(exists);

        let override_path = dir.path().join("custom-mcp");
        let (path, source, exists) = resolve_mcp_binary(Some(&exe), Some(&override_path));
        assert_eq!(path, override_path);
        assert_eq!(source, "env");
        assert!(!exists);

        let empty = TempDir::new("mcp-binary-missing");
        let missing_exe = empty.path().join("shiori-desktop");
        let (path, source, exists) = resolve_mcp_binary(Some(&missing_exe), None);
        assert_eq!(path, empty.path().join(mcp_binary_name()));
        assert_eq!(source, "sibling");
        assert!(!exists);
    }

    #[test]
    fn default_library_parent_falls_back_without_creating() {
        let document = PathBuf::from("/docs");
        let home = PathBuf::from("/home/me");
        let temp = PathBuf::from("/tmp");
        assert_eq!(
            default_library_parent(Some(document), Some(home.clone()), temp.clone()),
            PathBuf::from("/docs").join("Shiori")
        );
        assert_eq!(
            default_library_parent(None, Some(home.clone()), temp.clone()),
            PathBuf::from("/home/me").join("Shiori")
        );
        assert_eq!(
            default_library_parent(None, None, temp.clone()),
            PathBuf::from("/tmp").join("Shiori")
        );
    }

    #[test]
    fn install_creates_new_config_without_backup() {
        let dir = TempDir::new("mcp-new");
        let config = dir.path().join("client.json");
        let entry = json!({
            "command": "/opt/shiori/bin/shiori-mcp",
            "args": [],
            "env": {"SHIORI_RUNTIME_DIR": "/run/shiori"}
        });
        let result = install_mcp_config_at(&config, &entry, 1_000, None).unwrap();
        assert!(result.created);
        assert!(result.changed);
        assert!(result.written);
        assert_eq!(result.backup_path, None);
        assert_eq!(result.written_path, config.to_string_lossy());
        assert_eq!(result.config_path, config.to_string_lossy());
        let text = fs::read_to_string(&config).unwrap();
        assert!(text.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, json!({ "mcpServers": { "shiori": entry } }));

        let again = install_mcp_config_at(&config, &entry, 1_001, None).unwrap();
        assert!(!again.created);
        assert!(!again.changed);
        assert!(!again.written);
        assert_eq!(again.backup_path, None);
        assert_eq!(fs::read_to_string(&config).unwrap(), text);
        let backups: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".bak-"))
            .collect();
        assert!(backups.is_empty());
    }

    #[test]
    fn install_merges_preserves_keys_and_backs_up_existing_file() {
        let dir = TempDir::new("mcp-merge");
        let config = dir.path().join("settings.json");
        let original = format!(
            "{}\n",
            serde_json::to_string_pretty(&json!({
                "theme": "dark",
                "mcpServers": {
                    "other": {"command": "/bin/other", "args": ["--stdio"], "env": {}}
                }
            }))
            .unwrap()
        );
        fs::write(&config, &original).unwrap();
        let entry = json!({
            "command": "/opt/shiori/bin/shiori-mcp",
            "args": [],
            "env": {"SHIORI_ADAPTER": "mcp"}
        });
        let result = install_mcp_config_at(&config, &entry, 123_456, None).unwrap();
        assert!(!result.created);
        assert!(result.changed);
        assert!(result.written);
        let backup = result.backup_path.expect("backup path");
        assert_eq!(
            PathBuf::from(&backup),
            dir.path().join("settings.json.bak-123456")
        );
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);

        let parsed: Value = serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcpServers"]["other"]["command"], "/bin/other");
        assert_eq!(parsed["mcpServers"]["shiori"], entry);

        // Existing compact JSON with an identical entry is a semantic no-op.
        let compact = config.with_file_name("compact.json");
        let compact_text = serde_json::to_string(&json!({
            "theme": "light",
            "mcpServers": { "shiori": entry }
        }))
        .unwrap();
        fs::write(&compact, &compact_text).unwrap();
        let noop = install_mcp_config_at(&compact, &entry, 123_456, None).unwrap();
        assert!(!noop.changed);
        assert_eq!(noop.backup_path, None);
        assert_eq!(fs::read_to_string(&compact).unwrap(), compact_text);
    }

    #[test]
    fn preview_merges_without_writing_and_matches_install() {
        let dir = TempDir::new("mcp-preview");
        let config = dir.path().join("settings.json");
        let original =
            "{\"theme\":\"dark\",\"mcpServers\":{\"other\":{\"command\":\"/bin/other\"}}}\n";
        fs::write(&config, original).unwrap();
        let entry = json!({"command": "/opt/shiori/bin/shiori-mcp", "args": [], "env": {}});
        let preview = preview_mcp_config_at(&config, &entry, None).unwrap();
        assert_eq!(preview.config_path, config.to_string_lossy());
        assert!(preview.changed);
        assert!(!preview.created);
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
        let parsed: Value = serde_json::from_str(&preview.merged_text).unwrap();
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcpServers"]["other"]["command"], "/bin/other");
        assert_eq!(parsed["mcpServers"]["shiori"], entry);

        let missing = dir.path().join("new.json");
        let created_preview = preview_mcp_config_at(&missing, &entry, None).unwrap();
        assert!(created_preview.changed);
        assert!(created_preview.created);
        assert!(!missing.exists());
    }

    #[test]
    fn backup_name_collision_gets_a_suffix() {
        let dir = TempDir::new("mcp-backup-collision");
        let config = dir.path().join("settings.json");
        fs::write(&config, "{\"mcpServers\":{}}").unwrap();
        let existing_backup = dir.path().join("settings.json.bak-42");
        fs::write(&existing_backup, b"old backup").unwrap();
        let result = install_mcp_config_at(&config, &json!({"command": "mcp"}), 42, None).unwrap();
        assert_eq!(
            result.backup_path.as_deref(),
            Some(
                dir.path()
                    .join("settings.json.bak-42-1")
                    .to_string_lossy()
                    .as_ref()
            )
        );
        assert_eq!(fs::read(&existing_backup).unwrap(), b"old backup");
        assert_eq!(
            fs::read(dir.path().join("settings.json.bak-42-1")).unwrap(),
            b"{\"mcpServers\":{}}"
        );
    }

    #[test]
    fn invalid_existing_documents_are_rejected_without_changes() {
        let dir = TempDir::new("mcp-invalid");
        let config = dir.path().join("settings.json");
        let entry = json!({"command": "mcp"});

        for (content, reason) in [
            ("{not json", "invalid_json"),
            ("[]", "invalid_config"),
            ("{\"mcpServers\":[]}", "invalid_config"),
        ] {
            fs::write(&config, content).unwrap();
            let error = install_mcp_config_at(&config, &entry, 100, None).unwrap_err();
            assert_eq!(error.code, shiori_api::ErrorCode::InvalidRequest);
            assert_eq!(detail(&error, "field"), Some("config_path"));
            assert_eq!(detail(&error, "reason"), Some(reason));
            assert_eq!(fs::read_to_string(&config).unwrap(), content);
        }

        let error = install_mcp_config_at(&config, &json!(["bad"]), 100, None).unwrap_err();
        assert_eq!(detail(&error, "field"), Some("entry"));
        assert_eq!(detail(&error, "reason"), Some("invalid_type"));

        let relative = PathBuf::from("relative/client.json");
        let error = install_mcp_config_at(&relative, &entry, 100, None).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("not_absolute"));

        let missing_parent = dir.path().join("missing/client.json");
        let error = install_mcp_config_at(&missing_parent, &entry, 100, None).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("parent_missing"));

        let folder = dir.path().join("folder");
        fs::create_dir_all(&folder).unwrap();
        let error = install_mcp_config_at(&folder, &entry, 100, None).unwrap_err();
        assert_eq!(detail(&error, "reason"), Some("is_directory"));
    }

    #[test]
    fn custom_server_key_creates_merges_and_overwrites_only_its_entry() {
        let dir = TempDir::new("mcp-custom-key");
        let config = dir.path().join("settings.json");
        let entry = json!({
            "command": "/opt/shiori/bin/shiori-mcp",
            "args": ["--workspace", "ws-alpha"],
            "env": {"SHIORI_HUB_DIR": "/state/hub"}
        });

        let created = preview_mcp_config_at(&config, &entry, Some("  shiori-ws-alpha  ")).unwrap();
        assert!(created.changed && created.created);
        let parsed: Value = serde_json::from_str(&created.merged_text).unwrap();
        assert_eq!(parsed["mcpServers"].as_object().unwrap().len(), 1);
        assert_eq!(parsed["mcpServers"]["shiori-ws-alpha"], entry);
        assert!(parsed["mcpServers"].get("shiori").is_none());

        let installed =
            install_mcp_config_at(&config, &entry, 10, Some("shiori-ws-alpha")).unwrap();
        assert!(installed.created && installed.written);
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(parsed["mcpServers"]["shiori-ws-alpha"], entry);

        // Existing unrelated servers and the legacy default key stay intact.
        let existing = json!({
            "theme": "dark",
            "mcpServers": {
                "other": {"command": "/bin/other"},
                "shiori": {"command": "/old/shiori"},
                "shiori-ws-alpha": {"command": "/old/workspace", "args": []}
            }
        });
        fs::write(&config, serde_json::to_string_pretty(&existing).unwrap()).unwrap();
        let merged_entry =
            json!({"command": "/new/shiori-mcp", "args": ["--workspace", "ws-alpha"]});
        let preview =
            preview_mcp_config_at(&config, &merged_entry, Some("shiori-ws-alpha")).unwrap();
        assert!(preview.changed);
        let parsed: Value = serde_json::from_str(&preview.merged_text).unwrap();
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcpServers"]["other"]["command"], "/bin/other");
        assert_eq!(parsed["mcpServers"]["shiori"]["command"], "/old/shiori");
        assert_eq!(parsed["mcpServers"]["shiori-ws-alpha"], merged_entry);

        let installed =
            install_mcp_config_at(&config, &merged_entry, 20, Some("shiori-ws-alpha")).unwrap();
        assert!(installed.changed && installed.written);
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(parsed["mcpServers"]["other"]["command"], "/bin/other");
        assert_eq!(parsed["mcpServers"]["shiori"]["command"], "/old/shiori");
        assert_eq!(parsed["mcpServers"]["shiori-ws-alpha"], merged_entry);

        let noop =
            install_mcp_config_at(&config, &merged_entry, 21, Some("shiori-ws-alpha")).unwrap();
        assert!(!noop.changed && !noop.written && noop.backup_path.is_none());
    }

    #[test]
    fn server_key_defaults_to_shiori_when_missing_or_blank() {
        let dir = TempDir::new("mcp-default-key");
        let entry = json!({"command": "/opt/shiori/bin/shiori-mcp", "args": []});
        for (index, key) in [None, Some(""), Some("   ")].into_iter().enumerate() {
            let config = dir.path().join(format!("settings-{index}.json"));
            let preview = preview_mcp_config_at(&config, &entry, key).unwrap();
            let parsed: Value = serde_json::from_str(&preview.merged_text).unwrap();
            assert_eq!(parsed["mcpServers"]["shiori"], entry);
            assert_eq!(parsed["mcpServers"].as_object().unwrap().len(), 1);
            let installed = install_mcp_config_at(&config, &entry, 1, key).unwrap();
            assert!(installed.created);
            let parsed: Value =
                serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
            assert_eq!(parsed["mcpServers"]["shiori"], entry);
        }
    }

    #[test]
    fn invalid_server_keys_are_rejected_without_writing() {
        let dir = TempDir::new("mcp-invalid-key");
        let config = dir.path().join("settings.json");
        let entry = json!({"command": "/opt/shiori/bin/shiori-mcp"});
        let too_long = "k".repeat(MAX_SERVER_KEY_CHARS + 1);
        for bad in ["bad\nkey", "bad\tkey", too_long.as_str()] {
            let preview_error = preview_mcp_config_at(&config, &entry, Some(bad)).unwrap_err();
            assert_eq!(preview_error.code, shiori_api::ErrorCode::InvalidRequest);
            assert_eq!(detail(&preview_error, "field"), Some("server_key"));
            assert_eq!(detail(&preview_error, "reason"), Some("invalid_value"));
            let install_error = install_mcp_config_at(&config, &entry, 1, Some(bad)).unwrap_err();
            assert_eq!(install_error.code, shiori_api::ErrorCode::InvalidRequest);
            assert_eq!(detail(&install_error, "field"), Some("server_key"));
            assert_eq!(detail(&install_error, "reason"), Some("invalid_value"));
            assert!(!config.exists());
        }
        let max_key = "k".repeat(MAX_SERVER_KEY_CHARS);
        let preview = preview_mcp_config_at(&config, &entry, Some(&max_key)).unwrap();
        let parsed: Value = serde_json::from_str(&preview.merged_text).unwrap();
        assert_eq!(parsed["mcpServers"][max_key.as_str()], entry);
    }
}
