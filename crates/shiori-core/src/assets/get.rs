//! `assets.get` (with machine suggestions) and `content.read`.

use std::fs::File;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::Value;
use shiori_api::{
    ApiError, AssetGetItemResult, AssetGetRequest, AssetView, AssetsGetResult, ContentReadParams,
    ContentReadResult, DEFAULT_CONTENT_READ_BYTES, ErrorCode, FileRole, LifecycleState,
    MAX_CONTENT_READ_BYTES, MachineSuggestions, SemanticSuggestion, SuggestionCoverageState,
    SuggestionSource,
};

use super::names::parse_role;
use super::rows::{load_asset, load_asset_view, load_version};
use super::{batch_status, not_found_error, validate_batch_items};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// assets.get
// ---------------------------------------------------------------------------
pub(crate) fn get(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match get_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

#[allow(clippy::type_complexity)]
fn get_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let items_raw = validate_batch_items(
        values,
        &["items", "include_suggestions"],
        "assets.get params",
    )?;
    let include_suggestions = {
        let object = values
            .as_object()
            .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
        crate::process::params::optional_bool(object, "include_suggestions")?.unwrap_or(false)
    };
    let mut requests: Vec<(String, Result<(String, Option<String>), ApiError>)> =
        Vec::with_capacity(items_raw.len());
    for raw in &items_raw {
        let Some(object) = raw.as_object() else {
            let error = crate::process::params::invalid_params("item must be an object")
                .with_detail("field", "items")
                .with_detail("reason", "invalid_type");
            requests.push((String::new(), Err(error)));
            continue;
        };
        for key in object.keys() {
            if !matches!(key.as_str(), "asset_id" | "version_id") {
                return Err(crate::process::params::unknown_field(
                    key,
                    "assets.get item",
                ));
            }
        }
        let display_id = object
            .get("asset_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let parsed_item = (|| -> Result<(String, Option<String>), ApiError> {
            let asset_id_value = object.get("asset_id").ok_or_else(|| {
                crate::process::params::invalid_params("missing field `asset_id`")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "missing_field")
            })?;
            let asset_id =
                crate::process::params::require_string(asset_id_value, "asset_id", false)?
                    .to_string();
            let version_id = match object.get("version_id") {
                None => None,
                Some(value) => Some(
                    crate::process::params::require_string(value, "version_id", false)?.to_string(),
                ),
            };
            let _: AssetGetRequest = crate::process::params::deserialize(raw)?;
            Ok((asset_id, version_id))
        })();
        requests.push((display_id, parsed_item));
    }

    let mut results = Vec::with_capacity(requests.len());
    let mut success_count = 0u32;
    let mut failure_count = 0u32;
    {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        for (display_id, parsed_item) in requests {
            let outcome = match parsed_item {
                Err(error) => Err(error),
                Ok((asset_id, version_id)) => (|| -> Result<AssetView, ApiError> {
                    let asset = load_asset(&conn, &asset_id)?.ok_or_else(not_found_error)?;
                    if asset.lifecycle == LifecycleState::Purged {
                        return Err(not_found_error());
                    }
                    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                        return Err(not_found_error());
                    }
                    let selected = match version_id {
                        Some(id) => id,
                        None => asset
                            .current_version_id
                            .clone()
                            .ok_or_else(not_found_error)?,
                    };
                    let mut view = load_asset_view(&conn, &asset, &selected)?;
                    scope.filter_metadata_view(
                        &conn,
                        &asset.asset_id,
                        &asset.placement_path,
                        &mut view.metadata,
                    )?;
                    if let Some(derivation) = &view.derivation
                        && !scope.can_read_asset_by_id(&conn, &derivation.source_asset_id)?
                    {
                        view.derivation = None;
                    } else if let Some(derivation) = &mut view.derivation
                        && let Some(delivery_id) = &derivation.source_delivery_id
                        && !crate::export::event_delivery_visible(&conn, auth, &scope, delivery_id)?
                    {
                        derivation.source_delivery_id = None;
                        derivation.source_delivery_item_index = None;
                    }
                    Ok(view)
                })(),
            };
            match outcome {
                Ok(asset) => {
                    let suggestions = if include_suggestions {
                        machine_suggestions(&conn, &asset)?.and_then(|suggestions| {
                            scope.filter_suggestions(
                                &asset.asset_id,
                                &asset.placement.path,
                                Some(suggestions),
                            )
                        })
                    } else {
                        None
                    };
                    success_count += 1;
                    results.push(AssetGetItemResult {
                        asset_id: display_id,
                        ok: true,
                        error: None,
                        asset: Some(asset),
                        suggestions,
                    });
                }
                Err(error) => {
                    failure_count += 1;
                    results.push(AssetGetItemResult {
                        asset_id: display_id,
                        ok: false,
                        error: Some(error),
                        asset: None,
                        suggestions: None,
                    });
                }
            }
        }
    }
    let result = AssetsGetResult {
        items: results,
        success_count,
        failure_count,
        status: batch_status(success_count, failure_count),
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// Machine suggestions (assets.get?include_suggestions=true)
// ---------------------------------------------------------------------------
fn suggestion_text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.is_empty())
}

