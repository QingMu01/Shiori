//! Controlled export (`assets.export`), delivery records and export job
//! processing (contract §8.38, §8.39, §9.4).

use std::collections::BTreeSet;
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, AssetClass, DEFAULT_DELIVERIES_LIST_LIMIT, DeliveriesGetParams, DeliveriesListParams,
    DeliveriesListResult, DeliveryStatus, DeliverySummary, DeliveryView, EXPORT_MANIFEST_SCHEMA,
    EXPORT_PROCESSOR_ID, EXPORT_PROCESSOR_VERSION, ErrorCode, ExportFormat, ExportItemRequest,
    ExportItemStatus, ExportJobItemResult, ExportJobResult, ExportManifest, ExportManifestItem,
    ExportManifestOutput, ExportManifestTimedFrame, ExportManifestTimedFrames, ExportMode,
    ExportOutputSourceFile, ExportParams, ExportSelection, ExportSelectionScope, ExportSpec,
    ExportSubmitItem, ExportSubmitResult, ExportToolRef, FileRole, IDEMPOTENCY_RETENTION_SECONDS,
    JobKind, JobOwnerKind, JobResult, JobStatus, MAX_DELIVERIES_LIST_LIMIT,
    MAX_EXPORT_FRAMES_PER_ITEM, MAX_EXPORT_OUTPUT_FILE_BYTES, MAX_EXPORT_OUTPUTS,
    MAX_EXPORT_TOTAL_BYTES, MAX_RELATIVE_DIR_CHARS, MAX_RELATIVE_DIR_SEGMENT_CHARS,
    MAX_RELATIVE_DIR_SEGMENTS, ProcessorRef, Size, TimedSamplingPlan, TimedSamplingSpec,
};

use crate::assets;
use crate::auth::sha256_hex;
use crate::blob;
use crate::canonical_json::canonical_json_string;
use crate::db;
use crate::dispatch::AuthContext;
use crate::export_manifest::{
    self, ResolvedExportSelection, SelectedOutputFrame, VersionManifestParts,
};
use crate::fault;
use crate::fsutil;
use crate::jobs::{self, ClaimedJob, JobRunner, NewJob};
use crate::media;
use crate::params;
use crate::preview::{self, PreviewFilePixels};
use crate::processor;
use crate::sessions;
use crate::state::CoreState;
use crate::store;
use crate::time::{now_epoch, now_rfc3339};

const STAGING_PREFIX: &str = ".shiori-export-";
/// Upper bound for built-in export processor execution per job.
const EXPORT_PROCESSOR_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
struct ParsedSpec {
    mode: ExportMode,
    selection: Option<ExportSelection>,
    timed: Option<TimedSamplingSpec>,
}

#[derive(Debug, Clone)]
struct ExportItemPlan {
    index: u32,
    asset_id: String,
    version_id: String,
    asset_class: AssetClass,
    bind_current: bool,
    selection_json: String,
    output_count: u32,
    output_bytes: Option<u64>,
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn with_item_context(mut error: ApiError, index: u32, asset_id: &str) -> ApiError {
    error
        .details
        .entry("item_index".to_string())
        .or_insert_with(|| Value::from(index));
    error
        .details
        .entry("asset_id".to_string())
        .or_insert_with(|| Value::String(asset_id.to_string()));
    error
}

fn parse_spec(raw_spec: Option<&Value>) -> Result<(ParsedSpec, ExportSpec), ApiError> {
    let mut mode = ExportMode::Frames;
    let mut format = ExportFormat::Png;
    let mut selection = None;
    let mut timed: Option<TimedSamplingSpec> = None;
    if let Some(raw) = raw_spec {
        let Some(object) = raw.as_object() else {
            return Err(invalid("spec must be an object", "spec", "invalid_type"));
        };
        for key in object.keys() {
            if !matches!(key.as_str(), "mode" | "format" | "selection" | "timed") {
                return Err(invalid(
                    format!("unknown field `spec.{key}`"),
                    &format!("spec.{key}"),
                    "unknown_field",
                ));
            }
        }
        if let Some(value) = object.get("mode") {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "spec.mode must be a string",
                    "spec.mode",
                    "invalid_type",
                ));
            };
            mode = match text {
                "frames" => ExportMode::Frames,
                "source_files" => ExportMode::SourceFiles,
                "timed_frames" => ExportMode::TimedFrames,
                _ => {
                    return Err(invalid(
                        "spec.mode must be frames, source_files or timed_frames",
                        "spec.mode",
                        "invalid_value",
                    ));
                }
            };
        }
        if let Some(value) = object.get("format") {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "spec.format must be a string",
                    "spec.format",
                    "invalid_type",
                ));
            };
            if text != "png" {
                return Err(invalid(
                    "only png export format is supported",
                    "spec.format",
                    "unsupported_format",
                ));
            }
            format = ExportFormat::Png;
        }
        let raw_selection = object.get("selection");
        let raw_timed = object.get("timed");
        if mode == ExportMode::TimedFrames {
            if raw_selection.is_some() {
                return Err(invalid(
                    "selection is not allowed for timed_frames mode",
                    "spec.selection",
                    "not_allowed_for_mode",
                ));
            }
            let Some(raw_timed) = raw_timed else {
                return Err(params::invalid_params("missing field `spec.timed`")
                    .with_detail("field", "spec.timed")
                    .with_detail("reason", "missing_field"));
            };
            let (normalized, _targets) =
                crate::timed::parse_timed_sampling_spec(raw_timed, "spec.timed")?;
            timed = Some(normalized);
        } else {
            if raw_timed.is_some() {
                return Err(invalid(
                    "timed is only allowed for timed_frames mode",
                    "spec.timed",
                    "not_allowed_for_mode",
                ));
            }
            if let Some(raw_selection) = raw_selection {
                if mode == ExportMode::SourceFiles {
                    return Err(invalid(
                        "selection is not allowed for source_files mode",
                        "spec.selection",
                        "not_allowed_for_mode",
                    ));
                }
                selection = Some(parse_selection(raw_selection)?);
            }
        }
    }
    let parsed = ParsedSpec {
        mode,
        selection: selection.clone(),
        timed: timed.clone(),
    };
    let spec = ExportSpec {
        mode: Some(mode),
        format: Some(format),
        selection,
        timed,
    };
    Ok((parsed, spec))
}

fn parse_selection(raw: &Value) -> Result<ExportSelection, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "spec.selection must be an object",
            "spec.selection",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "scope" | "sequence" | "frame_keys") {
            return Err(invalid(
                format!("unknown field `spec.selection.{key}`"),
                &format!("spec.selection.{key}"),
                "unknown_field",
            ));
        }
    }
    let scope = match object.get("scope") {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "spec.selection.scope must be a string",
                    "spec.selection.scope",
                    "invalid_type",
                ));
            };
            Some(match text {
                "sequence" => ExportSelectionScope::Sequence,
                "frames" => ExportSelectionScope::Frames,
                "all" => ExportSelectionScope::All,
                _ => {
                    return Err(invalid(
                        "spec.selection.scope must be sequence, frames or all",
                        "spec.selection.scope",
                        "invalid_value",
                    ));
                }
            })
        }
    };
    let sequence = match object.get("sequence") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| {
                    invalid(
                        "spec.selection.sequence must be a string",
                        "spec.selection.sequence",
                        "invalid_type",
                    )
                })?
                .to_string(),
        ),
    };
    let frame_keys = match object.get("frame_keys") {
        None => None,
        Some(value) => {
            let Some(items) = value.as_array() else {
                return Err(invalid(
                    "spec.selection.frame_keys must be an array",
                    "spec.selection.frame_keys",
                    "invalid_type",
                ));
            };
            let mut keys = Vec::with_capacity(items.len());
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(invalid(
                        "spec.selection.frame_keys entries must be strings",
                        "spec.selection.frame_keys",
                        "invalid_type",
                    ));
                };
                keys.push(text.to_string());
            }
            if keys.len() > shiori_api::MAX_EXPORT_FRAMES_PER_ITEM {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "selection exceeds maximum frame count",
                )
                .with_detail("field", "spec.selection.frame_keys")
                .with_detail("reason", "item_frame_limit_exceeded")
                .with_detail("max_frames", MAX_EXPORT_FRAMES_PER_ITEM));
            }
            Some(keys)
        }
    };
    Ok(ExportSelection {
        scope,
        sequence,
        frame_keys,
    })
}

fn parse_export_params(values: &Value) -> Result<(ExportParams, ParsedSpec), ApiError> {
    let raw_items = assets::validate_batch_items(
        values,
        &["target_dir", "relative_dir", "spec", "items"],
        "assets.export params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let target_dir = match object.get("target_dir") {
        None => {
            return Err(params::invalid_params("missing field `target_dir`")
                .with_detail("field", "target_dir")
                .with_detail("reason", "missing_field"));
        }
        Some(value) => params::require_string(value, "target_dir", false)?.to_string(),
    };
    let relative_dir = match object.get("relative_dir") {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "relative_dir must be a string",
                    "relative_dir",
                    "invalid_type",
                ));
            };
            Some(text.to_string())
        }
    };
    let (parsed_spec, spec) = parse_spec(object.get("spec"))?;
    let mut items = Vec::with_capacity(raw_items.len());
    for (index, raw_item) in raw_items.iter().enumerate() {
        let Some(item_object) = raw_item.as_object() else {
            return Err(invalid(
                format!("items[{index}] must be an object"),
                "items",
                "invalid_type",
            ));
        };
        for key in item_object.keys() {
            if !matches!(key.as_str(), "asset_id" | "version_id") {
                return Err(invalid(
                    format!("unknown field `items[{index}].{key}`"),
                    &format!("items[{index}].{key}"),
                    "unknown_field",
                ));
            }
        }
        let Some(asset_id) = item_object.get("asset_id") else {
            return Err(params::invalid_params("missing field `asset_id`")
                .with_detail("field", "asset_id")
                .with_detail("reason", "missing_field"));
        };
        let asset_id = params::require_string(asset_id, "asset_id", false)?.to_string();
        let version_id = match item_object.get("version_id") {
            None => None,
            Some(value) => Some(params::require_string(value, "version_id", false)?.to_string()),
        };
        items.push(ExportItemRequest {
            asset_id,
            version_id,
        });
    }
    Ok((
        ExportParams {
            target_dir,
            relative_dir,
            spec: Some(spec),
            items,
        },
        parsed_spec,
    ))
}

