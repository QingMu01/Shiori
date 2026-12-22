//! `resources/list` and `resources/read` (docs/contracts/mcp.md §2.4, §5).

use serde_json::{Value, json};
use shiori_api::{
    ApiError, ContentReadResult, ErrorCode, FileRole, MAX_CONTENT_READ_BYTES, PreviewReadResult,
};

use crate::core_client::CoreConfig;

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

fn parse_uri(uri: &str) -> Result<ParsedUri, ResourceReadError> {
    if uri.is_empty()
        || uri.contains('?')
        || uri.contains('#')
        || uri.contains("..")
        || uri.contains('\\')
        || uri.contains('%')
    {
        return Err(ResourceReadError::InvalidUri);
    }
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

pub fn list_resources() -> Value {
    json!({ "resources": [] })
}

pub fn read_resource(config: &CoreConfig, uri: &str) -> Result<Value, ResourceReadError> {
    let parsed = parse_uri(uri)?;
    // Every resource read verifies the session (and configured library)
    // before touching Core content, matching tools/list and tools/call.
    config
        .session_info()
        .map_err(|error| ResourceReadError::Core(error.into_api()))?;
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
            let result: ContentReadResult = config
                .call_typed("content.read", params)
                .map_err(|error| ResourceReadError::Core(error.into_api()))?;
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
            Ok(json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": result.mime,
                    "blob": result.data_base64,
                    "_meta": {
                        "shiori": {
                            "asset_id": result.asset_id,
                            "version_id": result.version_id,
                            "file_role": role_text,
                            "ordinal": result.ordinal,
                            "sha256": result.sha256,
                            "size_bytes": result.total_size,
                        }
                    }
                }]
            }))
        }
        ParsedUri::Preview { preview_id } => {
            let result: PreviewReadResult = config
                .call_typed("previews.read", json!({ "preview_id": preview_id }))
                .map_err(|error| ResourceReadError::Core(error.into_api()))?;
            Ok(json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "image/png",
                    "blob": result.data_base64,
                    "_meta": {
                        "shiori": { "preview": result.preview }
                    }
                }]
            }))
        }
    }
}