fn suggestion_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn stage_hints(value: Option<&Value>) -> Option<shiori_api::StageHints> {
    let hints = value?.as_object()?;
    let hint = |key: &str| -> Option<shiori_api::StageHint> {
        match hints.get(key)? {
            Value::String(text) => Some(shiori_api::StageHint::FrameKey(text.clone())),
            Value::Number(number) => number
                .as_u64()
                .and_then(|label| u32::try_from(label).ok())
                .map(shiori_api::StageHint::Label),
            _ => None,
        }
    };
    let start_frame = hint("start_frame");
    let peak_frame = hint("peak_frame");
    let fade_frame = hint("fade_frame");
    (start_frame.is_some() || peak_frame.is_some() || fade_frame.is_some()).then_some(
        shiori_api::StageHints {
            start_frame,
            peak_frame,
            fade_frame,
        },
    )
}

/// Derived suggestions of the current version: the effective semantic
/// suggestion (including partial aggregations) and the number of frames with
/// a valid OCR result. `None` when there is nothing to show.
fn machine_suggestions(
    conn: &Connection,
    view: &AssetView,
) -> Result<Option<MachineSuggestions>, ApiError> {
    let Some(version) = load_version(conn, &view.current_version_id)? else {
        return Ok(None);
    };
    let semantic = crate::analysis::current_semantic_evidence(conn, &view.asset_id, &version)?;
    let ocr_frame_count = crate::analysis::current_ocr_frame_count(conn, &view.asset_id, &version)?;
    if semantic.is_none() && ocr_frame_count == 0 {
        return Ok(None);
    }
    Ok(Some(MachineSuggestions {
        semantic: semantic.as_ref().map(|evidence| SemanticSuggestion {
            summary: suggestion_text(&evidence.suggestion, "summary"),
            description: suggestion_text(&evidence.suggestion, "description"),
            tags: suggestion_list(&evidence.suggestion, "tags"),
            applicable_scenes: suggestion_list(&evidence.suggestion, "applicable_scenes"),
            avoid_scenes: suggestion_list(&evidence.suggestion, "avoid_scenes"),
            stage_hints: stage_hints(evidence.suggestion.get("stage_hints")),
            confidence: evidence
                .suggestion
                .get("confidence")
                .and_then(Value::as_f64),
            coverage: if evidence.coverage_complete {
                SuggestionCoverageState::Full
            } else {
                SuggestionCoverageState::Partial
            },
            frames_seen: suggestion_list(&evidence.suggestion, "frames_seen"),
        }),
        source: semantic.as_ref().map(|evidence| SuggestionSource {
            provider_id: evidence.provider_id.clone(),
            model: evidence.model.clone(),
            model_version: evidence.model_version.clone(),
            input_digest: evidence.input_digest.clone(),
        }),
        ocr_frame_count: (ocr_frame_count > 0).then_some(ocr_frame_count),
    }))
}