fn conflict_error(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

fn validate_export_target_dir(state: &CoreState, raw: &str) -> Result<PathBuf, ApiError> {
    let not_abs_or_missing = || {
        invalid(
            "target_dir must be an absolute existing directory",
            "target_dir",
            "not_absolute_or_missing",
        )
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(not_abs_or_missing());
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(not_abs_or_missing());
    }
    let symlink_meta = fs::symlink_metadata(path).map_err(|_| not_abs_or_missing())?;
    if symlink_meta.file_type().is_symlink() {
        return Err(invalid(
            "target_dir must not be a symbolic link",
            "target_dir",
            "path_not_allowed",
        ));
    }
    if !symlink_meta.is_dir() {
        return Err(invalid(
            "target_dir must be a directory",
            "target_dir",
            "not_directory",
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|_| not_abs_or_missing())?;
    let metadata = fs::metadata(&canonical).map_err(|_| not_abs_or_missing())?;
    if !metadata.is_dir() {
        return Err(invalid(
            "target_dir must be a directory",
            "target_dir",
            "not_directory",
        ));
    }
    if canonical.parent().is_none() {
        return Err(invalid(
            "target_dir must not be a filesystem root",
            "target_dir",
            "path_not_allowed",
        ));
    }
    let library_canonical = fs::canonicalize(state.library.root())
        .unwrap_or_else(|_| state.library.root().to_path_buf());
    let runtime_canonical =
        fs::canonicalize(&state.runtime_dir).unwrap_or_else(|_| state.runtime_dir.clone());
    let overlaps = |forbidden: &Path| {
        canonical == forbidden
            || canonical.starts_with(forbidden)
            || forbidden.starts_with(&canonical)
    };
    if overlaps(&library_canonical) || overlaps(&runtime_canonical) {
        return Err(invalid(
            "target_dir must not be inside, equal to, or contain the library or runtime directory",
            "target_dir",
            "path_not_allowed",
        ));
    }
    Ok(canonical)
}

fn validate_relative_dir_syntax(relative_dir: &str) -> Result<(), ApiError> {
    let bad = || {
        invalid(
            "relative_dir is invalid",
            "relative_dir",
            "invalid_relative_dir",
        )
    };
    if relative_dir.is_empty() || relative_dir.chars().count() > MAX_RELATIVE_DIR_CHARS {
        return Err(bad());
    }
    if relative_dir.starts_with('/') || relative_dir.ends_with('/') {
        return Err(bad());
    }
    let segments: Vec<&str> = relative_dir.split('/').collect();
    if segments.is_empty() || segments.len() > MAX_RELATIVE_DIR_SEGMENTS {
        return Err(bad());
    }
    for segment in segments {
        if segment.chars().count() > MAX_RELATIVE_DIR_SEGMENT_CHARS {
            return Err(bad());
        }
        if fsutil::portable_segment_invalid(segment) || fsutil::reserved_shiori_prefix(segment) {
            return Err(bad());
        }
    }
    Ok(())
}

fn resolve_target_path(base_canonical: &Path, relative_dir: &str) -> Result<PathBuf, ApiError> {
    validate_relative_dir_syntax(relative_dir)?;
    let segments: Vec<&str> = relative_dir.split('/').collect();
    let mut current = base_canonical.to_path_buf();
    for segment in &segments[..segments.len().saturating_sub(1)] {
        current.push(segment);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(invalid(
                    "target parent path contains a symbolic link",
                    "relative_dir",
                    "symlink_not_allowed",
                ));
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(invalid(
                    "target parent path component is not a directory",
                    "relative_dir",
                    "parent_not_directory",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(invalid(
                    "target parent directory does not exist",
                    "relative_dir",
                    "parent_not_found",
                ));
            }
            Err(_) => {
                return Err(db::internal_error(
                    "export target parent inspect",
                    "failed to inspect target parent directory",
                ));
            }
        }
    }
    let parent_canonical = fs::canonicalize(&current).map_err(|_| {
        invalid(
            "target parent directory does not exist",
            "relative_dir",
            "parent_not_found",
        )
    })?;
    if !parent_canonical.starts_with(base_canonical) {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "export target is outside the target directory",
        )
        .with_detail("reason", "target_outside_target_dir"));
    }
    let last = segments.last().copied().unwrap_or_default();
    let target = parent_canonical.join(last);
    if !target.starts_with(base_canonical) {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "export target is outside the target directory",
        )
        .with_detail("reason", "target_outside_target_dir"));
    }
    match fs::symlink_metadata(&target) {
        Ok(_) => Err(conflict_error(
            "target_exists",
            "export target already exists",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(target),
        Err(_) => Err(db::internal_error(
            "export target inspect",
            "failed to inspect export target",
        )),
    }
}

fn load_export_plans(
    conn: &mut Connection,
    params: &ExportParams,
    spec: &ParsedSpec,
    scope: &crate::access::AccessScope,
) -> Result<(Vec<ExportItemPlan>, Option<u64>, bool), ApiError> {
    let mut plans = Vec::with_capacity(params.items.len());
    let mut package_source_files = false;
    let mut total_outputs: u64 = 0;
    let mut total_source_bytes: u64 = 0;
    let mut source_bytes_present = false;
    for (index, item) in params.items.iter().enumerate() {
        let index_u32 = index as u32;
        let asset = assets::load_asset(conn, &item.asset_id)?.ok_or_else(|| {
            with_item_context(
                ApiError::new(ErrorCode::NotFound, "resource not found"),
                index_u32,
                &item.asset_id,
            )
        })?;
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(with_item_context(
                ApiError::new(ErrorCode::NotFound, "resource not found"),
                index_u32,
                &item.asset_id,
            ));
        }
        match asset.lifecycle {
            shiori_api::LifecycleState::Active => {}
            shiori_api::LifecycleState::Trashed => {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::Conflict, "asset is not active")
                        .with_detail("reason", "asset_not_active"),
                    index_u32,
                    &item.asset_id,
                ));
            }
            shiori_api::LifecycleState::Purged => {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found")
                        .with_detail("reason", "asset_purged"),
                    index_u32,
                    &item.asset_id,
                ));
            }
        }
        let (version_id, bind_current) = match &item.version_id {
            Some(version_id) => (version_id.clone(), false),
            None => {
                let Some(version_id) = asset.current_version_id.clone() else {
                    return Err(with_item_context(
                        ApiError::new(ErrorCode::NotFound, "resource not found"),
                        index_u32,
                        &item.asset_id,
                    ));
                };
                (version_id, true)
            }
        };
        let version = assets::load_version(conn, &version_id)?
            .filter(|version| version.asset_id == item.asset_id)
            .ok_or_else(|| {
                with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found"),
                    index_u32,
                    &item.asset_id,
                )
            })?;
        let asset_class = assets::asset_class_for_version(&*conn, &version)?;
        let (selection_json, output_count, output_bytes) = match spec.mode {
            ExportMode::Frames => {
                if version.frame_map.mode == shiori_api::FrameStructureMode::None {
                    return Err(with_item_context(
                        ApiError::new(
                            ErrorCode::UnsupportedType,
                            "frame export is not supported for non-frame assets",
                        )
                        .with_detail("reason", "unsupported_asset_class")
                        .with_detail("asset_class", assets::asset_class_as_str(asset_class))
                        .with_detail("preview_method", "content.preview"),
                        index_u32,
                        &item.asset_id,
                    ));
                }
                let resolved = export_manifest::resolve_export_selection(
                    ExportMode::Frames,
                    spec.selection.as_ref(),
                    &version,
                )
                .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?
                .ok_or_else(|| {
                    db::internal_error("export selection", "frames selection was not resolved")
                })?;
                let frames = export_manifest::selected_output_frames(&resolved, &version)
                    .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
                let selection_json = canonical_json_string(&resolved.normalized_json())
                    .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
                (selection_json, frames.len() as u32, None)
            }
            ExportMode::TimedFrames => {
                return Err(with_item_context(
                    ApiError::new(
                        ErrorCode::Internal,
                        "timed export plans require the timed preflight",
                    ),
                    index_u32,
                    &item.asset_id,
                ));
            }
            ExportMode::SourceFiles => {
                export_manifest::resolve_export_selection(
                    ExportMode::SourceFiles,
                    spec.selection.as_ref(),
                    &version,
                )
                .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
                let mut bytes = 0u64;
                if export_manifest::is_package_version(&version) {
                    package_source_files = true;
                }
                for file_ref in &version.file_refs {
                    if file_ref.size_bytes > MAX_EXPORT_OUTPUT_FILE_BYTES {
                        return Err(with_item_context(
                            ApiError::new(
                                ErrorCode::InvalidRequest,
                                "export output file exceeds 64 MiB limit",
                            )
                            .with_detail("field", "items")
                            .with_detail("reason", "output_file_too_large")
                            .with_detail("max_bytes", MAX_EXPORT_OUTPUT_FILE_BYTES),
                            index_u32,
                            &item.asset_id,
                        ));
                    }
                    bytes = bytes.saturating_add(file_ref.size_bytes);
                }
                source_bytes_present = true;
                total_source_bytes = total_source_bytes.saturating_add(bytes);
                (
                    "{}".to_string(),
                    version.file_refs.len() as u32,
                    Some(bytes),
                )
            }
        };
        total_outputs = total_outputs.saturating_add(output_count as u64);
        if total_outputs > MAX_EXPORT_OUTPUTS as u64 {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "export output count exceeds limit",
            )
            .with_detail("field", "items")
            .with_detail("reason", "output_count_limit_exceeded")
            .with_detail("max_outputs", MAX_EXPORT_OUTPUTS));
        }
        if spec.mode == ExportMode::SourceFiles && total_source_bytes > MAX_EXPORT_TOTAL_BYTES {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "export total output bytes exceed limit",
            )
            .with_detail("field", "items")
            .with_detail("reason", "export_total_bytes_limit_exceeded")
            .with_detail("max_bytes", MAX_EXPORT_TOTAL_BYTES));
        }
        plans.push(ExportItemPlan {
            index: index_u32,
            asset_id: item.asset_id.clone(),
            version_id,
            asset_class,
            bind_current,
            selection_json,
            output_count,
            output_bytes,
        });
    }
    Ok((
        plans,
        source_bytes_present.then_some(total_source_bytes),
        package_source_files,
    ))
}

fn prepare_timed_export_plans(
    state: &CoreState,
    auth: &AuthContext,
    params: &ExportParams,
    timed_spec: &TimedSamplingSpec,
) -> Result<(Vec<ExportItemPlan>, Option<u64>, bool), ApiError> {
    let scope = {
        let conn = state.db.lock();
        crate::access::AccessScope::load(&conn, auth)?
    };
    let mut plans = Vec::with_capacity(params.items.len());
    let mut total_outputs: u64 = 0;
    for (index, item) in params.items.iter().enumerate() {
        let index_u32 = index as u32;
        let (asset, version, bind_current, version_class) = {
            let conn = state.db.lock();
            let asset = assets::load_asset(&conn, &item.asset_id)?.ok_or_else(|| {
                with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found"),
                    index_u32,
                    &item.asset_id,
                )
            })?;
            if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found"),
                    index_u32,
                    &item.asset_id,
                ));
            }
            match asset.lifecycle {
                shiori_api::LifecycleState::Active => {}
                shiori_api::LifecycleState::Trashed => {
                    return Err(with_item_context(
                        ApiError::new(ErrorCode::Conflict, "asset is not active")
                            .with_detail("reason", "asset_not_active"),
                        index_u32,
                        &item.asset_id,
                    ));
                }
                shiori_api::LifecycleState::Purged => {
                    return Err(with_item_context(
                        ApiError::new(ErrorCode::NotFound, "resource not found")
                            .with_detail("reason", "asset_purged"),
                        index_u32,
                        &item.asset_id,
                    ));
                }
            }
            let (version_id, bind_current) = match &item.version_id {
                Some(version_id) => (version_id.clone(), false),
                None => {
                    let Some(version_id) = asset.current_version_id.clone() else {
                        return Err(with_item_context(
                            ApiError::new(ErrorCode::NotFound, "resource not found"),
                            index_u32,
                            &item.asset_id,
                        ));
                    };
                    (version_id, true)
                }
            };
            let version = assets::load_version(&conn, &version_id)?
                .filter(|version| version.asset_id == item.asset_id)
                .ok_or_else(|| {
                    with_item_context(
                        ApiError::new(ErrorCode::NotFound, "resource not found"),
                        index_u32,
                        &item.asset_id,
                    )
                })?;
            let version_class = assets::asset_class_for_version(&conn, &version)?;
            (asset, version, bind_current, version_class)
        };
        if version_class != AssetClass::TimedMedia {
            return Err(with_item_context(
                ApiError::new(
                    ErrorCode::UnsupportedType,
                    "timed frame export is only supported for timed media assets",
                )
                .with_detail("reason", "unsupported_asset_class")
                .with_detail("asset_class", assets::asset_class_as_str(version_class)),
                index_u32,
                &item.asset_id,
            ));
        }
        let _ = asset;
        let resolved = crate::timed::resolve_timed_track(
            state,
            &item.asset_id,
            &version,
            timed_spec.track_id.as_deref(),
        )
        .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
        let plan = crate::timed::build_timed_sampling_plan(
            &version.version_id,
            timed_spec,
            &resolved.track,
            &resolved.tools,
        )
        .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
        crate::timed::map_targets_to_frames(&plan, &resolved.track, &resolved.frames)
            .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
        let output_count = plan.target_count;
        total_outputs = total_outputs.saturating_add(u64::from(output_count));
        if total_outputs > MAX_EXPORT_OUTPUTS as u64 {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "export output count exceeds limit",
            )
            .with_detail("field", "items")
            .with_detail("reason", "output_count_limit_exceeded")
            .with_detail("max_outputs", MAX_EXPORT_OUTPUTS));
        }
        let selection_value = json!({
            "scope": "timed",
            "timed": plan.spec,
            "plan": plan,
        });
        let selection_json = canonical_json_string(&selection_value)
            .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
        plans.push(ExportItemPlan {
            index: index_u32,
            asset_id: item.asset_id.clone(),
            version_id: version.version_id.clone(),
            asset_class: version_class,
            bind_current,
            selection_json,
            output_count,
            output_bytes: None,
        });
    }
    Ok((plans, None, false))
}

fn check_replay(
    conn: &Connection,
    principal: &str,
    method: &str,
    key: Option<&str>,
    hash: &str,
    now: i64,
) -> Result<Option<Value>, ApiError> {
    let Some(key) = key else { return Ok(None) };
    store::check_idempotency(conn, principal, method, key, hash, now)
}

fn sanitize_export_replay(
    conn: &Connection,
    auth: &AuthContext,
    mut value: Value,
) -> Result<Value, ApiError> {
    if auth.is_admin() {
        return Ok(value);
    }
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if scope.is_unrestricted() {
        return Ok(value);
    }
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        let mut visible = Vec::with_capacity(items.len());
        for item in items.drain(..) {
            let keep = match item.get("asset_id").and_then(Value::as_str) {
                Some(asset_id) => scope.can_read_asset_by_id(conn, asset_id)?,
                None => true,
            };
            if keep {
                visible.push(item);
            }
        }
        *items = visible;
    }
    Ok(value)
}

