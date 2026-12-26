//! Export request parsing: spec / selection / params and absolute target directory validation.

use std::fs::{self};
use std::path::{Path, PathBuf};

use serde_json::Value;
use shiori_api::{
    ApiError, AssetClass, ErrorCode, ExportFormat, ExportItemRequest, ExportMode, ExportParams,
    ExportSelection, ExportSelectionScope, ExportSpec, MAX_EXPORT_FRAMES_PER_ITEM,
    MAX_RELATIVE_DIR_CHARS, MAX_RELATIVE_DIR_SEGMENT_CHARS, MAX_RELATIVE_DIR_SEGMENTS,
    TimedSamplingSpec,
};

use crate::assets;
use crate::process::state::CoreState;

#[derive(Debug, Clone)]
pub(super) struct ParsedSpec {
    pub(super) mode: ExportMode,
    pub(super) selection: Option<ExportSelection>,
    pub(super) timed: Option<TimedSamplingSpec>,
}

#[derive(Debug, Clone)]
pub(super) struct ExportItemPlan {
    pub(super) index: u32,
    pub(super) asset_id: String,
    pub(super) version_id: String,
    pub(super) asset_class: AssetClass,
    pub(super) bind_current: bool,
    pub(super) selection_json: String,
    pub(super) output_count: u32,
    pub(super) output_bytes: Option<u64>,
}

pub(super) fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub(super) fn with_item_context(mut error: ApiError, index: u32, asset_id: &str) -> ApiError {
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
                return Err(
                    crate::process::params::invalid_params("missing field `spec.timed`")
                        .with_detail("field", "spec.timed")
                        .with_detail("reason", "missing_field"),
                );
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

pub(super) fn parse_export_params(values: &Value) -> Result<(ExportParams, ParsedSpec), ApiError> {
    let raw_items = assets::validate_batch_items(
        values,
        &["target_dir", "relative_dir", "spec", "items"],
        "assets.export params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let target_dir = match object.get("target_dir") {
        None => {
            return Err(
                crate::process::params::invalid_params("missing field `target_dir`")
                    .with_detail("field", "target_dir")
                    .with_detail("reason", "missing_field"),
            );
        }
        Some(value) => {
            crate::process::params::require_string(value, "target_dir", false)?.to_string()
        }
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
            return Err(
                crate::process::params::invalid_params("missing field `asset_id`")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "missing_field"),
            );
        };
        let asset_id =
            crate::process::params::require_string(asset_id, "asset_id", false)?.to_string();
        let version_id = match item_object.get("version_id") {
            None => None,
            Some(value) => Some(
                crate::process::params::require_string(value, "version_id", false)?.to_string(),
            ),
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

pub(super) fn conflict_error(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

pub(super) fn validate_export_target_dir(
    state: &CoreState,
    raw: &str,
) -> Result<PathBuf, ApiError> {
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

pub(super) fn validate_relative_dir_syntax(relative_dir: &str) -> Result<(), ApiError> {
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
        if crate::storage::fsutil::portable_segment_invalid(segment)
            || crate::storage::fsutil::reserved_shiori_prefix(segment)
        {
            return Err(bad());
        }
    }
    Ok(())
}

pub(super) fn resolve_target_path(
    base_canonical: &Path,
    relative_dir: &str,
) -> Result<PathBuf, ApiError> {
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
                return Err(crate::storage::db::internal_error(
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
        Err(_) => Err(crate::storage::db::internal_error(
            "export target inspect",
            "failed to inspect export target",
        )),
    }
}