// ---------------------------------------------------------------------------
// content.read
// ---------------------------------------------------------------------------
pub(crate) fn content_read(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match content_read_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn content_read_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_id" | "version_id" | "file_role" | "ordinal" | "offset" | "max_bytes"
        ) {
            return Err(crate::process::params::unknown_field(
                key,
                "content.read params",
            ));
        }
    }
    let asset_id_value = object.get("asset_id").ok_or_else(|| {
        crate::process::params::invalid_params("missing field `asset_id`")
            .with_detail("field", "asset_id")
            .with_detail("reason", "missing_field")
    })?;
    let asset_id =
        crate::process::params::require_string(asset_id_value, "asset_id", false)?.to_string();
    let version_id = match object.get("version_id") {
        None => None,
        Some(value) => {
            Some(crate::process::params::require_string(value, "version_id", false)?.to_string())
        }
    };
    let file_role = match object.get("file_role") {
        None => FileRole::Primary,
        Some(Value::String(text)) => parse_role(text).ok_or_else(|| {
            crate::process::params::invalid_params("file_role is not a valid role")
                .with_detail("field", "file_role")
                .with_detail("reason", "invalid_value")
        })?,
        Some(_) => {
            return Err(
                crate::process::params::invalid_params("file_role must be a string")
                    .with_detail("field", "file_role")
                    .with_detail("reason", "invalid_type"),
            );
        }
    };
    let ordinal = match object.get("ordinal") {
        None => 0u32,
        Some(value) => match value.as_u64() {
            Some(raw) if raw <= u32::MAX as u64 => raw as u32,
            _ => {
                return Err(crate::process::params::invalid_params(
                    "ordinal must be a non-negative integer",
                )
                .with_detail("field", "ordinal")
                .with_detail("reason", "invalid_type"));
            }
        },
    };
    let offset = match object.get("offset") {
        None => 0u64,
        Some(value) => value.as_u64().ok_or_else(|| {
            crate::process::params::invalid_params("offset must be a non-negative integer")
                .with_detail("field", "offset")
                .with_detail("reason", "invalid_type")
        })?,
    };
    let max_bytes = match object.get("max_bytes") {
        None => DEFAULT_CONTENT_READ_BYTES,
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(crate::process::params::invalid_params(
                    "max_bytes must be a non-negative integer",
                )
                .with_detail("field", "max_bytes")
                .with_detail("reason", "invalid_type"));
            };
            if !(1..=MAX_CONTENT_READ_BYTES).contains(&raw) {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    format!("max_bytes must be between 1 and {MAX_CONTENT_READ_BYTES}"),
                )
                .with_detail("field", "max_bytes")
                .with_detail("reason", "out_of_range")
                .with_detail("max", MAX_CONTENT_READ_BYTES));
            }
            raw
        }
    };
    let _: ContentReadParams = crate::process::params::deserialize(values)?;

    let (version_id, file_ref) = {
        let conn = state.db.lock();
        let Some(asset) = load_asset(&conn, &asset_id)? else {
            return Err(not_found_error());
        };
        if asset.lifecycle == LifecycleState::Purged {
            return Err(not_found_error());
        }
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(not_found_error());
        }
        let selected_version = match version_id {
            Some(id) => id,
            None => asset
                .current_version_id
                .clone()
                .ok_or_else(not_found_error)?,
        };
        let Some(version) = load_version(&conn, &selected_version)? else {
            return Err(not_found_error());
        };
        if version.asset_id != asset.asset_id {
            return Err(not_found_error());
        }
        let Some(file_ref) = version
            .file_refs
            .iter()
            .find(|file_ref| file_ref.role == file_role && file_ref.ordinal == ordinal)
            .cloned()
        else {
            return Err(not_found_error());
        };
        (version.version_id, file_ref)
    };

    let total_size = file_ref.size_bytes;
    if offset > total_size {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "offset exceeds file size")
                .with_detail("field", "offset")
                .with_detail("reason", "out_of_range")
                .with_detail("max", total_size),
        );
    }
    let mut bytes = Vec::new();
    if offset < total_size {
        let path = crate::storage::blob::blob_path(state.library.root(), &file_ref.blob_sha256);
        let mut file = File::open(&path).map_err(|error| {
            crate::process::log::error(
                "content_blob_open_failed",
                &[("detail", Value::String(error.to_string()))],
            );
            ApiError::new(ErrorCode::Internal, "failed to read content")
        })?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| crate::storage::db::internal_error("content seek", error))?;
        let remaining = total_size - offset;
        let to_read = remaining.min(max_bytes);
        bytes.resize(to_read as usize, 0);
        file.read_exact(&mut bytes)
            .map_err(|error| crate::storage::db::internal_error("content read", error))?;
    }
    let bytes_returned = bytes.len() as u64;
    let truncated = offset + bytes_returned < total_size;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let result = ContentReadResult {
        asset_id,
        version_id,
        file_role,
        ordinal,
        name: file_ref.name,
        mime: file_ref.mime,
        sha256: file_ref.blob_sha256,
        total_size,
        offset,
        bytes_returned,
        truncated,
        encoding: "base64".to_string(),
        data_base64: encoded,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}