fn recheck_items_for_submit(
    conn: &Connection,
    plans: &[ExportItemPlan],
    scope: &crate::access::AccessScope,
) -> Result<(), ApiError> {
    for plan in plans {
        let asset = assets::load_asset(conn, &plan.asset_id)?;
        let Some(asset) = asset else {
            return Err(with_item_context(
                ApiError::new(ErrorCode::NotFound, "resource not found"),
                plan.index,
                &plan.asset_id,
            ));
        };
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(with_item_context(
                ApiError::new(ErrorCode::NotFound, "resource not found"),
                plan.index,
                &plan.asset_id,
            ));
        }
        match asset.lifecycle {
            shiori_api::LifecycleState::Active => {}
            shiori_api::LifecycleState::Trashed => {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::Conflict, "asset is not active")
                        .with_detail("reason", "asset_not_active"),
                    plan.index,
                    &plan.asset_id,
                ));
            }
            shiori_api::LifecycleState::Purged => {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found")
                        .with_detail("reason", "asset_purged"),
                    plan.index,
                    &plan.asset_id,
                ));
            }
        }
        if plan.bind_current {
            match asset.current_version_id.as_deref() {
                Some(current) if current == plan.version_id => {}
                Some(current) => {
                    let error = assets::stale_version_error(conn, &plan.asset_id, current);
                    return Err(with_item_context(error, plan.index, &plan.asset_id));
                }
                None => {
                    return Err(with_item_context(
                        ApiError::new(ErrorCode::NotFound, "resource not found"),
                        plan.index,
                        &plan.asset_id,
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn submit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match submit_inner(state, auth, values, idempotency_key, request_id) {
        Ok((value, audit_written)) => (Ok(value), audit_written),
        Err(error) => (Err(error), false),
    }
}

fn submit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<(Value, bool), ApiError> {
    const METHOD: &str = "assets.export";
    let (params, spec) = parse_export_params(values)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) = check_replay(&tx, &principal, METHOD, idempotency_key, &hash, now)?
        {
            let replayed = sanitize_export_replay(&tx, auth, replayed)?;
            db::map_db("transaction commit", tx.commit())?;
            return Ok((replayed, true));
        }
        db::map_db("transaction commit", tx.commit())?;
    }

    let delivery_id = uuid::Uuid::new_v4().to_string();
    let job_id = jobs::new_job_id();
    let relative_dir = params
        .relative_dir
        .clone()
        .unwrap_or_else(|| format!("shiori-export-{delivery_id}"));
    validate_relative_dir_syntax(&relative_dir)?;

    let canonical_target_dir = validate_export_target_dir(state, &params.target_dir)?;
    let target_path = resolve_target_path(&canonical_target_dir, &relative_dir)?;
    let (plans, _total_source_bytes, package_source_files) = if spec.mode == ExportMode::TimedFrames
    {
        prepare_timed_export_plans(
            state,
            auth,
            &params,
            spec.timed
                .as_ref()
                .ok_or_else(|| db::internal_error("timed export", "timed spec is missing"))?,
        )?
    } else {
        let mut conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        load_export_plans(&mut conn, &params, &spec, &scope)?
    };
    let submit_processor = if spec.mode == ExportMode::TimedFrames {
        (
            crate::timed::TIMED_EXPORT_PROCESSOR_ID,
            crate::timed::TIMED_EXPORT_PROCESSOR_VERSION,
        )
    } else if package_source_files {
        ("shiori-export-package", "1")
    } else {
        (EXPORT_PROCESSOR_ID, EXPORT_PROCESSOR_VERSION)
    };

    let owner_kind = match auth {
        AuthContext::Admin => "admin",
        AuthContext::Session(_) => "session",
    };
    let owner_session_id = auth.session().map(|row| row.session_id.clone());
    let library_visible = matches!(auth, AuthContext::Admin);

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(replayed) = check_replay(&tx, &principal, METHOD, idempotency_key, &hash, now)? {
        let replayed = sanitize_export_replay(&tx, auth, replayed)?;
        db::map_db("transaction commit", tx.commit())?;
        return Ok((replayed, true));
    }
    let submit_scope = crate::access::AccessScope::load(&tx, auth)?;
    recheck_items_for_submit(&tx, &plans, &submit_scope)?;
    let duplicate: Option<String> = db::map_db(
        "export delivery duplicate check",
        tx.query_row(
            "SELECT delivery_id FROM export_deliveries WHERE target_path = ?1",
            params![target_path.to_string_lossy()],
            |row| row.get(0),
        )
        .optional(),
    )?;
    if duplicate.is_some() {
        return Err(conflict_error(
            "target_exists",
            "an export delivery already targets this path",
        ));
    }
    let target_path_text = target_path.to_string_lossy().into_owned();
    db::map_db(
        "export delivery insert",
        tx.execute(
            "INSERT INTO export_deliveries(
                delivery_id, job_id, owner_kind, owner_session_id, library_visible,
                root_id, target_relative_path, target_path, status,
                manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                processor_id, processor_version, item_count, output_count, total_bytes,
                created_at, started_at, delivered_at, failed_at, error_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'queued',
                       NULL, NULL, NULL, NULL, ?9, ?10, ?11, 0, 0, ?12, NULL, NULL, NULL, NULL)",
            params![
                delivery_id,
                job_id,
                owner_kind,
                owner_session_id,
                if library_visible { 1i64 } else { 0i64 },
                "",
                target_path_text,
                target_path_text,
                submit_processor.0,
                submit_processor.1,
                plans.len() as i64,
                now_text,
            ],
        ),
    )?;
    for plan in &plans {
        db::map_db(
            "export delivery item insert",
            tx.execute(
                "INSERT INTO export_delivery_items(
                    delivery_id, item_index, asset_id, version_id, bind_current,
                    selection_json, status, output_count, output_bytes, error_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', 0, 0, NULL)",
                params![
                    delivery_id,
                    plan.index as i64,
                    plan.asset_id,
                    plan.version_id,
                    if plan.bind_current { 1i64 } else { 0i64 },
                    plan.selection_json,
                ],
            ),
        )?;
    }
    let job_owner_kind = if library_visible {
        JobOwnerKind::Admin
    } else {
        JobOwnerKind::Session
    };
    let item_inputs: Vec<jobs::JobItemInput> = plans
        .iter()
        .map(|plan| jobs::JobItemInput {
            index: plan.index,
            payload: json!({
                "asset_id": plan.asset_id,
                "version_id": plan.version_id,
            }),
        })
        .collect();
    jobs::insert_job(
        &tx,
        &NewJob {
            job_id: job_id.clone(),
            kind: JobKind::ExportAssets,
            owner_kind: job_owner_kind,
            owner_session_id: if library_visible {
                None
            } else {
                owner_session_id.clone()
            },
            library_visible,
            total: plans.len() as u32,
            payload: json!({
                "delivery_id": delivery_id,
                "mode": spec.mode.as_str(),
            }),
            created_at: now_text.clone(),
        },
        &item_inputs,
    )?;
    let audit_selection = spec
        .selection
        .as_ref()
        .map(|selection| {
            let mut object = Map::new();
            if let Some(scope) = selection.scope {
                object.insert(
                    "scope".to_string(),
                    Value::String(scope.as_str().to_string()),
                );
            }
            if let Some(sequence) = &selection.sequence {
                object.insert("sequence".to_string(), Value::String(sequence.clone()));
            }
            if let Some(frame_keys) = &selection.frame_keys {
                object.insert("frame_keys".to_string(), json!(frame_keys));
            }
            Value::Object(object)
        })
        .unwrap_or(Value::Null);
    let resource = format!("delivery:{delivery_id}");
    let mut audit_detail = json!({
        "job_id": job_id,
        "target_path": target_path_text,
        "item_count": plans.len(),
        "mode": spec.mode.as_str(),
        "selection": audit_selection,
    });
    if let Some(timed) = &spec.timed
        && let Some(object) = audit_detail.as_object_mut()
    {
        object.insert("timed".to_string(), json!(timed));
    }
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            audit_detail,
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    let result = ExportSubmitResult {
        job_id: job_id.clone(),
        delivery_id: delivery_id.clone(),
        status: JobStatus::Queued,
        target_path: target_path_text,
        processor: ProcessorRef {
            id: submit_processor.0.to_string(),
            version: submit_processor.1.to_string(),
        },
        items: plans
            .iter()
            .map(|plan| ExportSubmitItem {
                index: plan.index,
                asset_id: plan.asset_id.clone(),
                version_id: plan.version_id.clone(),
                asset_class: plan.asset_class,
                output_count: plan.output_count,
                output_bytes: plan.output_bytes,
            })
            .collect(),
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    fault::trigger("response.after_commit_before_send");
    Ok((value, true))
}

// ---------------------------------------------------------------------------
// Delivery records: deliveries.list / deliveries.get
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DeliveryRow {
    delivery_id: String,
    job_id: String,
    owner_kind: String,
    owner_session_id: Option<String>,
    library_visible: bool,
    target_path: String,
    status: DeliveryStatus,
    manifest_schema: Option<String>,
    manifest_sha256: Option<String>,
    manifest_size_bytes: Option<i64>,
    manifest_json: Option<String>,
    processor_id: String,
    processor_version: String,
    item_count: i64,
    output_count: i64,
    total_bytes: i64,
    created_at: String,
    started_at: Option<String>,
    delivered_at: Option<String>,
    failed_at: Option<String>,
    error_json: Option<String>,
}

const DELIVERY_COLUMNS: &str = "delivery_id, job_id, owner_kind, owner_session_id, \
library_visible, target_path, status, manifest_schema, manifest_sha256, manifest_size_bytes, \
manifest_json, processor_id, processor_version, item_count, output_count, total_bytes, \
created_at, started_at, delivered_at, failed_at, error_json";

fn parse_delivery_status(text: &str) -> Option<DeliveryStatus> {
    match text {
        "queued" => Some(DeliveryStatus::Queued),
        "running" => Some(DeliveryStatus::Running),
        "delivered" => Some(DeliveryStatus::Delivered),
        "failed" => Some(DeliveryStatus::Failed),
        _ => None,
    }
}

fn delivery_row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryRow> {
    let status_text: String = row.get(6)?;
    let status = parse_delivery_status(&status_text).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            6,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(format!(
                "invalid delivery status {status_text}"
            ))),
        )
    })?;
    Ok(DeliveryRow {
        delivery_id: row.get(0)?,
        job_id: row.get(1)?,
        owner_kind: row.get(2)?,
        owner_session_id: row.get(3)?,
        library_visible: row.get::<_, i64>(4)? != 0,
        target_path: row.get(5)?,
        status,
        manifest_schema: row.get(7)?,
        manifest_sha256: row.get(8)?,
        manifest_size_bytes: row.get(9)?,
        manifest_json: row.get(10)?,
        processor_id: row.get(11)?,
        processor_version: row.get(12)?,
        item_count: row.get(13)?,
        output_count: row.get(14)?,
        total_bytes: row.get(15)?,
        created_at: row.get(16)?,
        started_at: row.get(17)?,
        delivered_at: row.get(18)?,
        failed_at: row.get(19)?,
        error_json: row.get(20)?,
    })
}

fn load_delivery(conn: &Connection, delivery_id: &str) -> Result<Option<DeliveryRow>, ApiError> {
    let sql = format!("SELECT {DELIVERY_COLUMNS} FROM export_deliveries WHERE delivery_id = ?1");
    db::map_db(
        "delivery lookup",
        conn.query_row(&sql, params![delivery_id], delivery_row_from_row)
            .optional(),
    )
}

fn load_delivery_by_job(conn: &Connection, job_id: &str) -> Result<Option<DeliveryRow>, ApiError> {
    let sql = format!("SELECT {DELIVERY_COLUMNS} FROM export_deliveries WHERE job_id = ?1");
    db::map_db(
        "delivery lookup by job",
        conn.query_row(&sql, params![job_id], delivery_row_from_row)
            .optional(),
    )
}

fn delivery_visible(auth: &AuthContext, row: &DeliveryRow) -> bool {
    if auth.is_admin() {
        return true;
    }
    let Some(session) = auth.session() else {
        return false;
    };
    if row.owner_kind == "session" && row.owner_session_id.as_deref() == Some(&session.session_id) {
        return true;
    }
    row.library_visible
}

