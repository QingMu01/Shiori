//! Public queries: `content.formats` / `content.inspect` / `content.units` / `content.read_unit`.

use std::collections::BTreeMap;

use base64::Engine as _;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentCapabilityView, ContentFormatsResult, ContentInspectParams,
    ContentInspectResult, ContentPreviewState, ContentReadUnitParams, ContentReadUnitResult,
    ContentUnitView, ContentUnitsPage, ContentUnitsParams, ContentUnitsSummary, ErrorCode,
};
use shiori_api::{
    DEFAULT_CONTENT_TEXT_CHARS, DEFAULT_CONTENT_UNITS_LIMIT, MAX_CONTENT_TEXT_CHARS,
    MAX_CONTENT_UNITS_LIMIT,
};

use super::model;
use super::profile::{
    ensure_profile, png_capability, profile_capability_from_stored, resolve_content_target,
};
use super::registry::{asset_class_registry, format_descriptor, format_registry};
use super::store::{ContentUnitRow, StoredContentProfile, load_unit_by_id, load_units_visible};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// Public query methods
// ---------------------------------------------------------------------------
pub(crate) fn formats(
    state: &CoreState,
    _auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &[], "content.formats params")?;
        let _: shiori_api::EmptyParams = crate::process::params::deserialize(values)?;
        let result = ContentFormatsResult {
            formats: format_registry(Some(state.library.root())),
            asset_classes: asset_class_registry(),
        };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn inspect(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (inspect_inner(state, auth, values), false)
}

pub(super) fn model_summary_for_stored(
    stored: &StoredContentProfile,
) -> Option<shiori_api::ContentModelSummary> {
    let descriptor = format_descriptor(&stored.profile.format_id)?;
    if descriptor.asset_class != AssetClass::Model {
        return None;
    }
    Some(model::render::model_summary_from_profile(
        &stored.profile.format_id,
        stored.profile.format_version.clone(),
        &stored.profile.statistics,
        stored.profile.dependencies.clone(),
        stored.profile.parse_state,
    ))
}

pub(crate) fn capability_for_stored(stored: &StoredContentProfile) -> ContentCapabilityView {
    let mut capability = profile_capability_from_stored(stored);
    if let Some(summary) = model_summary_for_stored(stored) {
        let mut profile = stored.profile.clone();
        apply_model_capability(&mut capability, &mut profile, &summary);
    }
    capability
}

fn derived_paused_conflict() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "derived processing is paused")
        .with_detail("reason", "derived_paused")
}

pub(super) fn ensure_derived_not_paused(state: &CoreState) -> Result<(), ApiError> {
    let conn = state.db.lock();
    if crate::jobs::derived::derived_paused_conn(&conn)? {
        return Err(derived_paused_conflict());
    }
    Ok(())
}

fn effective_model_preview_state(
    summary: &shiori_api::ContentModelSummary,
    original: ContentPreviewState,
) -> ContentPreviewState {
    if summary.render_state.reason.as_deref() == Some("unsupported_format") {
        if summary.render_state.fallback.is_some() && original != ContentPreviewState::Failed {
            return ContentPreviewState::Partial;
        }
        return ContentPreviewState::Unsupported;
    }
    if summary.render_state.state == "failed" {
        return ContentPreviewState::Failed;
    }
    match summary.render_state.state.as_str() {
        "ready" => original,
        "partial" => {
            if original == ContentPreviewState::Ready {
                ContentPreviewState::Partial
            } else {
                original
            }
        }
        "unsupported" | "failed" => {
            if summary.render_state.fallback.is_some() {
                ContentPreviewState::Partial
            } else {
                ContentPreviewState::Unsupported
            }
        }
        _ => original,
    }
}

pub(super) fn apply_model_capability(
    capability: &mut shiori_api::ContentCapabilityView,
    profile: &mut shiori_api::ContentProfileView,
    summary: &shiori_api::ContentModelSummary,
) {
    let effective = effective_model_preview_state(summary, capability.preview_state);
    capability.preview_state = effective;
    profile.preview_state = effective;
    if let Some(reason) = &summary.render_state.reason {
        let limitation = match reason.as_str() {
            "renderer_disabled" => Some("model_renderer_disabled"),
            "no_renderable_geometry" => Some("model_no_renderable_geometry"),
            "unsupported_format" => Some("binary_model_runtime_missing"),
            "partial_content" => Some("model_preview_partial"),
            _ => None,
        };
        if let Some(limitation) = limitation
            && !capability.limitations.iter().any(|item| item == limitation)
        {
            capability.limitations.push(limitation.to_string());
        }
    }
    if let Some(fallback) = &summary.render_state.fallback
        && !capability
            .limitations
            .iter()
            .any(|item| item == "texture_thumb_fallback_available")
    {
        let _ = fallback;
        capability
            .limitations
            .push("texture_thumb_fallback_available".to_string());
    }
}

