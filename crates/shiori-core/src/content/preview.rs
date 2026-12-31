//! `content.preview`: controlled rendering of text, tables, sheets and timelines.

use std::collections::BTreeMap;

use base64::Engine as _;
use serde_json::Value;
use shiori_api::{
    ApiError, AssetClass, ContentCapabilityView, ContentParseState, ContentPreviewKind,
    ContentPreviewParams, ContentPreviewResult, ErrorCode, FileRole,
};
use shiori_api::{DEFAULT_CONTENT_TEXT_CHARS, MAX_CONTENT_TEXT_CHARS, MAX_CONTENT_UNITS_LIMIT};

use super::detect::detect_format;
use super::profile::{
    ensure_profile, package_files_for_version, png_capability, profile_capability_from_stored,
    resolve_content_target,
};
use super::query::{apply_model_capability, ensure_derived_not_paused, model_summary_for_stored};
use super::registry::format_descriptor;
use super::store::{ContentUnitRow, load_profile_view, load_units_visible};
use super::{FormatDescriptor, MAX_PREVIEW_CHARS, MAX_TABLE_COLUMNS, model};
use crate::assets::VersionRow;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;

pub(crate) fn preview(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (preview_inner(state, auth, values), false)
}

fn preview_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let parsed: ContentPreviewParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"),
        );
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
    let limit = parsed.limit.unwrap_or(50);
    if limit == 0 || limit > MAX_CONTENT_UNITS_LIMIT {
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
    let (stored, synthesized_png) = ensure_profile(state, &asset, &version)?;
    let capability =
        if synthesized_png && crate::content::is_still_image_format_id(&stored.profile.format_id) {
            png_capability(&stored, asset.asset_class)
        } else {
            profile_capability_from_stored(&stored)
        };
    let profile = &stored.profile;
    let format_id = profile.format_id.clone();
    let subtype = profile.subtype.clone();
    let parse_state = profile.parse_state;
    let preview_state = profile.preview_state;
    let warnings = profile.warnings.clone();
    let title = {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        if scope.can_read_field(&asset.asset_id, &asset.placement_path, "title") {
            asset.metadata.title.clone()
        } else {
            None
        }
    };
    if format_descriptor(&format_id)
        .is_some_and(|descriptor| descriptor.asset_class == AssetClass::Model)
    {
        if let Some(kind) = parsed.kind
            && kind != ContentPreviewKind::Model
        {
            return Err(crate::process::params::invalid_params(
                "model assets only support kind=model",
            )
            .with_detail("field", "kind")
            .with_detail("reason", "unsupported_preview_kind"));
        }
        ensure_derived_not_paused(state)?;
        let selector = parsed.selector.clone().unwrap_or_default();
        let mut stored_for_model = stored.clone();
        let summary_base = model_summary_for_stored(&stored_for_model).ok_or_else(|| {
            crate::storage::db::internal_error("model preview", "model summary missing")
        })?;
        let mut capability = capability.clone();
        apply_model_capability(
            &mut capability,
            &mut stored_for_model.profile,
            &summary_base,
        );
        let (mut summary, mut previews) = (summary_base.clone(), Vec::new());
        let mut result_warnings = warnings.clone();
        match model::render::build_model_preview(
            state,
            &asset.asset_id,
            &version,
            &selector,
            None,
            Some(&format_id),
        ) {
            Ok((manifest, bytes)) => {
                model::render::write_model_preview_cache(state, &manifest, &bytes)?;
                let normalized_selector = manifest
                    .model
                    .as_ref()
                    .map(|meta| serde_json::to_value(&meta.selector).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null);
                let fallback = manifest
                    .model
                    .as_ref()
                    .and_then(|meta| meta.fallback.clone());
                if let Some(meta) = &manifest.model
                    && !meta.warnings.is_empty()
                {
                    result_warnings = meta.warnings.clone();
                }
                previews_out_push(
                    &mut previews,
                    manifest.preview_id.clone(),
                    manifest.kind,
                    normalized_selector,
                    manifest.processor.clone(),
                    fallback,
                );
            }
            Err(error) => {
                let explicit_reason = error
                    .details
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let degraded = match error.code {
                    ErrorCode::InvalidRequest => {
                        explicit_reason.as_deref() == Some("render_failed")
                    }
                    ErrorCode::UnsupportedType => true,
                    _ => false,
                };
                if !degraded {
                    return Err(error);
                }
                let reason = explicit_reason.unwrap_or_else(|| "renderer_unavailable".to_string());
                let state_name = if error.code == ErrorCode::InvalidRequest {
                    "failed"
                } else {
                    "unsupported"
                };
                summary.renderable = false;
                let fallback = summary.render_state.fallback.clone();
                summary.render_state = shiori_api::ModelRenderState {
                    available: false,
                    state: state_name.to_string(),
                    renderer: summary.render_state.renderer.clone(),
                    reason: Some(reason),
                    fallback,
                };
            }
        }
        apply_model_capability(&mut capability, &mut stored_for_model.profile, &summary);
        let result = ContentPreviewResult {
            asset_id: asset.asset_id.clone(),
            version_id: version.version_id.clone(),
            format_id: format_id.clone(),
            subtype: subtype.clone(),
            parse_state,
            preview_state: capability.preview_state,
            kind: ContentPreviewKind::Model,
            title: title.clone(),
            text: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            cues: Vec::new(),
            entries: Vec::new(),
            timed: None,
            model: Some(shiori_api::ContentModelPreview { summary, previews }),
            truncated: false,
            warnings: result_warnings,
            capability,
        };
        return serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error));
    }
    if parsed.selector.is_some() {
        return Err(crate::process::params::invalid_params(
            "selector is only applicable to model assets",
        )
        .with_detail("field", "selector")
        .with_detail("reason", "selector_not_supported"));
    }
    let frame_format = matches!(format_id.as_str(), "png" | "jpeg" | "psd")
        || matches!(
            format_id.as_str(),
            "aseprite_json"
                | "texture_packer_json"
                | "tpsheet"
                | "libgdx_atlas"
                | "spine_atlas"
                | "godot_tres"
                | "unity_meta"
        );
    let unsupported_result = |capability: ContentCapabilityView| ContentPreviewResult {
        asset_id: asset.asset_id.clone(),
        version_id: version.version_id.clone(),
        format_id: format_id.clone(),
        subtype: subtype.clone(),
        parse_state,
        preview_state,
        kind: ContentPreviewKind::Unsupported,
        title: title.clone(),
        text: None,
        blocks: Vec::new(),
        sheets: Vec::new(),
        cues: Vec::new(),
        entries: Vec::new(),
        timed: None,
        model: None,
        truncated: false,
        warnings: warnings.clone(),
        capability,
    };
    if crate::content::format_descriptor(&format_id)
        .is_some_and(|descriptor| descriptor.asset_class == AssetClass::TimedMedia)
    {
        let (timeline, units) = {
            let conn = state.db.lock();
            let scope = crate::access::AccessScope::load(&conn, auth)?;
            let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
            let timeline = crate::timed::content_timeline(&conn, &version, ocr_readable)?;
            let units: Vec<ContentUnitRow> = if parsed.unit_id.is_some() || parsed.time_ms.is_some()
            {
                load_units_visible(&conn, &version.version_id, None)?
                    .into_iter()
                    .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
                    .collect()
            } else {
                Vec::new()
            };
            (timeline, units)
        };
        if let Some(unit_id) = &parsed.unit_id
            && !units.iter().any(|unit| &unit.unit_id == unit_id)
        {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        let mut truncated = false;
        let mut blocks = Vec::new();
        if parsed.unit_id.is_some() || parsed.time_ms.is_some() {
            let mut remaining_chars = max_chars as usize;
            let mut selected: Vec<&ContentUnitRow> = units
                .iter()
                .filter(|unit| {
                    if let Some(unit_id) = &parsed.unit_id
                        && &unit.unit_id != unit_id
                    {
                        return false;
                    }
                    if let Some(time_ms) = parsed.time_ms {
                        let start = unit
                            .start_ms
                            .or_else(|| unit.locator.get("start_ms").and_then(Value::as_u64));
                        let end = unit
                            .end_ms
                            .or_else(|| unit.locator.get("end_ms").and_then(Value::as_u64));
                        let Some(start) = start else {
                            return false;
                        };
                        let end = end.unwrap_or(start);
                        let matches = if end > start {
                            (time_ms as u64) >= start && (time_ms as u64) < end
                        } else {
                            (time_ms as u64) == start
                        };
                        if !matches {
                            return false;
                        }
                    }
                    true
                })
                .collect();
            selected.sort_by(|left, right| {
                left.order_index
                    .cmp(&right.order_index)
                    .then_with(|| left.unit_id.cmp(&right.unit_id))
            });
            for unit in selected {
                let Some(text) = &unit.text else {
                    continue;
                };
                if blocks.len() >= limit as usize {
                    truncated = true;
                    break;
                }
                if remaining_chars == 0 {
                    truncated = true;
                    break;
                }
                let (snippet, cut) = truncate_chars(text, remaining_chars.min(MAX_PREVIEW_CHARS));
                if cut {
                    truncated = true;
                }
                remaining_chars = remaining_chars.saturating_sub(snippet.chars().count());
                blocks.push(shiori_api::ContentPreviewBlock {
                    unit_id: Some(unit.unit_id.clone()),
                    kind: unit.kind.clone(),
                    locator: unit.locator.clone(),
                    page: unit
                        .locator
                        .get("page")
                        .and_then(Value::as_u64)
                        .map(|page| page as u32),
                    text: snippet,
                });
            }
        }
        let result = ContentPreviewResult {
            asset_id: asset.asset_id.clone(),
            version_id: version.version_id.clone(),
            format_id: format_id.clone(),
            subtype: subtype.clone(),
            parse_state,
            preview_state,
            kind: ContentPreviewKind::TimedTimeline,
            title,
            text: None,
            blocks,
            sheets: Vec::new(),
            cues: Vec::new(),
            entries: Vec::new(),
            timed: Some(timeline),
            model: None,
            truncated,
            warnings,
            capability,
        };
        return serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error));
    }
    if frame_format || parse_state == ContentParseState::Unsupported {
        let result = unsupported_result(capability);
        return serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error));
    }
    let units: Vec<ContentUnitRow> = {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
        load_units_visible(&conn, &version.version_id, None)?
            .into_iter()
            .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
            .collect()
    };
    if let Some(unit_id) = &parsed.unit_id
        && !units.iter().any(|unit| &unit.unit_id == unit_id)
    {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let selected: Vec<&ContentUnitRow> = units
        .iter()
        .filter(|unit| {
            if let Some(unit_id) = &parsed.unit_id
                && &unit.unit_id != unit_id
            {
                return false;
            }
            if let Some(page) = parsed.page
                && unit.locator.get("page").and_then(Value::as_u64) != Some(page as u64)
            {
                return false;
            }
            true
        })
        .collect();
    let mut truncated = false;
    let mut remaining_chars = max_chars as usize;
    let result = match format_id.as_str() {
        "csv" | "tsv" => {
            let row_count = profile
                .statistics
                .get("row_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let column_count = (profile
                .statistics
                .get("column_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize)
                .min(MAX_TABLE_COLUMNS);
            let max_rows = limit as usize;
            let rows_truncated = row_count > max_rows;
            // Only materialize the visible slice; ragged inputs can declare many
            // empty rows without spending the cell budget, so a full grid is
            // attacker-controlled memory.
            let visible_rows = row_count.min(max_rows);
            let mut cells: BTreeMap<(usize, usize), String> = BTreeMap::new();
            for unit in &selected {
                let row = unit.locator.get("row").and_then(Value::as_u64).unwrap_or(0) as usize;
                let column = unit
                    .locator
                    .get("column")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if row < visible_rows && column < column_count {
                    cells.insert((row, column), unit.text.clone().unwrap_or_default());
                }
            }
            let mut rows = Vec::with_capacity(visible_rows);
            let mut chars_used = 0usize;
            let mut char_truncated = false;
            for row in 0..visible_rows {
                let mut out_row = vec![String::new(); column_count];
                for (column, cell) in out_row.iter_mut().enumerate() {
                    let Some(cell_text) = cells.remove(&(row, column)) else {
                        continue;
                    };
                    if cell_text.is_empty() {
                        continue;
                    }
                    let cell_chars = cell_text.chars().count();
                    let remaining = (max_chars as usize).saturating_sub(chars_used);
                    if cell_chars <= remaining {
                        chars_used += cell_chars;
                        *cell = cell_text;
                    } else if remaining > 0 {
                        let (snippet, _) = truncate_chars(&cell_text, remaining);
                        chars_used += snippet.chars().count();
                        *cell = snippet;
                        char_truncated = true;
                    } else {
                        char_truncated = true;
                    }
                }
                rows.push(out_row);
            }
            let table_truncated = rows_truncated || char_truncated;
            ContentPreviewResult {
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                format_id: format_id.clone(),
                subtype: subtype.clone(),
                parse_state,
                preview_state,
                kind: ContentPreviewKind::Table,
                title: title.clone(),
                text: None,
                blocks: Vec::new(),
                sheets: vec![shiori_api::ContentPreviewSheet {
                    name: "default".to_string(),
                    columns: column_count as u32,
                    rows,
                    truncated: table_truncated,
                }],
                cues: Vec::new(),
                entries: Vec::new(),
                timed: None,
                model: None,
                truncated: table_truncated,
                warnings: warnings.clone(),
                capability,
            }
        }
        "srt" | "webvtt" | "ass" => {
            let mut cues = Vec::new();
            let mut cue_truncated = false;
            for unit in &selected {
                let start_ms = unit
                    .locator
                    .get("start_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                let end_ms = unit
                    .locator
                    .get("end_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                if let Some(time_ms) = parsed.time_ms {
                    let matches = if end_ms > start_ms {
                        time_ms >= start_ms && time_ms < end_ms
                    } else {
                        time_ms == start_ms
                    };
                    if !matches {
                        continue;
                    }
                }
                if cues.len() >= limit as usize {
                    cue_truncated = true;
                    break;
                }
                let text = unit.text.clone().unwrap_or_default();
                let (snippet, cut) = truncate_chars(&text, remaining_chars.min(512));
                if cut {
                    truncated = true;
                }
                remaining_chars = remaining_chars.saturating_sub(snippet.chars().count());
                cues.push(shiori_api::ContentPreviewCue {
                    unit_id: Some(unit.unit_id.clone()),
                    locator: unit.locator.clone(),
                    start_ms,
                    end_ms,
                    text: snippet,
                });
            }
            if cue_truncated {
                truncated = true;
            }
            ContentPreviewResult {
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                format_id: format_id.clone(),
                subtype: subtype.clone(),
                parse_state,
                preview_state,
                kind: ContentPreviewKind::Subtitles,
                title: title.clone(),
                text: None,
                blocks: Vec::new(),
                sheets: Vec::new(),
                cues,
                entries: Vec::new(),
                timed: None,
                model: None,
                truncated,
                warnings: warnings.clone(),
                capability,
            }
        }
        "zip" => {
            let mut entries = Vec::new();
            let mut entry_truncated = false;
            for unit in &selected {
                if entries.len() >= limit as usize {
                    entry_truncated = true;
                    break;
                }
                let path = unit
                    .locator
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let directory = unit
                    .locator
                    .get("directory")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let stats_entry = profile
                    .statistics
                    .get("entries")
                    .and_then(Value::as_array)
                    .and_then(|entries| {
                        entries.iter().find(|entry| {
                            entry.get("path").and_then(Value::as_str) == Some(path.as_str())
                        })
                    });
                let size_bytes = stats_entry
                    .and_then(|entry| entry.get("size_bytes"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let compressed_size = stats_entry
                    .and_then(|entry| entry.get("compressed_size"))
                    .and_then(Value::as_u64);
                let compression = stats_entry
                    .and_then(|entry| entry.get("compression"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let text = match &unit.text {
                    Some(text) => {
                        let (snippet, cut) = truncate_chars(text, remaining_chars.min(1024));
                        if cut {
                            truncated = true;
                        }
                        remaining_chars = remaining_chars.saturating_sub(snippet.chars().count());
                        Some(snippet)
                    }
                    None => None,
                };
                entries.push(shiori_api::ContentPreviewEntry {
                    path,
                    directory,
                    size_bytes,
                    compressed_size,
                    compression,
                    text,
                });
            }
            if entry_truncated || selected.len() > entries.len() {
                truncated = true;
            }
            ContentPreviewResult {
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                format_id: format_id.clone(),
                subtype: subtype.clone(),
                parse_state,
                preview_state,
                kind: ContentPreviewKind::ArchiveEntries,
                title: title.clone(),
                text: None,
                blocks: Vec::new(),
                sheets: Vec::new(),
                cues: Vec::new(),
                entries,
                timed: None,
                model: None,
                truncated,
                warnings: warnings.clone(),
                capability,
            }
        }
        _ => {
            let mut blocks = Vec::new();
            let mut block_truncated = false;
            let text_unit_count = selected.iter().filter(|unit| unit.text.is_some()).count();
            for unit in &selected {
                let Some(text) = &unit.text else {
                    continue;
                };
                if blocks.len() >= limit as usize {
                    block_truncated = true;
                    break;
                }
                let (snippet, cut) = truncate_chars(text, remaining_chars.min(MAX_PREVIEW_CHARS));
                if cut {
                    truncated = true;
                }
                if snippet.is_empty() {
                    truncated = true;
                    break;
                }
                remaining_chars = remaining_chars.saturating_sub(snippet.chars().count());
                let page = unit
                    .locator
                    .get("page")
                    .and_then(Value::as_u64)
                    .map(|page| page as u32);
                blocks.push(shiori_api::ContentPreviewBlock {
                    unit_id: Some(unit.unit_id.clone()),
                    kind: unit.kind.clone(),
                    locator: unit.locator.clone(),
                    page,
                    text: snippet,
                });
            }
            if block_truncated || text_unit_count > blocks.len() {
                truncated = true;
            }
            ContentPreviewResult {
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                format_id: format_id.clone(),
                subtype: subtype.clone(),
                parse_state,
                preview_state,
                kind: ContentPreviewKind::DocumentText,
                title: title.clone(),
                text: None,
                blocks,
                sheets: Vec::new(),
                cues: Vec::new(),
                entries: Vec::new(),
                timed: None,
                model: None,
                truncated,
                warnings: warnings.clone(),
                capability,
            }
        }
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub(crate) fn previews_model(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        let parsed: shiori_api::PreviewsModelParams = crate::process::params::deserialize(values)?;
        if parsed.asset_id.is_empty() {
            return Err(
                crate::process::params::invalid_params("asset_id must not be empty")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        if let Some(version_id) = &parsed.version_id
            && version_id.is_empty()
        {
            return Err(
                crate::process::params::invalid_params("version_id must not be empty")
                    .with_detail("field", "version_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        let (asset, version) =
            resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
        let descriptor = format_id_for_version_backed(state, &version)?;
        if descriptor.asset_class != AssetClass::Model {
            let preview_method = if descriptor.capabilities.frames {
                "previews.get"
            } else if descriptor.asset_class == AssetClass::TimedMedia {
                "previews.timed"
            } else {
                "content.preview"
            };
            return Err(ApiError::new(
                ErrorCode::UnsupportedType,
                "previews.model is only supported for model packages",
            )
            .with_detail("reason", "unsupported_asset_class")
            .with_detail(
                "asset_class",
                crate::assets::asset_class_as_str(descriptor.asset_class),
            )
            .with_detail("preview_method", preview_method));
        }
        ensure_derived_not_paused(state)?;
        let selector = parsed.selector.unwrap_or_default();
        let (manifest, bytes) = model::render::build_model_preview(
            state,
            &asset.asset_id,
            &version,
            &selector,
            None,
            Some(descriptor.format_id),
        )?;
        let image_sha256 = model::render::write_model_preview_cache(state, &manifest, &bytes)?;
        let inline = if parsed.inline.unwrap_or(false) {
            Some(shiori_api::InlinePreview {
                preview: manifest.clone(),
                mime: "image/png".to_string(),
                byte_length: bytes.len() as u64,
                image_sha256,
                data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            })
        } else {
            None
        };
        let result = shiori_api::PreviewsModelResult {
            preview: manifest,
            inline,
        };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

fn format_id_for_version_backed(
    state: &CoreState,
    version: &VersionRow,
) -> Result<&'static FormatDescriptor, ApiError> {
    let conn = state.db.lock();
    if let Some(stored) = load_profile_view(&conn, &version.version_id)?
        && let Some(descriptor) = format_descriptor(&stored.profile.format_id)
    {
        return Ok(descriptor);
    }
    drop(conn);
    let files = package_files_for_version(state, version)?;
    let primary = files
        .iter()
        .find(|file| file.role == FileRole::Primary)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    Ok(detect_format(primary, &files))
}

fn previews_out_push(
    previews: &mut Vec<shiori_api::ContentModelPreviewRef>,
    preview_id: String,
    kind: shiori_api::PreviewKind,
    selector: Value,
    renderer: shiori_api::ProcessorRef,
    fallback: Option<String>,
) {
    previews.push(shiori_api::ContentModelPreviewRef {
        preview_id,
        kind,
        selector,
        renderer,
        fallback,
    });
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    if max_chars == 0 {
        return (String::new(), !text.is_empty());
    }
    let mut out = String::new();
    let mut truncated = false;
    for (count, ch) in text.chars().enumerate() {
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
    }
    (out, truncated)
}