/// Whether an `export.*` event's delivery may be shown to a restricted
/// viewer. Delivery items are checked so hidden assets are not counted.
pub(crate) fn event_delivery_visible(
    conn: &Connection,
    auth: &AuthContext,
    scope: &crate::access::AccessScope,
    delivery_id: &str,
) -> Result<bool, ApiError> {
    let Some(row) = load_delivery(conn, delivery_id)? else {
        return Ok(false);
    };
    if !delivery_visible(auth, &row) {
        return Ok(false);
    }
    if scope.is_unrestricted() {
        return Ok(true);
    }
    let items = load_delivery_items(conn, delivery_id)?;
    for item in &items {
        if !scope.can_read_asset_by_id(conn, &item.asset_id)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn parse_error_json(text: &str) -> Result<ApiError, ApiError> {
    serde_json::from_str::<ApiError>(text)
        .map_err(|error| db::internal_error("delivery error decode", error))
}

fn delivery_summary(row: &DeliveryRow) -> Result<DeliverySummary, ApiError> {
    let delivered = row.status == DeliveryStatus::Delivered;
    let error = match (&row.error_json, row.status) {
        (Some(text), DeliveryStatus::Failed) => Some(parse_error_json(text)?),
        _ => None,
    };
    Ok(DeliverySummary {
        delivery_id: row.delivery_id.clone(),
        job_id: row.job_id.clone(),
        status: row.status,
        target_path: row.target_path.clone(),
        manifest_schema: if delivered {
            row.manifest_schema.clone()
        } else {
            None
        },
        manifest_sha256: if delivered {
            row.manifest_sha256.clone()
        } else {
            None
        },
        manifest_size_bytes: if delivered {
            row.manifest_size_bytes.map(|value| value.max(0) as u64)
        } else {
            None
        },
        processor: ProcessorRef {
            id: row.processor_id.clone(),
            version: row.processor_version.clone(),
        },
        item_count: row.item_count.max(0) as u32,
        output_count: row.output_count.max(0) as u64,
        total_bytes: row.total_bytes.max(0) as u64,
        created_at: row.created_at.clone(),
        started_at: row.started_at.clone(),
        delivered_at: row.delivered_at.clone(),
        failed_at: row.failed_at.clone(),
        error,
    })
}

/// Returns `(status, item_count)` when the delivery exists and is visible to
/// the caller; `None` otherwise (indistinguishable not-found/not-visible).
pub(crate) fn delivery_visibility_info(
    conn: &Connection,
    auth: &AuthContext,
    delivery_id: &str,
) -> Result<Option<(DeliveryStatus, u32)>, ApiError> {
    let Some(row) = load_delivery(conn, delivery_id)? else {
        return Ok(None);
    };
    if !delivery_visible(auth, &row) {
        return Ok(None);
    }
    Ok(Some((row.status, row.item_count.max(0) as u32)))
}

pub(crate) fn delivery_item_identity(
    conn: &Connection,
    delivery_id: &str,
    item_index: u32,
) -> Result<Option<(String, String)>, ApiError> {
    db::map_db(
        "delivery item identity",
        conn.query_row(
            "SELECT asset_id, version_id FROM export_delivery_items
             WHERE delivery_id = ?1 AND item_index = ?2",
            params![delivery_id, item_index as i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )
}

fn visible_delivery_summary(
    conn: &Connection,
    _auth: &AuthContext,
    scope: &crate::access::AccessScope,
    row: &DeliveryRow,
) -> Result<Option<DeliverySummary>, ApiError> {
    if scope.is_unrestricted() {
        return delivery_summary(row).map(Some);
    }
    let items = load_delivery_items(conn, &row.delivery_id)?;
    let mut visible_count = 0u64;
    let mut output_count = 0u64;
    let mut total_bytes = 0u64;
    let mut filtered = false;
    for item in &items {
        if scope.can_read_asset_by_id(conn, &item.asset_id)? {
            visible_count += 1;
            output_count = output_count.saturating_add(item.output_count.max(0) as u64);
            total_bytes = total_bytes.saturating_add(item.output_bytes.max(0) as u64);
        } else {
            filtered = true;
        }
    }
    if visible_count == 0 {
        return Ok(None);
    }
    if !filtered {
        return delivery_summary(row).map(Some);
    }
    let mut summary = delivery_summary(row)?;
    summary.item_count = visible_count as u32;
    summary.output_count = output_count;
    summary.total_bytes = total_bytes;
    summary.manifest_sha256 = None;
    summary.manifest_size_bytes = None;
    Ok(Some(summary))
}

fn filtered_manifest_json(
    conn: &Connection,
    scope: &crate::access::AccessScope,
    raw: &str,
) -> Result<(String, bool), ApiError> {
    if scope.is_unrestricted() {
        return Ok((raw.to_string(), false));
    }
    let mut value: Value =
        serde_json::from_str(raw).map_err(|error| db::internal_error("manifest decode", error))?;
    let mut filtered = false;
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        let before = items.len();
        let mut kept = Vec::with_capacity(before);
        for item in items.drain(..) {
            let asset_id = item
                .get("source")
                .and_then(|source| source.get("asset_id"))
                .and_then(Value::as_str);
            match asset_id {
                Some(asset_id) if scope.can_read_asset_by_id(conn, asset_id)? => {
                    kept.push(item);
                }
                Some(_) => {
                    filtered = true;
                }
                None => kept.push(item),
            }
        }
        *items = kept;
    }
    let text = serde_json::to_string(&value)
        .map_err(|error| db::internal_error("manifest encode", error))?;
    Ok((text, filtered))
}

pub(crate) fn deliveries_list(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match deliveries_list_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn deliveries_invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn encode_deliveries_cursor(library_id: &str, payload: &Value) -> String {
    let envelope = json!({
        "d": payload,
        "c": sha256_hex(format!(
            "shiori-deliveries-cursor-v1\n{library_id}\n{}",
            store::canonical_json(payload)
        )),
    });
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_deliveries_cursor(
    library_id: &str,
    cursor: &str,
    status: Option<DeliveryStatus>,
    limit: u32,
) -> Result<u64, ApiError> {
    let invalid_cursor = || deliveries_invalid("invalid cursor", "cursor", "invalid_cursor");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor.as_bytes())
        .map_err(|_| invalid_cursor())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
    let payload = value.get("d").ok_or_else(invalid_cursor)?;
    let expected = sha256_hex(format!(
        "shiori-deliveries-cursor-v1\n{library_id}\n{}",
        store::canonical_json(payload)
    ));
    if value.get("c").and_then(Value::as_str) != Some(expected.as_str()) {
        return Err(invalid_cursor());
    }
    if payload.get("v").and_then(Value::as_u64) != Some(1) {
        return Err(invalid_cursor());
    }
    if payload.get("l").and_then(Value::as_u64) != Some(limit as u64) {
        return Err(invalid_cursor());
    }
    if payload.get("s").and_then(Value::as_str) != status.map(DeliveryStatus::as_str) {
        return Err(invalid_cursor());
    }
    payload
        .get("o")
        .and_then(Value::as_u64)
        .ok_or_else(invalid_cursor)
}

fn deliveries_list_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    params::check_known_keys(
        values,
        &["status", "limit", "cursor"],
        "deliveries.list params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    if let Some(value) = object.get("status") {
        let Some(text) = value.as_str() else {
            return Err(deliveries_invalid(
                "status must be a string",
                "status",
                "invalid_type",
            ));
        };
        if parse_delivery_status(text).is_none() {
            return Err(deliveries_invalid(
                "unsupported delivery status",
                "status",
                "invalid_value",
            ));
        }
    }
    if let Some(value) = object.get("cursor")
        && value.as_str().is_none()
    {
        return Err(deliveries_invalid(
            "cursor must be a string",
            "cursor",
            "invalid_type",
        ));
    }
    let parsed: DeliveriesListParams = params::deserialize(values)?;
    let limit = match parsed.limit {
        None => DEFAULT_DELIVERIES_LIST_LIMIT,
        Some(raw) if !(1..=MAX_DELIVERIES_LIST_LIMIT).contains(&raw) => {
            return Err(deliveries_invalid(
                format!("limit must be between 1 and {MAX_DELIVERIES_LIST_LIMIT}"),
                "limit",
                "out_of_range",
            ));
        }
        Some(raw) => raw,
    };
    let offset = match parsed.cursor.as_deref() {
        Some(cursor) => decode_deliveries_cursor(state.library_id(), cursor, parsed.status, limit)?,
        None => 0,
    };
    let mut sql = format!("SELECT {DELIVERY_COLUMNS} FROM export_deliveries WHERE 1 = 1");
    let mut binds: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(status) = parsed.status {
        sql.push_str(" AND status = ?");
        binds.push(rusqlite::types::Value::Text(status.as_str().to_string()));
    }
    if !auth.is_admin() {
        match auth.session() {
            Some(session) => {
                sql.push_str(
                    " AND ((owner_kind = 'session' AND owner_session_id = ?) OR library_visible = 1)",
                );
                binds.push(rusqlite::types::Value::Text(session.session_id.clone()));
            }
            None => sql.push_str(" AND 0"),
        }
    }
    let conn = state.db.lock();
    let scope = crate::access::AccessScope::load(&conn, auth)?;
    let restricted = scope.is_restricted();
    if restricted {
        sql.push_str(" ORDER BY created_at DESC, delivery_id ASC");
    } else {
        sql.push_str(" ORDER BY created_at DESC, delivery_id ASC LIMIT ? OFFSET ?");
        binds.push(rusqlite::types::Value::Integer(limit as i64 + 1));
        binds.push(rusqlite::types::Value::Integer(offset as i64));
    }
    let rows = {
        let mut statement = db::map_db("deliveries list prepare", conn.prepare(&sql))?;
        let mapped = statement
            .query_map(rusqlite::params_from_iter(binds), delivery_row_from_row)
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("deliveries list query", mapped)?
    };
    let (deliveries, has_more) = if restricted {
        let mut visible = Vec::new();
        for row in &rows {
            if let Some(summary) = visible_delivery_summary(&conn, auth, &scope, row)? {
                visible.push(summary);
            }
        }
        let start = (offset as usize).min(visible.len());
        let end = (start + limit as usize).min(visible.len());
        let has_more = end < visible.len();
        (visible[start..end].to_vec(), has_more)
    } else {
        let has_more = rows.len() > limit as usize;
        let deliveries = rows
            .iter()
            .take(limit as usize)
            .map(delivery_summary)
            .collect::<Result<Vec<_>, ApiError>>()?;
        (deliveries, has_more)
    };
    let next_cursor = if has_more {
        Some(encode_deliveries_cursor(
            state.library_id(),
            &json!({
                "v": 1,
                "o": offset + deliveries.len() as u64,
                "s": parsed.status.map(DeliveryStatus::as_str),
                "l": limit,
            }),
        ))
    } else {
        None
    };
    let result = DeliveriesListResult {
        deliveries,
        next_cursor,
        has_more,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

pub(crate) fn deliveries_get(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match deliveries_get_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn deliveries_get_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    params::check_known_keys(
        values,
        &["delivery_id", "include_manifest"],
        "deliveries.get params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let delivery_id_value = object.get("delivery_id").ok_or_else(|| {
        params::invalid_params("missing field `delivery_id`")
            .with_detail("field", "delivery_id")
            .with_detail("reason", "missing_field")
    })?;
    let delivery_id = params::require_string(delivery_id_value, "delivery_id", false)?;
    if let Some(value) = object.get("include_manifest")
        && !value.is_boolean()
    {
        return Err(deliveries_invalid(
            "include_manifest must be a boolean",
            "include_manifest",
            "invalid_type",
        ));
    }
    let parsed: DeliveriesGetParams = params::deserialize(values)?;
    let conn = state.db.lock();
    let Some(row) = load_delivery(&conn, delivery_id)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    if !delivery_visible(auth, &row) {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let scope = crate::access::AccessScope::load(&conn, auth)?;
    let Some(mut summary) = visible_delivery_summary(&conn, auth, &scope, &row)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    let manifest_json =
        if parsed.include_manifest.unwrap_or(false) && row.status == DeliveryStatus::Delivered {
            match &row.manifest_json {
                Some(raw) => {
                    let (filtered, changed) = filtered_manifest_json(&conn, &scope, raw)?;
                    if changed {
                        summary.manifest_sha256 = None;
                        summary.manifest_size_bytes = None;
                    }
                    Some(filtered)
                }
                None => None,
            }
        } else {
            None
        };
    let view = DeliveryView {
        delivery: summary,
        manifest_json,
    };
    serde_json::to_value(&view).map_err(|error| db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// Export job runner and publish/recovery flow
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DeliveryItemRow {
    index: u32,
    asset_id: String,
    version_id: String,
    bind_current: bool,
    selection_json: String,
    status: String,
    output_count: i64,
    output_bytes: i64,
    error_json: Option<String>,
}

fn load_delivery_items(
    conn: &Connection,
    delivery_id: &str,
) -> Result<Vec<DeliveryItemRow>, ApiError> {
    let mut statement = db::map_db(
        "delivery items prepare",
        conn.prepare(
            "SELECT item_index, asset_id, version_id, bind_current, selection_json,
                    status, output_count, output_bytes, error_json
             FROM export_delivery_items WHERE delivery_id = ?1
             ORDER BY item_index ASC",
        ),
    )?;
    let mapped = statement
        .query_map(params![delivery_id], |row| {
            Ok(DeliveryItemRow {
                index: row.get::<_, i64>(0)?.max(0) as u32,
                asset_id: row.get(1)?,
                version_id: row.get(2)?,
                bind_current: row.get::<_, i64>(3)? != 0,
                selection_json: row.get(4)?,
                status: row.get(5)?,
                output_count: row.get(6)?,
                output_bytes: row.get(7)?,
                error_json: row.get(8)?,
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("delivery items query", mapped)
}

#[derive(Clone, Copy)]
struct ExportProcessorBudget {
    base_elapsed_ms: u64,
    timeout_ms: u64,
    started_at: Instant,
    synthetic_elapsed_ms: u64,
    step_ms: Option<u64>,
}

impl ExportProcessorBudget {
    fn new(base_elapsed_ms: u64) -> Self {
        let timeout =
            fault::export_processor_timeout_override().unwrap_or(EXPORT_PROCESSOR_TIMEOUT);
        Self {
            base_elapsed_ms,
            timeout_ms: timeout.as_millis().min(u128::from(u64::MAX)) as u64,
            started_at: Instant::now(),
            synthetic_elapsed_ms: 0,
            step_ms: fault::export_processor_step_override(),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        let attempt_ms = if self.step_ms.is_some() {
            self.synthetic_elapsed_ms
        } else {
            self.started_at
                .elapsed()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64
        };
        self.base_elapsed_ms.saturating_add(attempt_ms)
    }

    fn timeout_error(&self, item: &DeliveryItemRow) -> ApiError {
        ApiError::new(ErrorCode::JobFailed, "export processor timed out")
            .with_detail("reason", "processor_timeout")
            .with_detail("item_index", item.index)
            .with_detail("asset_id", item.asset_id.clone())
            .with_detail("timeout_ms", self.timeout_ms)
    }

    fn check(&self, item: &DeliveryItemRow) -> Result<(), ApiError> {
        if self.elapsed_ms() >= self.timeout_ms {
            return Err(self.timeout_error(item));
        }
        Ok(())
    }

    fn delay_for_test(&mut self, item: &DeliveryItemRow) -> Result<(), ApiError> {
        if let Some(step_ms) = self.step_ms {
            self.synthetic_elapsed_ms = self.synthetic_elapsed_ms.saturating_add(step_ms);
        }
        let delay = fault::export_processor_delay();
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        self.check(item)
    }
}

struct ItemOutcome {
    result: ExportJobItemResult,
    manifest_item: Option<ExportManifestItem>,
}

fn failed_item(item: &DeliveryItemRow, error: ApiError) -> ItemOutcome {
    ItemOutcome {
        result: ExportJobItemResult {
            index: item.index,
            asset_id: item.asset_id.clone(),
            version_id: item.version_id.clone(),
            ok: false,
            status: ExportItemStatus::Failed,
            output_count: 0,
            output_bytes: 0,
            error: Some(error),
        },
        manifest_item: None,
    }
}

fn verification_error(item: &DeliveryItemRow, path: &str, field: &str) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        "export output verification failed",
    )
    .with_detail("reason", "output_verification_failed")
    .with_detail("item_index", item.index)
    .with_detail("asset_id", item.asset_id.clone())
    .with_detail("path", path)
    .with_detail("field", field)
}

fn write_candidate_file(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            db::internal_error("export candidate dir", format!("failed: {error}"))
        })?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options
        .open(path)
        .map_err(|error| db::internal_error("export candidate create", format!("{error}")))?;
    file.write_all(bytes)
        .map_err(|error| db::internal_error("export candidate write", format!("{error}")))?;
    file.sync_all()
        .map_err(|error| db::internal_error("export candidate sync", format!("{error}")))?;
    Ok(())
}

fn find_preview_file(
    files: &[PreviewFilePixels],
    role: FileRole,
    ordinal: u32,
) -> Option<&PreviewFilePixels> {
    files
        .iter()
        .find(|file| file.info.role == role && file.info.ordinal == ordinal)
}

#[allow(clippy::too_many_arguments)]
fn process_export_item_inner(
    state: &CoreState,
    job_id: &str,
    item: &DeliveryItemRow,
    mode: ExportMode,
    outputs_dir: &Path,
    output_index_start: u32,
    total_bytes_so_far: &mut u64,
    budget: &mut ExportProcessorBudget,
) -> Result<ItemOutcome, ApiError> {
    budget.check(item)?;
    budget.delay_for_test(item)?;
    let (version, asset_class, content_profile) = {
        let conn = state.db.lock();
        let asset = assets::load_asset(&conn, &item.asset_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        match asset.lifecycle {
            shiori_api::LifecycleState::Active => {}
            shiori_api::LifecycleState::Trashed => {
                return Err(ApiError::new(ErrorCode::Conflict, "asset is not active")
                    .with_detail("reason", "asset_not_active"));
            }
            shiori_api::LifecycleState::Purged => {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                    .with_detail("reason", "asset_purged"));
            }
        }
        if item.bind_current {
            match asset.current_version_id.as_deref() {
                Some(current) if current == item.version_id => {}
                Some(current) => {
                    return Err(assets::stale_version_error(&conn, &item.asset_id, current));
                }
                None => {
                    return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
                }
            }
        }
        let version = assets::load_version(&conn, &item.version_id)?
            .filter(|version| version.asset_id == item.asset_id)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        let class = assets::asset_class_for_version(&conn, &version)?;
        let profile = crate::content::load_profile_view(&conn, &version.version_id)?;
        (version, class, profile)
    };
    let package_mode = export_manifest::is_package_version(&version);

    let files = if version.frame_map.mode == shiori_api::FrameStructureMode::None {
        Vec::new()
    } else {
        preview::load_version_preview_files(state.library.root(), &version)?
    };
    let parts: VersionManifestParts = export_manifest::compute_version_parts(&version, &files)?;
    let mut outputs: Vec<ExportManifestOutput> = Vec::new();
    let mut item_output_bytes = 0u64;
    let mut next_output_index = output_index_start;
    let mut timed_frames_manifest: Option<ExportManifestTimedFrames> = None;
    let processor: shiori_api::ExportManifestProcessor = match mode {
        ExportMode::Frames => {
            let stored_selection: Value = serde_json::from_str(&item.selection_json)
                .map_err(|error| db::internal_error("selection decode", error))?;
            let resolved = ResolvedExportSelection::from_stored_json(&stored_selection)?;
            let selected: Vec<SelectedOutputFrame> =
                export_manifest::selected_output_frames(&resolved, &version)?;
            let total = selected.len() as u32;
            for (output_position, selection) in selected.iter().enumerate() {
                budget.check(item)?;
                if export_cancel_requested(state, job_id) {
                    return Err(jobs::job_cancelled_error(job_id));
                }
                let info = parts
                    .frames
                    .get(&selection.frame_key)
                    .ok_or_else(|| db::internal_error("frame lookup", "frame missing"))?;
                let file = find_preview_file(
                    &files,
                    info.selected.source_file,
                    info.selected.source_file_ordinal,
                )
                .ok_or_else(|| db::internal_error("file lookup", "source file missing"))?;
                let canvas = preview::render_frame_canvas(file, &info.selected)?;
                let png = processor::encode_rgba_png(
                    info.display_size.width,
                    info.display_size.height,
                    &canvas,
                )?;
                if png.len() as u64 > MAX_EXPORT_OUTPUT_FILE_BYTES {
                    return Err(ApiError::new(
                        ErrorCode::InvalidRequest,
                        "export output file exceeds 64 MiB limit",
                    )
                    .with_detail("field", "items")
                    .with_detail("reason", "output_file_too_large")
                    .with_detail("max_bytes", MAX_EXPORT_OUTPUT_FILE_BYTES));
                }
                let path =
                    export_manifest::frame_output_path(item.index, output_position as u32, total);
                let candidate_path = outputs_dir.join(&path);
                write_candidate_file(&candidate_path, &png)?;
                let disk_bytes = fs::read(&candidate_path).map_err(|error| {
                    db::internal_error("export candidate read", format!("{error}"))
                })?;
                if disk_bytes != png {
                    return Err(verification_error(item, &path, "sha256"));
                }
                let size_bytes = disk_bytes.len() as u64;
                let sha256 = sha256_hex(&disk_bytes);
                if export_manifest::verify_png_no_ancillary(&disk_bytes).is_err() {
                    return Err(verification_error(item, &path, "chunks"));
                }
                let decoded = media::decode_png_bytes(&disk_bytes)
                    .map_err(|_| verification_error(item, &path, "png_decode"))?;
                if decoded.width != info.display_size.width
                    || decoded.height != info.display_size.height
                {
                    return Err(verification_error(item, &path, "dimensions"));
                }
                let pixel_sha256 = sha256_hex(&decoded.rgba);
                if pixel_sha256 != info.pixel_sha256 {
                    return Err(verification_error(item, &path, "pixel_sha256"));
                }
                *total_bytes_so_far = total_bytes_so_far.saturating_add(size_bytes);
                if *total_bytes_so_far > MAX_EXPORT_TOTAL_BYTES {
                    return Err(ApiError::new(
                        ErrorCode::InvalidRequest,
                        "export total output bytes exceed limit",
                    )
                    .with_detail("field", "items")
                    .with_detail("reason", "export_total_bytes_limit_exceeded")
                    .with_detail("max_bytes", MAX_EXPORT_TOTAL_BYTES));
                }
                outputs.push(export_manifest::frame_output_entry(
                    next_output_index,
                    path,
                    size_bytes,
                    sha256,
                    ExportOutputSourceFile {
                        role: info.selected.source_file,
                        ordinal: info.selected.source_file_ordinal,
                    },
                    selection.frame_key.clone(),
                    selection.sequence.clone(),
                    selection.position,
                ));
                next_output_index = next_output_index.saturating_add(1);
                item_output_bytes = item_output_bytes.saturating_add(size_bytes);
            }
            export_manifest::frame_processor(resolved.manifest_params())
        }
        ExportMode::SourceFiles => {
            for (file_ref_index, file_ref) in version.file_refs.iter().enumerate() {
                budget.check(item)?;
                if export_cancel_requested(state, job_id) {
                    return Err(jobs::job_cancelled_error(job_id));
                }
                if file_ref.size_bytes > MAX_EXPORT_OUTPUT_FILE_BYTES {
                    return Err(ApiError::new(
                        ErrorCode::InvalidRequest,
                        "export output file exceeds 64 MiB limit",
                    )
                    .with_detail("field", "items")
                    .with_detail("reason", "output_file_too_large")
                    .with_detail("max_bytes", MAX_EXPORT_OUTPUT_FILE_BYTES));
                }
                let blob_path = blob::blob_path(state.library.root(), &file_ref.blob_sha256);
                let bytes = fs::read(&blob_path).map_err(|error| {
                    db::internal_error("export source blob read", format!("{error}"))
                })?;
                let size_bytes = bytes.len() as u64;
                let sha256 = sha256_hex(&bytes);
                let path = if package_mode {
                    let relative = file_ref
                        .relative_path
                        .clone()
                        .unwrap_or_else(|| file_ref.name.clone());
                    let path = export_manifest::package_output_path(item.index, &relative)?;
                    if outputs.iter().any(|existing| existing.path == path) {
                        return Err(ApiError::new(
                            ErrorCode::InvalidRequest,
                            "package export produced duplicate relative paths",
                        )
                        .with_detail("reason", "duplicate_package_path")
                        .with_detail("path", path));
                    }
                    path
                } else {
                    export_manifest::source_output_path(item.index, file_ref_index as u32)
                };
                if size_bytes != file_ref.size_bytes || sha256 != file_ref.blob_sha256 {
                    return Err(verification_error(item, &path, "sha256"));
                }
                let candidate_path = outputs_dir.join(&path);
                write_candidate_file(&candidate_path, &bytes)?;
                let disk_bytes = fs::read(&candidate_path).map_err(|error| {
                    db::internal_error("export candidate read", format!("{error}"))
                })?;
                if disk_bytes.len() as u64 != size_bytes || sha256_hex(&disk_bytes) != sha256 {
                    return Err(verification_error(item, &path, "sha256"));
                }
                *total_bytes_so_far = total_bytes_so_far.saturating_add(size_bytes);
                if *total_bytes_so_far > MAX_EXPORT_TOTAL_BYTES {
                    return Err(ApiError::new(
                        ErrorCode::InvalidRequest,
                        "export total output bytes exceed limit",
                    )
                    .with_detail("field", "items")
                    .with_detail("reason", "export_total_bytes_limit_exceeded")
                    .with_detail("max_bytes", MAX_EXPORT_TOTAL_BYTES));
                }
                outputs.push(export_manifest::source_output_entry(
                    next_output_index,
                    path,
                    size_bytes,
                    sha256,
                    ExportOutputSourceFile {
                        role: file_ref.role,
                        ordinal: file_ref.ordinal,
                    },
                ));
                next_output_index = next_output_index.saturating_add(1);
                item_output_bytes = item_output_bytes.saturating_add(size_bytes);
            }
            if package_mode {
                let mut processor = export_manifest::package_processor(json!({
                    "format": "package",
                    "mode": ExportMode::SourceFiles.as_str(),
                }));
                if let Some(profile) = &content_profile {
                    let tools: Vec<shiori_api::ExportToolRef> = profile
                        .profile
                        .tools
                        .iter()
                        .filter_map(|tool| {
                            tool.version
                                .as_ref()
                                .map(|version| shiori_api::ExportToolRef {
                                    id: tool.id.clone(),
                                    version: version.clone(),
                                })
                        })
                        .collect();
                    if !tools.is_empty() {
                        processor.tools = Some(tools);
                    }
                }
                processor
            } else {
                export_manifest::frame_processor(json!({
                    "format": ExportFormat::Png.as_str(),
                    "mode": ExportMode::SourceFiles.as_str(),
                }))
            }
        }
        ExportMode::TimedFrames => {
            let stored_selection: Value = serde_json::from_str(&item.selection_json)
                .map_err(|error| db::internal_error("selection decode", error))?;
            if stored_selection.get("scope").and_then(Value::as_str) != Some("timed") {
                return Err(db::internal_error(
                    "timed export selection",
                    "stored timed selection scope is invalid",
                ));
            }
            let timed_value = stored_selection.get("timed").cloned().ok_or_else(|| {
                db::internal_error("timed export selection", "stored timed spec is missing")
            })?;
            let spec: TimedSamplingSpec = serde_json::from_value(timed_value)
                .map_err(|error| db::internal_error("timed spec decode", error))?;
            let stored_plan_value = stored_selection.get("plan").cloned().ok_or_else(|| {
                db::internal_error("timed export selection", "stored timed plan is missing")
            })?;
            let stored_plan: TimedSamplingPlan = serde_json::from_value(stored_plan_value)
                .map_err(|error| db::internal_error("timed plan decode", error))?;
            let resolved = crate::timed::resolve_timed_track(
                state,
                &item.asset_id,
                &version,
                spec.track_id.as_deref(),
            )?;
            let plan = crate::timed::build_timed_sampling_plan(
                &version.version_id,
                &spec,
                &resolved.track,
                &resolved.tools,
            )?;
            let same_plan = stored_plan.track_id == plan.track_id
                && stored_plan.time_base == plan.time_base
                && stored_plan.start_ms == plan.start_ms
                && stored_plan.end_ms == plan.end_ms
                && stored_plan.target_count == plan.target_count
                && stored_plan.spec == plan.spec
                && stored_plan.targets == plan.targets;
            if !same_plan {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "timed sampling plan changed before export",
                )
                .with_detail("reason", "timed_plan_mismatch"));
            }
            let mapped =
                crate::timed::map_targets_to_frames(&plan, &resolved.track, &resolved.frames)?;
            let (blob_path, expected_blob_sha) = crate::timed::primary_blob_path(state, &version)?;
            let (actual_sha, _) = media::file_sha256(&blob_path).map_err(|error| {
                db::internal_error("export source blob hash", format!("{error}"))
            })?;
            if actual_sha != expected_blob_sha {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "source blob does not match the version reference",
                )
                .with_detail("reason", "source_blob_mismatch"));
            }
            struct TimedSlotOutput {
                path: String,
                size_bytes: u64,
                sha256: String,
                pixel_sha256: String,
                width: u32,
                height: u32,
            }
            let mut groups: std::collections::HashMap<u32, Vec<usize>> =
                std::collections::HashMap::new();
            for (slot, target) in mapped.iter().enumerate() {
                groups.entry(target.decode_index).or_default().push(slot);
            }
            let mut slot_outputs: Vec<Option<TimedSlotOutput>> =
                (0..mapped.len()).map(|_| None).collect();
            let temp_dir = state.library.root().join("tmp").join("content");
            let budget_ref: &ExportProcessorBudget = budget;
            let extracted = crate::timed::stream_frames_for_mapping(
                &blob_path,
                &resolved.track,
                &resolved.frames,
                &mapped,
                &resolved.tools,
                &temp_dir,
                || {
                    budget_ref.check(item)?;
                    if export_cancel_requested(state, job_id) {
                        return Err(jobs::job_cancelled_error(job_id));
                    }
                    Ok(())
                },
                |source| {
                    budget_ref.check(item)?;
                    if export_cancel_requested(state, job_id) {
                        return Err(jobs::job_cancelled_error(job_id));
                    }
                    let decode_index = source.frame.decode_index;
                    let slots = groups.get(&decode_index).ok_or_else(|| {
                        db::internal_error("timed export", "extracted source frame has no target")
                    })?;
                    let canvas = &source.pixels;
                    let png =
                        processor::encode_rgba_png(canvas.width, canvas.height, &canvas.rgba)?;
                    if png.len() as u64 > MAX_EXPORT_OUTPUT_FILE_BYTES {
                        return Err(ApiError::new(
                            ErrorCode::InvalidRequest,
                            "export output file exceeds 64 MiB limit",
                        )
                        .with_detail("field", "items")
                        .with_detail("reason", "output_file_too_large")
                        .with_detail("max_bytes", MAX_EXPORT_OUTPUT_FILE_BYTES));
                    }
                    for &slot in slots {
                        budget_ref.check(item)?;
                        if export_cancel_requested(state, job_id) {
                            return Err(jobs::job_cancelled_error(job_id));
                        }
                        let path = export_manifest::timed_output_path(item.index, slot as u32);
                        let candidate_path = outputs_dir.join(&path);
                        write_candidate_file(&candidate_path, &png)?;
                        let disk_bytes = fs::read(&candidate_path).map_err(|error| {
                            db::internal_error("export candidate read", format!("{error}"))
                        })?;
                        if disk_bytes != png {
                            return Err(verification_error(item, &path, "sha256"));
                        }
                        let size_bytes = disk_bytes.len() as u64;
                        let sha256 = sha256_hex(&disk_bytes);
                        if export_manifest::verify_png_no_ancillary(&disk_bytes).is_err() {
                            return Err(verification_error(item, &path, "chunks"));
                        }
                        let decoded = media::decode_png_bytes(&disk_bytes)
                            .map_err(|_| verification_error(item, &path, "png_decode"))?;
                        if decoded.width != canvas.width || decoded.height != canvas.height {
                            return Err(verification_error(item, &path, "dimensions"));
                        }
                        let pixel_sha256 = sha256_hex(&decoded.rgba);
                        if pixel_sha256 != source.pixel_sha256 {
                            return Err(verification_error(item, &path, "pixel_sha256"));
                        }
                        *total_bytes_so_far = total_bytes_so_far.saturating_add(size_bytes);
                        if *total_bytes_so_far > MAX_EXPORT_TOTAL_BYTES {
                            return Err(ApiError::new(
                                ErrorCode::InvalidRequest,
                                "export total output bytes exceed limit",
                            )
                            .with_detail("field", "items")
                            .with_detail("reason", "export_total_bytes_limit_exceeded")
                            .with_detail("max_bytes", MAX_EXPORT_TOTAL_BYTES));
                        }
                        slot_outputs[slot] = Some(TimedSlotOutput {
                            path,
                            size_bytes,
                            sha256,
                            pixel_sha256: source.pixel_sha256.clone(),
                            width: canvas.width,
                            height: canvas.height,
                        });
                    }
                    Ok(())
                },
            )?;
            crate::timed::update_media_frame_digests(
                state,
                &version.version_id,
                &resolved.track.track_id,
                &extracted,
            )?;
            let output_base = next_output_index;
            let mut timed_frames = Vec::with_capacity(mapped.len());
            for (slot, target) in mapped.iter().enumerate() {
                let Some(output) = slot_outputs[slot].take() else {
                    return Err(db::internal_error(
                        "timed export",
                        "extracted source frame is missing",
                    ));
                };
                let output_index = output_base.saturating_add(slot as u32);
                outputs.push(export_manifest::frame_output_entry(
                    output_index,
                    output.path.clone(),
                    output.size_bytes,
                    output.sha256,
                    ExportOutputSourceFile {
                        role: FileRole::Primary,
                        ordinal: 0,
                    },
                    target.frame_key.clone(),
                    None,
                    None,
                ));
                item_output_bytes = item_output_bytes.saturating_add(output.size_bytes);
                timed_frames.push(ExportManifestTimedFrame {
                    index: slot as u32,
                    frame_key: target.frame_key.clone(),
                    target_time: target.target_time,
                    target_time_ms: target.target_time_ms,
                    source_pts_ticks: target.source_pts_ticks,
                    source_pts_time_base: target.source_pts_time_base,
                    decode_index: target.decode_index,
                    source_frame_key: target.source_frame_key.clone(),
                    display_size: Size {
                        width: output.width,
                        height: output.height,
                    },
                    pixel_sha256: output.pixel_sha256,
                });
            }
            timed_frames_manifest = Some(ExportManifestTimedFrames {
                track_id: resolved.track.track_id.clone(),
                time_base: resolved.track.time_base,
                spec: plan.spec.clone(),
                plan: plan.clone(),
                frames: timed_frames,
            });
            let tools: Vec<ExportToolRef> = crate::timed::tool_refs_json(&resolved.tools);
            shiori_api::ExportManifestProcessor {
                id: crate::timed::TIMED_EXPORT_PROCESSOR_ID.to_string(),
                version: crate::timed::TIMED_EXPORT_PROCESSOR_VERSION.to_string(),
                params: json!({
                    "format": ExportFormat::Png.as_str(),
                    "mode": ExportMode::TimedFrames.as_str(),
                    "timed": plan.spec,
                }),
                tools: if tools.is_empty() { None } else { Some(tools) },
            }
        }
    };
    let source = export_manifest::manifest_source(&item.asset_id, &version, asset_class);
    let manifest_item = ExportManifestItem {
        index: item.index,
        source,
        source_files: parts.source_files,
        source_format: content_profile
            .as_ref()
            .map(|stored| shiori_api::ExportSourceFormat {
                format_id: stored.profile.format_id.clone(),
                format_version: stored.profile.format_version.clone(),
                subtype: stored.profile.subtype.clone(),
                parser_id: stored.profile.parser_id.clone(),
                parser_version: stored.profile.parser_version.clone(),
            }),
        frame_map: parts.frame_map,
        sequences: parts.sequences,
        processor,
        timed_frames: timed_frames_manifest,
        outputs: outputs.clone(),
    };
    budget.check(item)?;
    let result = ExportJobItemResult {
        index: item.index,
        asset_id: item.asset_id.clone(),
        version_id: item.version_id.clone(),
        ok: true,
        status: ExportItemStatus::Succeeded,
        output_count: outputs.len() as u32,
        output_bytes: item_output_bytes,
        error: None,
    };
    Ok(ItemOutcome {
        result,
        manifest_item: Some(manifest_item),
    })
}

#[allow(clippy::too_many_arguments)]
fn process_export_item(
    state: &CoreState,
    job_id: &str,
    item: &DeliveryItemRow,
    mode: ExportMode,
    outputs_dir: &Path,
    output_index_start: u32,
    total_bytes_so_far: &mut u64,
    budget: &mut ExportProcessorBudget,
) -> Result<ItemOutcome, ApiError> {
    match process_export_item_inner(
        state,
        job_id,
        item,
        mode,
        outputs_dir,
        output_index_start,
        total_bytes_so_far,
        budget,
    ) {
        Ok(outcome) => Ok(outcome),
        Err(error) if error.code == ErrorCode::Internal => Err(error),
        Err(error)
            if error.details.get("reason").and_then(Value::as_str) == Some("job_cancelled") =>
        {
            Err(error)
        }
        Err(error) => Ok(failed_item(item, error)),
    }
}

fn derived_export_job_dir(library_root: &Path, job_id: &str) -> PathBuf {
    library_root
        .join("derived")
        .join("jobs")
        .join("export")
        .join(job_id)
}

fn cleanup_own_staging(target_path: &Path, delivery_id: &str) {
    if fs::symlink_metadata(target_path).is_ok() {
        return;
    }
    let Some(parent) = target_path.parent() else {
        return;
    };
    let staging = parent.join(format!("{STAGING_PREFIX}{delivery_id}.tmp"));
    if let Ok(meta) = fs::symlink_metadata(&staging) {
        if meta.is_dir() && !meta.file_type().is_symlink() {
            let _ = fs::remove_dir_all(&staging);
        } else {
            let _ = fs::remove_file(&staging);
        }
    }
}

fn cleanup_working_dirs(state: &CoreState, job_id: &str, delivery: &DeliveryRow) {
    let _ = fs::remove_dir_all(derived_export_job_dir(state.library.root(), job_id));
    cleanup_own_staging(Path::new(&delivery.target_path), &delivery.delivery_id);
}

fn safe_manifest_relative(path: &str) -> Option<PathBuf> {
    if path.is_empty() || path.starts_with('/') {
        return None;
    }
    let mut output = PathBuf::new();
    for segment in path.split('/') {
        if fsutil::portable_segment_invalid(segment) || fsutil::reserved_shiori_prefix(segment) {
            return None;
        }
        output.push(segment);
    }
    Some(output)
}

fn verify_published_target(
    target: &Path,
    manifest_json: &str,
    manifest_sha256: &str,
) -> Result<ExportManifest, ()> {
    let meta = fs::symlink_metadata(target).map_err(|_| ())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(());
    }
    let manifest_path = target.join("manifest.json");
    let manifest_meta = fs::symlink_metadata(&manifest_path).map_err(|_| ())?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err(());
    }
    let bytes = fs::read(&manifest_path).map_err(|_| ())?;
    if sha256_hex(&bytes) != manifest_sha256 || bytes != manifest_json.as_bytes() {
        return Err(());
    }
    let manifest: ExportManifest = serde_json::from_slice(&bytes).map_err(|_| ())?;
    if manifest.schema != EXPORT_MANIFEST_SCHEMA {
        return Err(());
    }
    for item in &manifest.items {
        for output in &item.outputs {
            let relative = safe_manifest_relative(&output.path).ok_or(())?;
            let path = target.join(relative);
            let meta = fs::symlink_metadata(&path).map_err(|_| ())?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(());
            }
            if meta.len() != output.size_bytes {
                return Err(());
            }
            let (sha, size) = media::file_sha256(&path).map_err(|_| ())?;
            if size != output.size_bytes || sha != output.sha256 {
                return Err(());
            }
        }
    }
    Ok(manifest)
}

fn results_from_delivery_rows(
    rows: &[DeliveryItemRow],
    fallback_error: &ApiError,
) -> Vec<ExportJobItemResult> {
    rows.iter()
        .map(|row| {
            let ok = row.status == "succeeded";
            let error = if ok {
                None
            } else {
                Some(
                    row.error_json
                        .as_deref()
                        .and_then(|text| serde_json::from_str::<ApiError>(text).ok())
                        .unwrap_or_else(|| fallback_error.clone()),
                )
            };
            ExportJobItemResult {
                index: row.index,
                asset_id: row.asset_id.clone(),
                version_id: row.version_id.clone(),
                ok,
                status: if ok {
                    ExportItemStatus::Succeeded
                } else {
                    ExportItemStatus::Failed
                },
                output_count: if ok {
                    row.output_count.max(0) as u32
                } else {
                    0
                },
                output_bytes: if ok {
                    row.output_bytes.max(0) as u64
                } else {
                    0
                },
                error,
            }
        })
        .collect()
}

struct WorkerAuditOwner {
    principal_kind: Option<String>,
    principal_id: Option<String>,
    session_id: Option<String>,
    adapter: Option<String>,
}

impl WorkerAuditOwner {
    fn event_actor(&self) -> Value {
        json!({
            "principal_kind": self.principal_kind,
            "principal_id": self.principal_id,
            "session_id": self.session_id,
            "adapter": self.adapter,
        })
    }
}

fn load_worker_owner(
    conn: &Connection,
    delivery: &DeliveryRow,
) -> Result<WorkerAuditOwner, ApiError> {
    if delivery.owner_kind == "session"
        && let Some(session_id) = &delivery.owner_session_id
    {
        if let Some(row) = sessions::find_session_by_id(conn, session_id)? {
            let principal_kind = match row.principal.kind {
                shiori_api::PrincipalKind::Ai => "ai",
                shiori_api::PrincipalKind::Human => "human",
            };
            return Ok(WorkerAuditOwner {
                principal_kind: Some(principal_kind.to_string()),
                principal_id: Some(row.principal.id.clone()),
                session_id: Some(row.session_id.clone()),
                adapter: Some(row.adapter.clone()),
            });
        }
        return Ok(WorkerAuditOwner {
            principal_kind: Some("ai".to_string()),
            principal_id: Some("unknown".to_string()),
            session_id: Some(session_id.clone()),
            adapter: None,
        });
    }
    Ok(WorkerAuditOwner {
        principal_kind: Some("human".to_string()),
        principal_id: Some(sessions::ADMIN_PRINCIPAL_ID.to_string()),
        session_id: None,
        adapter: Some("admin".to_string()),
    })
}

#[allow(clippy::too_many_arguments)]
fn worker_audit_record<'a>(
    owner: &'a WorkerAuditOwner,
    at: &'a str,
    job_id: &'a str,
    command: &'a str,
    resource: &'a str,
    result: &'a str,
    error_code: Option<&'a str>,
    detail: Value,
) -> store::AuditRecord<'a> {
    store::AuditRecord {
        at,
        principal_kind: owner.principal_kind.as_deref(),
        principal_id: owner.principal_id.as_deref(),
        session_id: owner.session_id.as_deref(),
        adapter: owner.adapter.as_deref(),
        request_id: Some(job_id),
        command,
        resource: Some(resource),
        result,
        error_code,
        detail,
    }
}

