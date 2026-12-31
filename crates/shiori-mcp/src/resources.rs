//! `resources/list` and `resources/read` (docs/contracts/mcp.md §2.4, §5).

use serde_json::{Value, json};
use shiori_api::{
    ApiError, ContentReadResult, ErrorCode, FileRole, MAX_CONTENT_READ_BYTES, PreviewReadResult,
};

use crate::context::CallContext;
use crate::core_client::parse_result;
use crate::server::ServerConfig;

pub enum ResourceReadError {
    InvalidUri,
    Core(ApiError),
}

enum ParsedUri {
    Content {
        asset_id: String,
        version_id: String,
        file_role: FileRole,
        ordinal: u32,
        role_text: &'static str,
    },
    Preview {
        preview_id: String,
    },
}

fn is_lower_hex(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if *byte != b'-' {
                return false;
            }
        } else if !is_lower_hex(*byte) {
            return false;
        }
    }
    true
}

fn is_preview_id_with_prefix(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(is_lower_hex))
}

fn parse_file_role(text: &str) -> Option<(FileRole, &'static str)> {
    match text {
        "primary" => Some((FileRole::Primary, "primary")),
        "attachment" => Some((FileRole::Attachment, "attachment")),
        "atlas_metadata" => Some((FileRole::AtlasMetadata, "atlas_metadata")),
        "texture" => Some((FileRole::Texture, "texture")),
        "skeleton" => Some((FileRole::Skeleton, "skeleton")),
        "other" => Some((FileRole::Other, "other")),
        _ => None,
    }
}

fn prevalidate_uri(uri: &str) -> Result<(), ResourceReadError> {
    if uri.is_empty()
        || uri.contains('?')
        || uri.contains('#')
        || uri.contains("..")
        || uri.contains('\\')
        || uri.contains('%')
    {
        return Err(ResourceReadError::InvalidUri);
    }
    Ok(())
}

fn parse_unqualified_uri(uri: &str) -> Result<ParsedUri, ResourceReadError> {
    prevalidate_uri(uri)?;
    if let Some(rest) = uri.strip_prefix("shiori://content/") {
        let segments: Vec<&str> = rest.split('/').collect();
        if !(3..=4).contains(&segments.len()) || segments.iter().any(|segment| segment.is_empty()) {
            return Err(ResourceReadError::InvalidUri);
        }
        if !is_uuid(segments[0]) || !is_uuid(segments[1]) {
            return Err(ResourceReadError::InvalidUri);
        }
        let Some((file_role, role_text)) = parse_file_role(segments[2]) else {
            return Err(ResourceReadError::InvalidUri);
        };
        let ordinal = match segments.get(3) {
            None => 0,
            Some(text) => {
                if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(ResourceReadError::InvalidUri);
                }
                text.parse::<u32>()
                    .map_err(|_| ResourceReadError::InvalidUri)?
            }
        };
        return Ok(ParsedUri::Content {
            asset_id: segments[0].to_string(),
            version_id: segments[1].to_string(),
            file_role,
            ordinal,
            role_text,
        });
    }
    if let Some(rest) = uri.strip_prefix("shiori://preview/") {
        if rest.is_empty() || rest.contains('/') {
            return Err(ResourceReadError::InvalidUri);
        }
        if is_preview_id_with_prefix(rest, "pv_") {
            return Ok(ParsedUri::Preview {
                preview_id: rest.to_string(),
            });
        }
        if is_preview_id_with_prefix(rest, "dpv_") {
            return Err(ResourceReadError::Core(ApiError::new(
                ErrorCode::NotFound,
                "resource not found",
            )));
        }
        return Err(ResourceReadError::InvalidUri);
    }
    Err(ResourceReadError::InvalidUri)
}

/// Parses a workspace resource URI: either qualified
/// `shiori://library/<alias>/content/...` / `.../preview/<id>` or the legacy
/// unqualified form (which resolves to the workspace default library).
fn parse_workspace_uri(uri: &str) -> Result<(Option<String>, ParsedUri), ResourceReadError> {
    prevalidate_uri(uri)?;
    if let Some(rest) = uri.strip_prefix("shiori://library/") {
        let Some((alias, tail)) = rest.split_once('/') else {
            return Err(ResourceReadError::InvalidUri);
        };
        if alias.is_empty() || tail.is_empty() {
            return Err(ResourceReadError::InvalidUri);
        }
        let synthetic = format!("shiori://{tail}");
        let parsed = parse_unqualified_uri(&synthetic)?;
        return Ok((Some(alias.to_string()), parsed));
    }
    Ok((None, parse_unqualified_uri(uri)?))
}

