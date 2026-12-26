//! Opaque keyset cursors binding the query, scope and index generation.

use base64::Engine as _;
use serde_json::{Value, json};
use shiori_api::{ApiError, SearchFilters, SearchResultLevel};

use super::{SEARCH_CURSOR_VERSION, invalid};
use crate::process::auth::sha256_hex;

// ---------------------------------------------------------------------------
// Cursor
// ---------------------------------------------------------------------------
#[derive(Default)]
pub(super) struct SearchCursor {
    pub(super) offset: u64,
    pub(super) prefix: Option<String>,
    pub(super) keyset: Option<KeysetCursor>,
}

/// Continuation point of a structured listing by `asset_id` (and frame key
/// for frame-level results).
pub(super) struct KeysetCursor {
    pub(super) asset_id: String,
    pub(super) frame_order: Option<u64>,
    pub(super) frame_key: Option<String>,
}

pub(super) fn keyset_mode_requested(query: &Option<String>, filters: &SearchFilters) -> bool {
    query.as_deref().is_none_or(|text| text.trim().is_empty())
        && filters
            .missing_fields
            .as_ref()
            .is_some_and(|fields| !fields.is_empty())
}

pub(super) fn cursor_payload(
    query: &Option<String>,
    filters: &SearchFilters,
    limit: u32,
    result_level: SearchResultLevel,
    offset: u64,
    access_generation: u64,
) -> Value {
    json!({
        "v": SEARCH_CURSOR_VERSION,
        "o": offset,
        "q": serde_json::to_value(query).unwrap_or(Value::Null),
        "f": serde_json::to_value(filters).unwrap_or(Value::Null),
        "l": limit,
        "r": serde_json::to_value(result_level).unwrap_or(Value::Null),
        "g": access_generation,
    })
}

pub(super) fn encode_cursor(library_id: &str, payload: &Value) -> String {
    let checksum = sha256_hex(format!(
        "shiori-search-cursor-v1\n{library_id}\n{}",
        crate::storage::store::canonical_json(payload)
    ));
    let envelope = json!({ "d": payload, "c": checksum });
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn keyset_cursor_payload(
    query: &Option<String>,
    filters: &SearchFilters,
    limit: u32,
    result_level: SearchResultLevel,
    last_asset_id: &str,
    last_frame: Option<(u64, &str)>,
    access_generation: u64,
) -> Value {
    let mut payload = serde_json::Map::new();
    payload.insert("v".to_string(), json!(SEARCH_CURSOR_VERSION));
    payload.insert("g".to_string(), json!(access_generation));
    payload.insert(
        "q".to_string(),
        serde_json::to_value(query).unwrap_or(Value::Null),
    );
    payload.insert(
        "f".to_string(),
        serde_json::to_value(filters).unwrap_or(Value::Null),
    );
    payload.insert("l".to_string(), json!(limit));
    payload.insert(
        "r".to_string(),
        serde_json::to_value(result_level).unwrap_or(Value::Null),
    );
    payload.insert("m".to_string(), json!("keyset"));
    payload.insert("a".to_string(), json!(last_asset_id));
    if let Some((order, key)) = last_frame {
        payload.insert("fo".to_string(), json!(order));
        payload.insert("fk".to_string(), json!(key));
    }
    Value::Object(payload)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn decode_cursor(
    library_id: &str,
    cursor: &str,
    query: &Option<String>,
    filters: &SearchFilters,
    limit: u32,
    result_level: SearchResultLevel,
    keyset_mode: bool,
    access_generation: u64,
) -> Result<SearchCursor, ApiError> {
    let invalid_cursor = || invalid("invalid cursor", "cursor", "invalid_cursor");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor.as_bytes())
        .map_err(|_| invalid_cursor())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
    let Some(object) = value.as_object() else {
        return Err(invalid_cursor());
    };
    if object.len() != 2 {
        return Err(invalid_cursor());
    }
    let Some(payload) = object.get("d") else {
        return Err(invalid_cursor());
    };
    let Some(checksum) = object.get("c").and_then(Value::as_str) else {
        return Err(invalid_cursor());
    };
    let expected = sha256_hex(format!(
        "shiori-search-cursor-v1\n{library_id}\n{}",
        crate::storage::store::canonical_json(payload)
    ));
    if checksum != expected {
        return Err(invalid_cursor());
    }
    let Some(fields) = payload.as_object() else {
        return Err(invalid_cursor());
    };
    if fields.get("v").and_then(Value::as_u64) != Some(SEARCH_CURSOR_VERSION as u64) {
        return Err(invalid_cursor());
    }
    let query_expected = serde_json::to_value(query).unwrap_or(Value::Null);
    let filters_expected = serde_json::to_value(filters).unwrap_or(Value::Null);
    let result_level_expected = serde_json::to_value(result_level).unwrap_or(Value::Null);
    let query_matches = fields
        .get("q")
        .map(|value| {
            crate::storage::store::canonical_json(value)
                == crate::storage::store::canonical_json(&query_expected)
        })
        .unwrap_or(false);
    let filters_match = fields
        .get("f")
        .map(|value| {
            crate::storage::store::canonical_json(value)
                == crate::storage::store::canonical_json(&filters_expected)
        })
        .unwrap_or(false);
    let limit_matches = fields.get("l").and_then(Value::as_u64) == Some(limit as u64);
    let result_level_matches = fields
        .get("r")
        .map(|value| {
            crate::storage::store::canonical_json(value)
                == crate::storage::store::canonical_json(&result_level_expected)
        })
        .unwrap_or(false);
    let access_generation_matches =
        fields.get("g").and_then(Value::as_u64) == Some(access_generation);
    if !query_matches
        || !filters_match
        || !limit_matches
        || !result_level_matches
        || !access_generation_matches
    {
        return Err(invalid_cursor());
    }
    match fields.get("m").and_then(Value::as_str) {
        Some("keyset") => {
            if !keyset_mode || fields.contains_key("o") || fields.contains_key("p") {
                return Err(invalid_cursor());
            }
            let Some(asset_id) = fields
                .get("a")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            else {
                return Err(invalid_cursor());
            };
            let frame_order = match fields.get("fo") {
                None => None,
                Some(value) => Some(value.as_u64().ok_or_else(invalid_cursor)?),
            };
            let frame_key = match fields.get("fk") {
                None => None,
                Some(value) => Some(
                    value
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .ok_or_else(invalid_cursor)?
                        .to_string(),
                ),
            };
            if result_level == SearchResultLevel::Frame
                && (frame_order.is_none() || frame_key.is_none())
            {
                return Err(invalid_cursor());
            }
            if result_level == SearchResultLevel::Asset
                && (frame_order.is_some() || frame_key.is_some())
            {
                return Err(invalid_cursor());
            }
            Ok(SearchCursor {
                offset: 0,
                prefix: None,
                keyset: Some(KeysetCursor {
                    asset_id: asset_id.to_string(),
                    frame_order,
                    frame_key,
                }),
            })
        }
        None => {
            if keyset_mode {
                return Err(invalid_cursor());
            }
            let offset = fields
                .get("o")
                .and_then(Value::as_u64)
                .ok_or_else(invalid_cursor)?;
            let prefix = match fields.get("p") {
                None => None,
                Some(Value::String(value))
                    if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) =>
                {
                    Some(value.clone())
                }
                _ => return Err(invalid_cursor()),
            };
            Ok(SearchCursor {
                offset,
                prefix,
                keyset: None,
            })
        }
        Some(_) => Err(invalid_cursor()),
    }
}