fn mark_job_items_results(
    conn: &Connection,
    job_id: &str,
    results: &[ExportJobItemResult],
    fallback_error: &ApiError,
    now_text: &str,
) -> Result<(), ApiError> {
    for result in results {
        let value = serde_json::to_value(result)
            .map_err(|error| db::internal_error("job item result encode", error))?;
        if result.ok {
            jobs::mark_item_succeeded(
                conn,
                job_id,
                result.index,
                Some(&result.asset_id),
                &value,
                now_text,
            )?;
        } else {
            jobs::mark_item_failed(conn, job_id, result.index, &value, now_text)?;
        }
    }
    let pending = jobs::pending_job_items(conn, job_id)?;
    if !pending.is_empty() {
        let fallback_value = serde_json::to_value(ApiError::new(
            ErrorCode::JobFailed,
            fallback_error.message.clone(),
        ))
        .unwrap_or_else(|_| json!({ "code": "job_failed" }));
        for (index, _, _) in pending {
            jobs::mark_item_failed(conn, job_id, index, &fallback_value, now_text)?;
        }
    }
    Ok(())
}

fn save_manifest_window(
    conn: &Connection,
    delivery: &DeliveryRow,
    manifest_sha256: &str,
    manifest_size_bytes: u64,
    manifest_json: &str,
    results: &[ExportJobItemResult],
    now_text: &str,
) -> Result<(), ApiError> {
    db::map_db(
        "export manifest window update",
        conn.execute(
            "UPDATE export_deliveries
             SET status = 'running', started_at = COALESCE(started_at, ?1),
                 manifest_schema = ?2, manifest_sha256 = ?3, manifest_size_bytes = ?4,
                 manifest_json = ?5
             WHERE delivery_id = ?6 AND status IN ('queued', 'running')",
            params![
                now_text,
                EXPORT_MANIFEST_SCHEMA,
                manifest_sha256,
                manifest_size_bytes as i64,
                manifest_json,
                delivery.delivery_id,
            ],
        ),
    )?;
    for result in results {
        let error_json = match &result.error {
            Some(error) => Some(
                serde_json::to_string(error)
                    .map_err(|err| db::internal_error("item error encode", err))?,
            ),
            None => None,
        };
        db::map_db(
            "export delivery item window update",
            conn.execute(
                "UPDATE export_delivery_items
                 SET status = ?1, output_count = ?2, output_bytes = ?3, error_json = ?4
                 WHERE delivery_id = ?5 AND item_index = ?6",
                params![
                    if result.ok { "succeeded" } else { "failed" },
                    result.output_count as i64,
                    result.output_bytes as i64,
                    error_json,
                    delivery.delivery_id,
                    result.index as i64,
                ],
            ),
        )?;
    }
    Ok(())
}