pub fn list_resources() -> Value {
    json!({ "resources": [] })
}

fn read_parsed(
    ctx: &CallContext,
    uri: &str,
    parsed: ParsedUri,
    attribution: Option<(&str, &str)>,
) -> Result<Value, ResourceReadError> {
    match parsed {
        ParsedUri::Content {
            asset_id,
            version_id,
            file_role,
            ordinal,
            role_text,
        } => {
            let params = json!({
                "asset_id": asset_id,
                "version_id": version_id,
                "file_role": role_text,
                "ordinal": ordinal,
                "offset": 0,
                "max_bytes": MAX_CONTENT_READ_BYTES,
            });
            let raw = ctx
                .call_value("content.read", params)
                .map_err(|error| ResourceReadError::Core(error.into_api()))?;
            let result: ContentReadResult =
                parse_result(raw).map_err(|error| ResourceReadError::Core(error.into_api()))?;
            if result.truncated {
                let error = ApiError::new(
                    ErrorCode::InvalidRequest,
                    "content is too large for a resource read",
                )
                .with_detail("reason", "content_too_large")
                .with_detail("total_size", result.total_size)
                .with_detail("max_bytes", MAX_CONTENT_READ_BYTES);
                return Err(ResourceReadError::Core(error));
            }
            let _ = file_role;
            let mut shiori = json!({
                "asset_id": result.asset_id,
                "version_id": result.version_id,
                "file_role": role_text,
                "ordinal": result.ordinal,
                "sha256": result.sha256,
                "size_bytes": result.total_size,
            });
            if let Some((alias, library_id)) = attribution
                && let Some(object) = shiori.as_object_mut()
            {
                object.insert("library_alias".to_string(), json!(alias));
                object.insert("library_id".to_string(), json!(library_id));
            }
            Ok(json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": result.mime,
                    "blob": result.data_base64,
                    "_meta": { "shiori": shiori }
                }]
            }))
        }
        ParsedUri::Preview { preview_id } => {
            let raw = ctx
                .call_value("previews.read", json!({ "preview_id": preview_id }))
                .map_err(|error| ResourceReadError::Core(error.into_api()))?;
            let result: PreviewReadResult =
                parse_result(raw).map_err(|error| ResourceReadError::Core(error.into_api()))?;
            let mut shiori = json!({ "preview": result.preview });
            if let Some((alias, library_id)) = attribution
                && let Some(object) = shiori.as_object_mut()
            {
                object.insert("library_alias".to_string(), json!(alias));
                object.insert("library_id".to_string(), json!(library_id));
            }
            Ok(json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "image/png",
                    "blob": result.data_base64,
                    "_meta": { "shiori": shiori }
                }]
            }))
        }
    }
}

pub fn read_resource(config: &ServerConfig, uri: &str) -> Result<Value, ResourceReadError> {
    match config {
        ServerConfig::Single(core) => {
            let parsed = parse_unqualified_uri(uri)?;
            // Every resource read verifies the session (and configured
            // library) before touching Core content, matching tools/list and
            // tools/call.
            core.session_info()
                .map_err(|error| ResourceReadError::Core(error.into_api()))?;
            let ctx = CallContext::single(core.clone());
            read_parsed(&ctx, uri, parsed, None)
        }
        ServerConfig::Workspace(workspace) => {
            let (alias, parsed) = parse_workspace_uri(uri)?;
            let snapshot = workspace.load_snapshot().map_err(ResourceReadError::Core)?;
            let selected = match alias {
                Some(alias) => snapshot.select_by_resource_alias(&alias),
                None => snapshot.select(None, "library"),
            }
            .map_err(ResourceReadError::Core)?;
            workspace
                .ensure_session(&selected)
                .map_err(ResourceReadError::Core)?;
            let ctx = CallContext::workspace(workspace.clone(), selected.clone());
            read_parsed(
                &ctx,
                uri,
                parsed,
                Some((selected.alias.as_str(), selected.library_id.as_str())),
            )
        }
    }
}