fn inspect_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let parsed: ContentInspectParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    let include_units = parsed.include_units.unwrap_or(false);
    let limit = parsed.units_limit.unwrap_or(DEFAULT_CONTENT_UNITS_LIMIT);
    if !(1..=MAX_CONTENT_UNITS_LIMIT).contains(&limit) {
        return Err(
            crate::process::params::invalid_params("units_limit is out of range")
                .with_detail("field", "units_limit")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", MAX_CONTENT_UNITS_LIMIT),
        );
    }
    let (asset, version) =
        resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
    let (mut stored, synthesized_png) = ensure_profile(state, &asset, &version)?;
    let mut capability =
        if synthesized_png && crate::content::is_still_image_format_id(&stored.profile.format_id) {
            png_capability(&stored, asset.asset_class)
        } else {
            profile_capability_from_stored(&stored)
        };
    let model_summary = model_summary_for_stored(&stored);
    if let Some(summary) = &model_summary {
        apply_model_capability(&mut capability, &mut stored.profile, summary);
    }
    let units = if crate::content::is_still_image_format_id(&stored.profile.format_id) {
        Vec::new()
    } else {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
        load_units_visible(&conn, &version.version_id, None)?
            .into_iter()
            .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
            .collect()
    };
    let mut kinds: BTreeMap<String, u32> = BTreeMap::new();
    let mut text_units = 0u32;
    for unit in &units {
        *kinds.entry(unit.kind.clone()).or_insert(0) += 1;
        if unit.text.as_deref().is_some_and(|text| !text.is_empty()) {
            text_units += 1;
        }
    }
    let summary = ContentUnitsSummary {
        total: units.len() as u32,
        text_units,
        kinds,
    };
    let units_page = if include_units {
        let page = build_units_page(
            state.library_id(),
            &asset.asset_id,
            &version.version_id,
            &units,
            limit,
            parsed.units_cursor.as_deref(),
            None,
        )?;
        Some(page)
    } else {
        None
    };
    let (tracks, timed_index) = if crate::content::format_descriptor(&stored.profile.format_id)
        .is_some_and(|descriptor| descriptor.asset_class == AssetClass::TimedMedia)
    {
        let conn = state.db.lock();
        let tracks = crate::timed::load_timed_tracks(&conn, &version.version_id)?;
        let index = crate::timed::media_index::load_media_index_state(&conn, &version.version_id)?;
        (tracks, index)
    } else {
        (Vec::new(), None)
    };
    let result = ContentInspectResult {
        asset_id: asset.asset_id,
        version_id: version.version_id,
        capability,
        profile: stored.profile,
        units_summary: summary,
        units: units_page,
        tracks,
        timed_index,
        model: model_summary,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub(crate) fn units(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (units_inner(state, auth, values), false)
}

fn units_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let parsed: ContentUnitsParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    let limit = parsed.limit.unwrap_or(DEFAULT_CONTENT_UNITS_LIMIT);
    if !(1..=MAX_CONTENT_UNITS_LIMIT).contains(&limit) {
        return Err(
            crate::process::params::invalid_params("limit is out of range")
                .with_detail("field", "limit")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", MAX_CONTENT_UNITS_LIMIT),
        );
    }
    let (asset, version) =
        resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
    let (stored, _) = ensure_profile(state, &asset, &version)?;
    let units = if crate::content::is_still_image_format_id(&stored.profile.format_id) {
        Vec::new()
    } else {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
        load_units_visible(&conn, &version.version_id, parsed.kind.as_deref())?
            .into_iter()
            .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
            .collect()
    };
    let page = build_units_page(
        state.library_id(),
        &asset.asset_id,
        &version.version_id,
        &units,
        limit,
        parsed.cursor.as_deref(),
        parsed.kind.as_deref(),
    )?;
    serde_json::to_value(&page)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

fn unit_view(unit: &ContentUnitRow) -> ContentUnitView {
    let (text_length, text_preview) = match &unit.text {
        Some(text) => (
            text.chars().count() as u32,
            Some(text.chars().take(256).collect::<String>()),
        ),
        None => (0, None),
    };
    ContentUnitView {
        unit_id: unit.unit_id.clone(),
        kind: unit.kind.clone(),
        order_index: unit.order_index,
        file_role: unit.file_role,
        ordinal: unit.ordinal,
        relative_path: unit.relative_path.clone(),
        locator: unit.locator.clone(),
        text_preview,
        text_length,
        text_sha256: unit.text_sha256.clone(),
        track_id: unit.track_id.clone(),
        start_ms: unit.start_ms,
        end_ms: unit.end_ms,
    }
}

fn encode_units_cursor(
    library_id: &str,
    version_id: &str,
    kind: Option<&str>,
    limit: u32,
    last: &ContentUnitRow,
) -> String {
    let payload = json!({
        "v": 1,
        "lib": library_id,
        "ver": version_id,
        "kind": kind,
        "limit": limit,
        "order": last.order_index,
        "unit": last.unit_id,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_units_cursor(
    cursor: &str,
    library_id: &str,
    version_id: &str,
    kind: Option<&str>,
    limit: u32,
) -> Result<(u32, String), ApiError> {
    let invalid = || {
        crate::process::params::invalid_params("invalid content units cursor")
            .with_detail("field", "cursor")
            .with_detail("reason", "invalid_cursor")
    };
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| invalid())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if value.get("v").and_then(Value::as_u64) != Some(1)
        || value.get("lib").and_then(Value::as_str) != Some(library_id)
        || value.get("ver").and_then(Value::as_str) != Some(version_id)
        || value.get("kind").and_then(Value::as_str) != kind
        || value.get("limit").and_then(Value::as_u64) != Some(limit as u64)
    {
        return Err(invalid());
    }
    let order = value
        .get("order")
        .and_then(Value::as_u64)
        .ok_or_else(invalid)? as u32;
    let unit = value
        .get("unit")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?
        .to_string();
    Ok((order, unit))
}

fn build_units_page(
    library_id: &str,
    asset_id: &str,
    version_id: &str,
    units: &[ContentUnitRow],
    limit: u32,
    cursor: Option<&str>,
    kind: Option<&str>,
) -> Result<ContentUnitsPage, ApiError> {
    let total = units.len() as u32;
    let after = match cursor {
        Some(cursor) => Some(decode_units_cursor(
            cursor, library_id, version_id, kind, limit,
        )?),
        None => None,
    };
    let filtered: Vec<&ContentUnitRow> = units
        .iter()
        .filter(|unit| match &after {
            Some((order, unit_id)) => {
                (unit.order_index, unit.unit_id.as_str()) > (*order, unit_id.as_str())
            }
            None => true,
        })
        .collect();
    let take = limit as usize;
    let page_items: Vec<ContentUnitView> = filtered
        .iter()
        .take(take)
        .map(|unit| unit_view(unit))
        .collect();
    let has_more = filtered.len() > take;
    let next_cursor = if has_more {
        filtered
            .get(take - 1)
            .map(|unit| encode_units_cursor(library_id, version_id, kind, limit, unit))
    } else {
        None
    };
    Ok(ContentUnitsPage {
        asset_id: asset_id.to_string(),
        version_id: version_id.to_string(),
        items: page_items,
        total,
        has_more,
        next_cursor,
    })
}

pub(crate) fn read_unit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (read_unit_inner(state, auth, values), false)
}

fn read_unit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    let parsed: ContentReadUnitParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() || parsed.unit_id.is_empty() {
        return Err(crate::process::params::invalid_params(
            "asset_id and unit_id must not be empty",
        )
        .with_detail("field", "unit_id")
        .with_detail("reason", "invalid_value"));
    }
    let max_chars = parsed.max_chars.unwrap_or(DEFAULT_CONTENT_TEXT_CHARS);
    if !(1..=MAX_CONTENT_TEXT_CHARS).contains(&max_chars) {
        return Err(
            crate::process::params::invalid_params("max_chars is out of range")
                .with_detail("field", "max_chars")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", MAX_CONTENT_TEXT_CHARS),
        );
    }
    let offset = parsed.offset.unwrap_or(0);
    let (asset, version) =
        resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
    let (_stored, _) = ensure_profile(state, &asset, &version)?;
    let unit = {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
        load_unit_by_id(&conn, &version.version_id, &parsed.unit_id)?
            .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
    }
    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let text = unit.text.clone().unwrap_or_default();
    let total_chars = text.chars().count() as u32;
    if offset > total_chars {
        return Err(
            crate::process::params::invalid_params("offset exceeds unit text length")
                .with_detail("field", "offset")
                .with_detail("reason", "out_of_range")
                .with_detail("total_chars", total_chars),
        );
    }
    let slice: String = text
        .chars()
        .skip(offset as usize)
        .take(max_chars as usize)
        .collect();
    let chars_returned = slice.chars().count() as u32;
    let truncated = offset + chars_returned < total_chars;
    let result = ContentReadUnitResult {
        asset_id: asset.asset_id,
        version_id: version.version_id,
        unit_id: unit.unit_id,
        kind: unit.kind,
        locator: unit.locator,
        file_role: unit.file_role,
        ordinal: unit.ordinal,
        relative_path: unit.relative_path,
        offset,
        chars_returned,
        total_chars,
        truncated,
        text: slice,
        text_sha256: unit.text_sha256,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}