fn finalize_export_cancelled(
    state: &CoreState,
    job: &ClaimedJob,
    delivery: &DeliveryRow,
    results: Vec<ExportJobItemResult>,
    cancel_error: &ApiError,
) -> Result<(), ApiError> {
    let success_count = results.iter().filter(|item| item.ok).count() as u32;
    let failure_count = results.iter().filter(|item| !item.ok).count() as u32;
    let result = ExportJobResult {
        delivery_id: delivery.delivery_id.clone(),
        target_path: delivery.target_path.clone(),
        manifest_sha256: String::new(),
        manifest_size_bytes: 0,
        items: results.clone(),
        success_count,
        failure_count,
        aborted: true,
    };
    let result_value = serde_json::to_value(JobResult::ExportAssets(result))
        .map_err(|error| db::internal_error("job result encode", error))?;
    let error_json = serde_json::to_string(cancel_error)
        .map_err(|error| db::internal_error("job error encode", error))?;
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let owner = load_worker_owner(&tx, delivery)?;
    db::map_db(
        "export delivery cancel update",
        tx.execute(
            "UPDATE export_deliveries
             SET status = 'failed', failed_at = ?1, error_json = ?2,
                 manifest_schema = NULL, manifest_sha256 = NULL, manifest_size_bytes = NULL,
                 manifest_json = NULL, output_count = 0, total_bytes = 0,
                 started_at = COALESCE(started_at, ?1)
             WHERE delivery_id = ?3",
            params![now_text, error_json, delivery.delivery_id],
        ),
    )?;
    db::map_db(
        "export delivery items cancel reset",
        tx.execute(
            "UPDATE export_delivery_items
             SET status = 'failed', output_count = 0, output_bytes = 0, error_json = ?1
             WHERE delivery_id = ?2",
            params![error_json, delivery.delivery_id],
        ),
    )?;
    mark_job_items_results(&tx, &job.job_id, &results, cancel_error, &now_text)?;
    let resource = format!("delivery:{}", delivery.delivery_id);
    store::insert_audit(
        &tx,
        &worker_audit_record(
            &owner,
            &now_text,
            &job.job_id,
            "assets.export.publish",
            &resource,
            "error",
            Some(cancel_error.code.as_str()),
            json!({
                "delivery_id": delivery.delivery_id,
                "job_id": job.job_id,
                "target_path": delivery.target_path,
                "reason": "job_cancelled",
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_event(
        &tx,
        "export.failed",
        &now_text,
        &json!({
            "delivery_id": delivery.delivery_id,
            "job_id": job.job_id,
            "target_path": delivery.target_path,
            "reason": "job_cancelled",
            "actor": owner.event_actor(),
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    jobs::mark_job_cancelled(&tx, &job.job_id, Some(&result_value), &now_text)?;
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn export_cancel_requested(state: &CoreState, job_id: &str) -> bool {
    jobs::is_cancel_requested(state, job_id)
}

fn finalize_export_cancellation(
    state: &CoreState,
    job: &ClaimedJob,
    delivery: &DeliveryRow,
    rows: &[DeliveryItemRow],
) -> Result<(), ApiError> {
    let cancel_error = jobs::job_failed_error(&job.job_id, "job_cancelled");
    let results = results_from_delivery_rows(rows, &cancel_error);
    cleanup_working_dirs(state, &job.job_id, delivery);
    finalize_export_cancelled(state, job, delivery, results, &cancel_error)
}

fn finalize_export_failure(
    state: &CoreState,
    job: &ClaimedJob,
    delivery: &DeliveryRow,
    reason: &str,
    results: Vec<ExportJobItemResult>,
    fallback_error: &ApiError,
) -> Result<(), ApiError> {
    let job_error = jobs::job_failed_error(&job.job_id, reason);
    let success_count = results.iter().filter(|item| item.ok).count() as u32;
    let failure_count = results.iter().filter(|item| !item.ok).count() as u32;
    let result = ExportJobResult {
        delivery_id: delivery.delivery_id.clone(),
        target_path: delivery.target_path.clone(),
        manifest_sha256: String::new(),
        manifest_size_bytes: 0,
        items: results.clone(),
        success_count,
        failure_count,
        aborted: true,
    };
    let result_value = serde_json::to_value(JobResult::ExportAssets(result))
        .map_err(|error| db::internal_error("job result encode", error))?;
    let error_json = serde_json::to_string(&job_error)
        .map_err(|error| db::internal_error("job error encode", error))?;
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let owner = load_worker_owner(&tx, delivery)?;
    db::map_db(
        "export delivery failure update",
        tx.execute(
            "UPDATE export_deliveries
             SET status = 'failed', failed_at = ?1, error_json = ?2,
                 manifest_schema = NULL, manifest_sha256 = NULL, manifest_size_bytes = NULL,
                 manifest_json = NULL, output_count = 0, total_bytes = 0,
                 started_at = COALESCE(started_at, ?1)
             WHERE delivery_id = ?3",
            params![now_text, error_json, delivery.delivery_id],
        ),
    )?;
    db::map_db(
        "export delivery items failure reset",
        tx.execute(
            "UPDATE export_delivery_items
             SET status = 'failed', output_count = 0, output_bytes = 0, error_json = ?1
             WHERE delivery_id = ?2",
            params![error_json, delivery.delivery_id],
        ),
    )?;
    for result in &results {
        let item_error_json = match &result.error {
            Some(error) => Some(
                serde_json::to_string(error)
                    .map_err(|err| db::internal_error("item error encode", err))?,
            ),
            None => None,
        };
        db::map_db(
            "export delivery item failure update",
            tx.execute(
                "UPDATE export_delivery_items
                 SET status = ?1, output_count = ?2, output_bytes = ?3, error_json = ?4
                 WHERE delivery_id = ?5 AND item_index = ?6",
                params![
                    if result.ok { "succeeded" } else { "failed" },
                    if result.ok {
                        result.output_count as i64
                    } else {
                        0
                    },
                    if result.ok {
                        result.output_bytes as i64
                    } else {
                        0
                    },
                    item_error_json,
                    delivery.delivery_id,
                    result.index as i64,
                ],
            ),
        )?;
    }
    mark_job_items_results(&tx, &job.job_id, &results, fallback_error, &now_text)?;
    let resource = format!("delivery:{}", delivery.delivery_id);
    store::insert_audit(
        &tx,
        &worker_audit_record(
            &owner,
            &now_text,
            &job.job_id,
            "assets.export.publish",
            &resource,
            "error",
            Some(job_error.code.as_str()),
            json!({
                "delivery_id": delivery.delivery_id,
                "job_id": job.job_id,
                "target_path": delivery.target_path,
                "reason": reason,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_event(
        &tx,
        "export.failed",
        &now_text,
        &json!({
            "delivery_id": delivery.delivery_id,
            "job_id": job.job_id,
            "target_path": delivery.target_path,
            "reason": reason,
            "actor": owner.event_actor(),
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    jobs::finish_job(
        &tx,
        &job.job_id,
        Some(&result_value),
        Some(&job_error),
        &now_text,
    )?;
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finalize_export_delivered(
    state: &CoreState,
    job: &ClaimedJob,
    delivery: &DeliveryRow,
    manifest: &ExportManifest,
    manifest_sha256: &str,
    manifest_size_bytes: u64,
    manifest_json: &str,
    results: &[ExportJobItemResult],
) -> Result<(), ApiError> {
    let total_outputs: u64 = manifest
        .items
        .iter()
        .map(|item| item.outputs.len() as u64)
        .sum();
    let total_bytes: u64 = manifest
        .items
        .iter()
        .flat_map(|item| item.outputs.iter())
        .map(|output| output.size_bytes)
        .sum();
    let success_count = results.iter().filter(|item| item.ok).count() as u32;
    let failure_count = results.iter().filter(|item| !item.ok).count() as u32;
    let result = ExportJobResult {
        delivery_id: delivery.delivery_id.clone(),
        target_path: delivery.target_path.clone(),
        manifest_sha256: manifest_sha256.to_string(),
        manifest_size_bytes,
        items: results.to_vec(),
        success_count,
        failure_count,
        aborted: false,
    };
    let result_value = serde_json::to_value(JobResult::ExportAssets(result))
        .map_err(|error| db::internal_error("job result encode", error))?;
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let owner = load_worker_owner(&tx, delivery)?;
    db::map_db(
        "export delivery delivered update",
        tx.execute(
            "UPDATE export_deliveries
             SET status = 'delivered', delivered_at = ?1,
                 manifest_schema = ?2, manifest_sha256 = ?3, manifest_size_bytes = ?4,
                 manifest_json = ?5, output_count = ?6, total_bytes = ?7, error_json = NULL,
                 started_at = COALESCE(started_at, ?1)
             WHERE delivery_id = ?8",
            params![
                now_text,
                EXPORT_MANIFEST_SCHEMA,
                manifest_sha256,
                manifest_size_bytes as i64,
                manifest_json,
                total_outputs as i64,
                total_bytes as i64,
                delivery.delivery_id,
            ],
        ),
    )?;
    for result in results {
        let error_json = match &result.error {
            Some(error) => Some(
                serde_json::to_string(error)
                    .map_err(|err| db::internal_error("item error encode", err))?,
            ),
            None => None,
        };
        db::map_db(
            "export delivery item delivered update",
            tx.execute(
                "UPDATE export_delivery_items
                 SET status = ?1, output_count = ?2, output_bytes = ?3, error_json = ?4
                 WHERE delivery_id = ?5 AND item_index = ?6",
                params![
                    if result.ok { "succeeded" } else { "failed" },
                    result.output_count as i64,
                    result.output_bytes as i64,
                    error_json,
                    delivery.delivery_id,
                    result.index as i64,
                ],
            ),
        )?;
    }
    let fallback = ApiError::new(ErrorCode::Internal, "delivery item result missing");
    mark_job_items_results(&tx, &job.job_id, results, &fallback, &now_text)?;
    let resource = format!("delivery:{}", delivery.delivery_id);
    store::insert_audit(
        &tx,
        &worker_audit_record(
            &owner,
            &now_text,
            &job.job_id,
            "assets.export.publish",
            &resource,
            "ok",
            None,
            json!({
                "delivery_id": delivery.delivery_id,
                "job_id": job.job_id,
                "target_path": delivery.target_path,
                "manifest_sha256": manifest_sha256,
                "manifest_size_bytes": manifest_size_bytes,
                "output_count": total_outputs,
                "total_bytes": total_bytes,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_event(
        &tx,
        "export.delivered",
        &now_text,
        &json!({
            "delivery_id": delivery.delivery_id,
            "job_id": job.job_id,
            "target_path": delivery.target_path,
            "manifest_sha256": manifest_sha256,
            "manifest_size_bytes": manifest_size_bytes,
            "item_count": delivery.item_count.max(0) as u64,
            "output_count": total_outputs,
            "total_bytes": total_bytes,
            "actor": owner.event_actor(),
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    jobs::finish_job(&tx, &job.job_id, Some(&result_value), None, &now_text)?;
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn handle_recovery(
    state: &CoreState,
    job: &ClaimedJob,
    delivery: &DeliveryRow,
) -> Result<Option<Value>, ApiError> {
    let target = PathBuf::from(&delivery.target_path);
    match fs::symlink_metadata(&target) {
        Ok(_) => {}
        Err(_) => return Ok(None),
    }
    let has_window = delivery.status == DeliveryStatus::Running
        && delivery.manifest_schema.is_some()
        && delivery.manifest_sha256.is_some()
        && delivery.manifest_json.is_some();
    if !has_window {
        return Ok(None);
    }
    let manifest_sha256 = delivery.manifest_sha256.clone().unwrap_or_default();
    let manifest_json = delivery.manifest_json.clone().unwrap_or_default();
    let rows = {
        let conn = state.db.lock();
        load_delivery_items(&conn, &delivery.delivery_id)?
    };
    let fallback = ApiError::new(ErrorCode::Internal, "delivery item result missing");
    let results = results_from_delivery_rows(&rows, &fallback);
    let derived_dir = derived_export_job_dir(state.library.root(), &job.job_id);
    match verify_published_target(&target, &manifest_json, &manifest_sha256) {
        Ok(manifest) => {
            let manifest_size_bytes = delivery
                .manifest_size_bytes
                .map(|value| value.max(0) as u64)
                .unwrap_or(manifest_json.len() as u64);
            let _ = fs::remove_dir_all(&derived_dir);
            finalize_export_delivered(
                state,
                job,
                delivery,
                &manifest,
                &manifest_sha256,
                manifest_size_bytes,
                &manifest_json,
                &results,
            )?;
            Ok(Some(Value::Null))
        }
        Err(()) => {
            let _ = fs::remove_dir_all(&derived_dir);
            finalize_export_failure(state, job, delivery, "target_mismatch", results, &fallback)?;
            Ok(Some(Value::Null))
        }
    }
}

fn sync_dir(path: &Path) {
    #[cfg(unix)]
    {
        if let Ok(dir) = File::open(path) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn sync_tree_dirs(root: &Path) {
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            if let Ok(file_type) = entry.file_type()
                && file_type.is_dir()
                && !file_type.is_symlink()
            {
                sync_tree_dirs(&entry.path());
            }
        }
    }
    sync_dir(root);
}

fn write_staging_file(staging_root: &Path, relative: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    let path = staging_root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            db::internal_error("export staging dir", format!("failed: {error}"))
        })?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options
        .open(&path)
        .map_err(|error| db::internal_error("export staging create", format!("{error}")))?;
    file.write_all(bytes)
        .map_err(|error| db::internal_error("export staging write", format!("{error}")))?;
    file.sync_all()
        .map_err(|error| db::internal_error("export staging sync", format!("{error}")))?;
    Ok(())
}

fn missing_candidate_error(
    item: &ExportManifestItem,
    path: &str,
    error: &std::io::Error,
) -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        format!("export candidate missing: {error}"),
    )
    .with_detail("reason", "output_verification_failed")
    .with_detail("item_index", item.index)
    .with_detail("asset_id", item.source.asset_id.clone())
    .with_detail("path", path)
    .with_detail("field", "exists")
}

fn encode_verification_failures(failures: &[ApiError]) -> Value {
    Value::Array(
        failures
            .iter()
            .map(|failure| {
                json!({
                    "code": failure.code.as_str(),
                    "message": failure.message,
                    "retryable": failure.retryable,
                    "details": failure.details,
                })
            })
            .collect(),
    )
}

fn aggregate_verification_failures(failures: Vec<ApiError>) -> ApiError {
    let retryable = failures
        .iter()
        .any(|failure| failure.code == ErrorCode::Internal);
    let code = if retryable {
        ErrorCode::Internal
    } else {
        ErrorCode::InvalidRequest
    };
    let mut error = ApiError::new(code, "export output verification failed");
    if let Some(first) = failures.first() {
        error.details = first.details.clone();
    }
    error.details.insert(
        "reason".to_string(),
        Value::String("output_verification_failed".to_string()),
    );
    error.details.insert(
        "failures".to_string(),
        encode_verification_failures(&failures),
    );
    error
}

fn stage_export_dir(
    staging: &Path,
    outputs_dir: &Path,
    manifest: &ExportManifest,
    manifest_bytes: &[u8],
    manifest_sha256: &str,
) -> Result<(), ApiError> {
    let mut failures: Vec<ApiError> = Vec::new();
    'items: for item in &manifest.items {
        for output in &item.outputs {
            let Some(relative) = safe_manifest_relative(&output.path) else {
                failures.push(verification_error_from_output(
                    item.index,
                    &item.source.asset_id,
                    &output.path,
                    "path",
                ));
                continue 'items;
            };
            let candidate = outputs_dir.join(&relative);
            let meta = match fs::symlink_metadata(&candidate) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    failures.push(missing_candidate_error(item, &output.path, &error));
                    continue 'items;
                }
                Err(error) => {
                    return Err(db::internal_error(
                        "export candidate inspect",
                        format!("{error}"),
                    ));
                }
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                failures.push(verification_error_from_output(
                    item.index,
                    &item.source.asset_id,
                    &output.path,
                    "file_type",
                ));
                continue 'items;
            }
            let bytes = match fs::read(&candidate) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    failures.push(missing_candidate_error(item, &output.path, &error));
                    continue 'items;
                }
                Err(error) => {
                    return Err(db::internal_error(
                        "export candidate read",
                        format!("{error}"),
                    ));
                }
            };
            if bytes.len() as u64 != output.size_bytes || sha256_hex(&bytes) != output.sha256 {
                failures.push(verification_error_from_output(
                    item.index,
                    &item.source.asset_id,
                    &output.path,
                    "sha256",
                ));
                continue 'items;
            }
            write_staging_file(staging, &relative, &bytes)?;
            let written = fs::read(staging.join(&relative))
                .map_err(|error| db::internal_error("export staging read", format!("{error}")))?;
            if written.len() as u64 != output.size_bytes || sha256_hex(&written) != output.sha256 {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "export staging verification failed",
                ));
            }
        }
    }
    if !failures.is_empty() {
        return Err(aggregate_verification_failures(failures));
    }
    let manifest_relative = Path::new("manifest.json");
    write_staging_file(staging, manifest_relative, manifest_bytes)?;
    let written_manifest = fs::read(staging.join(manifest_relative))
        .map_err(|error| db::internal_error("manifest read back", format!("{error}")))?;
    if written_manifest != manifest_bytes || sha256_hex(&written_manifest) != manifest_sha256 {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "export manifest read-back verification failed",
        ));
    }
    sync_tree_dirs(staging);
    if let Some(parent) = staging.parent() {
        sync_dir(parent);
    }
    Ok(())
}

fn verification_error_from_output(
    item_index: u32,
    asset_id: &str,
    path: &str,
    field: &str,
) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        "export output verification failed",
    )
    .with_detail("reason", "output_verification_failed")
    .with_detail("item_index", item_index)
    .with_detail("asset_id", asset_id)
    .with_detail("path", path)
    .with_detail("field", field)
}

fn normalize_verification_failure(error: &ApiError) -> Option<(u32, ApiError)> {
    if error.details.get("reason").and_then(Value::as_str) != Some("output_verification_failed") {
        return None;
    }
    let item_index = error
        .details
        .get("item_index")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())?;
    let mut item_error = ApiError::new(
        ErrorCode::InvalidRequest,
        "export output verification failed",
    );
    item_error.details = error.details.clone();
    item_error.details.insert(
        "reason".to_string(),
        Value::String("output_verification_failed".to_string()),
    );
    Some((item_index, item_error))
}

fn verification_failures_from_error(error: &ApiError) -> Vec<(u32, ApiError)> {
    if let Some(entries) = error.details.get("failures").and_then(Value::as_array) {
        let mut failures = Vec::new();
        for entry in entries {
            if let Ok(item_error) = serde_json::from_value::<ApiError>(entry.clone())
                && let Some(normalized) = normalize_verification_failure(&item_error)
            {
                failures.push(normalized);
            }
        }
        return failures;
    }
    normalize_verification_failure(error).into_iter().collect()
}

fn apply_verification_failure_to_results(
    results: &mut [ExportJobItemResult],
    error: &ApiError,
) -> bool {
    let failures = verification_failures_from_error(error);
    let mut applied = false;
    for (item_index, item_error) in failures {
        let Some(result) = results.iter_mut().find(|result| result.index == item_index) else {
            continue;
        };
        if !result.ok {
            continue;
        }
        result.ok = false;
        result.status = ExportItemStatus::Failed;
        result.output_count = 0;
        result.output_bytes = 0;
        result.error = Some(item_error);
        applied = true;
    }
    applied
}

fn publish_precheck_reason(
    state: &CoreState,
    delivery: &DeliveryRow,
) -> Result<Option<String>, ApiError> {
    let now = now_epoch();
    {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::for_delivery_owner(
            &conn,
            &delivery.owner_kind,
            delivery.owner_session_id.as_deref(),
        )?;
        if scope.is_restricted() {
            let items = load_delivery_items(&conn, &delivery.delivery_id)?;
            for item in &items {
                if !scope.can_read_asset_by_id(&conn, &item.asset_id)? {
                    return Ok(Some("asset_out_of_scope".to_string()));
                }
            }
        }
    }
    if delivery.owner_kind == "session" {
        let conn = state.db.lock();
        let Some(session_id) = delivery.owner_session_id.as_deref() else {
            return Ok(Some("session_revoked".to_string()));
        };
        let Some(row) = sessions::find_session_by_id(&conn, session_id)? else {
            return Ok(Some("session_revoked".to_string()));
        };
        if row.revoked_at.is_some() {
            return Ok(Some("session_revoked".to_string()));
        }
        if row.is_expired_at(now) {
            return Ok(Some("session_expired".to_string()));
        }
    }
    let target = Path::new(&delivery.target_path);
    if !target.is_absolute() {
        return Ok(Some("target_changed".to_string()));
    }
    match fs::symlink_metadata(target) {
        Ok(_) => return Ok(Some("target_exists".to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Ok(Some("target_changed".to_string())),
    }
    let Some(parent) = target.parent() else {
        return Ok(Some("target_changed".to_string()));
    };
    let Ok(parent_canonical) = fs::canonicalize(parent) else {
        return Ok(Some("target_changed".to_string()));
    };
    if !parent_canonical.is_dir() {
        return Ok(Some("target_changed".to_string()));
    }
    let Some(name) = target.file_name() else {
        return Ok(Some("target_changed".to_string()));
    };
    let canonical_target = parent_canonical.join(name);
    if canonical_target != target {
        return Ok(Some("target_changed".to_string()));
    }
    let library_canonical = fs::canonicalize(state.library.root())
        .unwrap_or_else(|_| state.library.root().to_path_buf());
    let runtime_canonical =
        fs::canonicalize(&state.runtime_dir).unwrap_or_else(|_| state.runtime_dir.clone());
    let overlaps = |forbidden: &Path| {
        canonical_target == forbidden
            || canonical_target.starts_with(forbidden)
            || forbidden.starts_with(&canonical_target)
    };
    if overlaps(&library_canonical) || overlaps(&runtime_canonical) {
        return Ok(Some("target_not_allowed".to_string()));
    }
    Ok(None)
}

fn recheck_assets_before_publish(
    state: &CoreState,
    delivery: &DeliveryRow,
    rows: &[DeliveryItemRow],
    results: &[ExportJobItemResult],
) -> Result<Option<Vec<ExportJobItemResult>>, ApiError> {
    let mut updated = results.to_vec();
    let mut changed = false;
    let conn = state.db.lock();
    let scope = crate::access::AccessScope::for_delivery_owner(
        &conn,
        &delivery.owner_kind,
        delivery.owner_session_id.as_deref(),
    )?;
    for row in rows {
        let Some(position) = updated.iter().position(|result| result.index == row.index) else {
            continue;
        };
        if !updated[position].ok {
            continue;
        }
        let error = match assets::load_asset(&conn, &row.asset_id)? {
            None => Some(ApiError::new(ErrorCode::NotFound, "resource not found")),
            Some(asset) if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) => Some(
                ApiError::new(ErrorCode::NotFound, "resource not found")
                    .with_detail("reason", "asset_out_of_scope"),
            ),
            Some(asset) => match asset.lifecycle {
                shiori_api::LifecycleState::Active => {
                    if row.bind_current
                        && asset.current_version_id.as_deref() != Some(row.version_id.as_str())
                    {
                        match asset.current_version_id.as_deref() {
                            Some(current) => {
                                Some(assets::stale_version_error(&conn, &row.asset_id, current))
                            }
                            None => Some(ApiError::new(ErrorCode::NotFound, "resource not found")),
                        }
                    } else {
                        None
                    }
                }
                shiori_api::LifecycleState::Trashed => Some(
                    ApiError::new(ErrorCode::Conflict, "asset is not active")
                        .with_detail("reason", "asset_not_active"),
                ),
                shiori_api::LifecycleState::Purged => Some(
                    ApiError::new(ErrorCode::NotFound, "resource not found")
                        .with_detail("reason", "asset_purged"),
                ),
            },
        };
        if let Some(error) = error {
            let result = &mut updated[position];
            result.ok = false;
            result.status = ExportItemStatus::Failed;
            result.output_count = 0;
            result.output_bytes = 0;
            result.error = Some(with_item_context(error, row.index, &row.asset_id));
            changed = true;
        }
    }
    Ok(changed.then_some(updated))
}

fn run_export_job_inner(state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
    let (delivery, rows) = {
        let conn = state.db.lock();
        let delivery = load_delivery_by_job(&conn, &job.job_id)?.ok_or_else(|| {
            db::internal_error("export job delivery", "delivery record is missing")
        })?;
        let rows = load_delivery_items(&conn, &delivery.delivery_id)?;
        (delivery, rows)
    };
    if let Some(handled) = handle_recovery(state, job, &delivery)? {
        return Ok(handled);
    }
    if export_cancel_requested(state, &job.job_id) {
        finalize_export_cancellation(state, job, &delivery, &rows)?;
        return Ok(Value::Null);
    }
    let target = PathBuf::from(&delivery.target_path);
    let target_preexisting = fs::symlink_metadata(&target).is_ok();
    if !target_preexisting && let Some(reason) = publish_precheck_reason(state, &delivery)? {
        let fallback = ApiError::new(ErrorCode::JobFailed, "export precheck failed")
            .with_detail("reason", reason.clone());
        let results = results_from_delivery_rows(&rows, &fallback);
        cleanup_working_dirs(state, &job.job_id, &delivery);
        finalize_export_failure(state, job, &delivery, &reason, results, &fallback)?;
        return Ok(Value::Null);
    }
    let derived_dir = derived_export_job_dir(state.library.root(), &job.job_id);
    let outputs_dir = derived_dir.join("outputs");
    if !target_preexisting {
        cleanup_own_staging(&target, &delivery.delivery_id);
    }
    let _ = fs::remove_dir_all(&derived_dir);
    fs::create_dir_all(&outputs_dir)
        .map_err(|error| db::internal_error("export derived dir", format!("failed: {error}")))?;
    {
        let now_text = now_rfc3339();
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        db::map_db(
            "export delivery running update",
            tx.execute(
                "UPDATE export_deliveries
                 SET status = 'running', started_at = COALESCE(started_at, ?1)
                 WHERE delivery_id = ?2 AND status IN ('queued', 'running')",
                params![now_text, delivery.delivery_id],
            ),
        )?;
        db::map_db("transaction commit", tx.commit())?;
    }
    let mode = match job.payload.get("mode").and_then(Value::as_str) {
        Some("frames") => ExportMode::Frames,
        Some("source_files") => ExportMode::SourceFiles,
        Some("timed_frames") => ExportMode::TimedFrames,
        _ => {
            return Err(db::internal_error(
                "export job payload",
                "job payload is missing export mode",
            ));
        }
    };
    let mut results: Vec<ExportJobItemResult> = Vec::with_capacity(rows.len());
    let mut manifest_items: Vec<ExportManifestItem> = Vec::with_capacity(rows.len());
    let mut any_failed = false;
    let mut total_bytes = 0u64;
    let mut global_output_index = 0u32;
    let base_elapsed_ms = job
        .payload
        .get("processor_elapsed_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut processor_budget = ExportProcessorBudget::new(base_elapsed_ms);
    let processor_result: Result<(), ApiError> = (|| {
        for row in &rows {
            if export_cancel_requested(state, &job.job_id) {
                return Err(jobs::job_cancelled_error(&job.job_id));
            }
            let outcome = process_export_item(
                state,
                &job.job_id,
                row,
                mode,
                &outputs_dir,
                global_output_index,
                &mut total_bytes,
                &mut processor_budget,
            )?;
            if let Some(manifest_item) = &outcome.manifest_item {
                global_output_index =
                    global_output_index.saturating_add(manifest_item.outputs.len() as u32);
                manifest_items.push(manifest_item.clone());
            }
            if !outcome.result.ok {
                any_failed = true;
            }
            results.push(outcome.result);
        }
        Ok(())
    })();
    let processor_elapsed_ms = processor_budget.elapsed_ms();
    {
        let conn = state.db.lock();
        jobs::update_job_payload_u64(
            &conn,
            &job.job_id,
            "processor_elapsed_ms",
            processor_elapsed_ms,
        )?;
    }
    processor_result.or_else(|error| {
        if error.details.get("reason").and_then(Value::as_str) == Some("job_cancelled") {
            Ok(())
        } else {
            Err(error)
        }
    })?;
    if export_cancel_requested(state, &job.job_id) {
        finalize_export_cancellation(state, job, &delivery, &rows)?;
        return Ok(Value::Null);
    }
    let fallback = ApiError::new(ErrorCode::Internal, "export item failed");
    if any_failed {
        let reason = if results.iter().any(|item| {
            item.error
                .as_ref()
                .and_then(|error| error.details.get("reason"))
                .and_then(Value::as_str)
                == Some("processor_timeout")
        }) {
            "processor_timeout"
        } else {
            "item_failed"
        };
        cleanup_working_dirs(state, &job.job_id, &delivery);
        finalize_export_failure(state, job, &delivery, reason, results, &fallback)?;
        return Ok(Value::Null);
    }
    if export_cancel_requested(state, &job.job_id) {
        finalize_export_cancellation(state, job, &delivery, &rows)?;
        return Ok(Value::Null);
    }
    let manifest = ExportManifest {
        schema: EXPORT_MANIFEST_SCHEMA.to_string(),
        items: manifest_items,
    };
    let (manifest_bytes, manifest_sha256, manifest_size_bytes) =
        export_manifest::canonical_manifest_bytes(&manifest)?;
    let manifest_json = String::from_utf8(manifest_bytes.clone())
        .map_err(|_| db::internal_error("manifest utf8", "canonical manifest is not UTF-8"))?;
    if target_preexisting {
        let reason = publish_precheck_reason(state, &delivery)?
            .unwrap_or_else(|| "target_exists".to_string());
        cleanup_working_dirs(state, &job.job_id, &delivery);
        finalize_export_failure(state, job, &delivery, &reason, results, &fallback)?;
        return Ok(Value::Null);
    }
    {
        let now_text = now_rfc3339();
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        save_manifest_window(
            &tx,
            &delivery,
            &manifest_sha256,
            manifest_size_bytes,
            &manifest_json,
            &results,
            &now_text,
        )?;
        db::map_db("transaction commit", tx.commit())?;
    }
    let stage_delay = fault::export_stage_delay();
    if !stage_delay.is_zero() {
        std::thread::sleep(stage_delay);
    }
    fault::export_stage_gate(&job.job_id, job.attempts);
    let Some(target_parent) = target.parent() else {
        return Err(db::internal_error("export target", "target has no parent"));
    };
    let staging = target_parent.join(format!("{STAGING_PREFIX}{}.tmp", delivery.delivery_id));
    match fs::symlink_metadata(&staging) {
        Ok(_) => {
            return Err(db::internal_error(
                "export staging",
                "staging directory already exists",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(db::internal_error(
                "export staging",
                "failed to inspect staging directory",
            ));
        }
    }
    fs::create_dir(&staging)
        .map_err(|error| db::internal_error("export staging create", format!("{error}")))?;
    if let Err(error) = stage_export_dir(
        &staging,
        &outputs_dir,
        &manifest,
        &manifest_bytes,
        &manifest_sha256,
    ) {
        let _ = fs::remove_dir_all(&staging);
        if error.code == ErrorCode::Internal || error.code == ErrorCode::RateLimited {
            return Err(error);
        }
        apply_verification_failure_to_results(&mut results, &error);
        cleanup_working_dirs(state, &job.job_id, &delivery);
        finalize_export_failure(state, job, &delivery, "item_failed", results, &error)?;
        return Ok(Value::Null);
    }
    fault::trigger("export.after_staging_before_rename");
    if export_cancel_requested(state, &job.job_id) {
        let _ = fs::remove_dir_all(&staging);
        finalize_export_cancellation(state, job, &delivery, &rows)?;
        return Ok(Value::Null);
    }
    if let Some(reason) = publish_precheck_reason(state, &delivery)? {
        let _ = fs::remove_dir_all(&staging);
        cleanup_working_dirs(state, &job.job_id, &delivery);
        finalize_export_failure(state, job, &delivery, &reason, results, &fallback)?;
        return Ok(Value::Null);
    }
    if let Some(updated) = recheck_assets_before_publish(state, &delivery, &rows, &results)? {
        let _ = fs::remove_dir_all(&staging);
        cleanup_working_dirs(state, &job.job_id, &delivery);
        finalize_export_failure(state, job, &delivery, "item_failed", updated, &fallback)?;
        return Ok(Value::Null);
    }
    match fsutil::rename_dir_noreplace(&staging, &target) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_dir_all(&staging);
            cleanup_working_dirs(state, &job.job_id, &delivery);
            finalize_export_failure(state, job, &delivery, "target_exists", results, &fallback)?;
            return Ok(Value::Null);
        }
        Err(_) => {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "failed to publish export directory",
            ));
        }
    }
    fault::trigger("export.after_rename_before_delivery_commit");
    let _ = fs::remove_dir_all(&derived_dir);
    finalize_export_delivered(
        state,
        job,
        &delivery,
        &manifest,
        &manifest_sha256,
        manifest_size_bytes,
        &manifest_json,
        &results,
    )?;
    Ok(Value::Null)
}

fn run_export_job(state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
    match run_export_job_inner(state, job) {
        Ok(value) => Ok(value),
        Err(error)
            if error.code == ErrorCode::Internal
                && job.attempts >= 3
                && !jobs::is_cancel_requested(state, &job.job_id) =>
        {
            let delivery = {
                let conn = state.db.lock();
                load_delivery_by_job(&conn, &job.job_id)?
            };
            if let Some(delivery) = delivery {
                if let Some(handled) = handle_recovery(state, job, &delivery)? {
                    return Ok(handled);
                }
                let rows = {
                    let conn = state.db.lock();
                    load_delivery_items(&conn, &delivery.delivery_id)?
                };
                let mut results = results_from_delivery_rows(&rows, &error);
                let verification_failed =
                    apply_verification_failure_to_results(&mut results, &error);
                cleanup_working_dirs(state, &job.job_id, &delivery);
                let reason = if verification_failed {
                    "item_failed"
                } else {
                    "internal"
                };
                finalize_export_failure(state, job, &delivery, reason, results, &error)?;
            }
            Ok(Value::Null)
        }
        Err(error) => Err(error),
    }
}

pub struct ExportAssetsRunner;

pub fn register_default_runner() {
    jobs::register_runner(Arc::new(ExportAssetsRunner));
}

impl JobRunner for ExportAssetsRunner {
    fn kind(&self) -> &'static str {
        "export_assets"
    }

    fn run(&self, state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
        run_export_job(state, job)
    }
}

// ---------------------------------------------------------------------------
// Maintenance: remove terminal delivery staging and job directories
// ---------------------------------------------------------------------------

fn dir_age_seconds(path: &Path) -> Option<u64> {
    let modified = fs::symlink_metadata(path).ok()?.modified().ok()?;
    let modified_epoch = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some(now_epoch().saturating_sub(modified_epoch).max(0) as u64)
}

fn remove_staging_path(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                fs::remove_dir_all(path).is_ok()
            } else {
                fs::remove_file(path).is_ok()
            }
        }
        Err(_) => false,
    }
}

/// Removes terminal delivery staging directories and terminal export job
/// derived directories.
pub(crate) fn cleanup_staging_for_gc(
    state: &CoreState,
    min_age_seconds: u64,
) -> Result<u64, ApiError> {
    struct DeliveryStage {
        delivery_id: String,
        target_path: String,
        status: DeliveryStatus,
    }
    let (deliveries, terminal_export_jobs, active_export_jobs) = {
        let conn = state.db.lock();
        let mut statement = db::map_db(
            "gc deliveries prepare",
            conn.prepare("SELECT delivery_id, target_path, status FROM export_deliveries"),
        )?;
        let mapped = statement
            .query_map([], |row| {
                let status_text: String = row.get(2)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    parse_delivery_status(&status_text),
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let deliveries = db::map_db("gc deliveries query", mapped)?
            .into_iter()
            .filter_map(|(delivery_id, target_path, status)| {
                status.map(|status| DeliveryStage {
                    delivery_id,
                    target_path,
                    status,
                })
            })
            .collect::<Vec<_>>();
        let mut statement = db::map_db(
            "gc export jobs prepare",
            conn.prepare("SELECT job_id, status FROM jobs WHERE kind = 'export_assets'"),
        )?;
        let mapped = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let mut terminal_jobs = BTreeSet::new();
        let mut active_jobs = BTreeSet::new();
        for (job_id, status_text) in db::map_db("gc export jobs query", mapped)? {
            match status_text.as_str() {
                "queued" | "running" => {
                    active_jobs.insert(job_id);
                }
                "succeeded" | "partial" | "failed" | "cancelled" => {
                    terminal_jobs.insert(job_id);
                }
                _ => {}
            }
        }
        (deliveries, terminal_jobs, active_jobs)
    };

    let mut removed = 0u64;
    // Terminal delivery staging directories located from stored target paths.
    for delivery in &deliveries {
        if matches!(
            delivery.status,
            DeliveryStatus::Delivered | DeliveryStatus::Failed
        ) {
            let target = Path::new(&delivery.target_path);
            if let Some(parent) = target.parent() {
                let staging = parent.join(format!("{STAGING_PREFIX}{}.tmp", delivery.delivery_id));
                if remove_staging_path(&staging) {
                    removed = removed.saturating_add(1);
                }
            }
        }
    }

    // Library-side derived export job directories.
    let export_jobs_dir = state
        .library
        .root()
        .join("derived")
        .join("jobs")
        .join("export");
    if let Ok(entries) = fs::read_dir(&export_jobs_dir) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let job_id = entry.file_name().to_string_lossy().into_owned();
            if active_export_jobs.contains(&job_id) {
                continue;
            }
            let terminal = terminal_export_jobs.contains(&job_id);
            let old_enough =
                dir_age_seconds(&entry.path()).is_some_and(|age| age >= min_age_seconds);
            if terminal || old_enough {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    Ok(removed)
}
