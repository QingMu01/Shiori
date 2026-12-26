//! Parsing of `assets.save_as` parameters: selection, pivot, timing and metadata.

use serde_json::Value;
use shiori_api::{
    ApiError, ErrorCode, MetadataFields, Placement, Point, SaveAsSelection, SaveAsTiming,
};

use crate::metadata::TagNormalizer;

pub(super) const METHOD_SUBMIT: &str = "assets.save_as";

pub(super) const METHOD_COMMIT: &str = "assets.save_as.commit";

#[derive(Debug, Clone)]
pub(super) struct RawSaveAs {
    pub(super) asset_id: String,
    pub(super) version_id: Option<String>,
    pub(super) selection: Option<SaveAsSelection>,
    pub(super) placement: Option<Placement>,
    pub(super) metadata: Option<Value>,
    pub(super) delivery_id: Option<String>,
    pub(super) delivery_item_index: Option<u32>,
}

pub(super) fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub(super) fn parse_timed_save_as_timing(raw: &Value) -> Result<SaveAsTiming, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "timing must be an object",
            "selection.timing",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "fps" | "loop" | "pivot") {
            if key == "frame_durations_ms" {
                return Err(invalid(
                    "frame_durations_ms is not allowed for timed selection",
                    "selection.timing.frame_durations_ms",
                    "field_not_allowed",
                ));
            }
            return Err(invalid(
                format!("unknown field `selection.timing.{key}`"),
                &format!("selection.timing.{key}"),
                "unknown_field",
            ));
        }
    }
    let fps = match object.get("fps") {
        None => None,
        Some(value) => Some(validate_fps_value(value)?),
    };
    let loop_play = match object.get("loop") {
        None => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(invalid(
                "loop must be a boolean",
                "selection.timing.loop",
                "invalid_type",
            ));
        }
    };
    let pivot = match object.get("pivot") {
        None => None,
        Some(value) => Some(parse_pivot(value)?),
    };
    Ok(SaveAsTiming {
        fps,
        frame_durations_ms: None,
        loop_play,
        pivot,
    })
}

fn parse_save_as_selection(raw: &Value) -> Result<SaveAsSelection, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "selection must be an object",
            "selection",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "scope" | "sequence" | "frame_keys" | "timing" | "timed"
        ) {
            return Err(invalid(
                format!("unknown field `selection.{key}`"),
                &format!("selection.{key}"),
                "unknown_field",
            ));
        }
    }
    let scope = match object.get("scope") {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(invalid(
                    "selection.scope must be a string",
                    "selection.scope",
                    "invalid_type",
                ));
            };
            Some(match text {
                "sequence" => shiori_api::SelectionScope::Sequence,
                "frames" => shiori_api::SelectionScope::Frames,
                "all" => shiori_api::SelectionScope::All,
                "timed" => shiori_api::SelectionScope::Timed,
                _ => {
                    return Err(invalid(
                        "selection.scope must be sequence, frames, all or timed",
                        "selection.scope",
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
                        "selection.sequence must be a string",
                        "selection.sequence",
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
                    "selection.frame_keys must be an array",
                    "selection.frame_keys",
                    "invalid_type",
                ));
            };
            let mut keys = Vec::with_capacity(items.len());
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(invalid(
                        "selection.frame_keys entries must be strings",
                        "selection.frame_keys",
                        "invalid_type",
                    ));
                };
                keys.push(text.to_string());
            }
            Some(keys)
        }
    };
    let timed = match object.get("timed") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let (normalized, _targets) =
                crate::timed::parse_timed_sampling_spec(value, "selection.timed")?;
            Some(normalized)
        }
    };
    let timing = match object.get("timing") {
        None | Some(Value::Null) => None,
        Some(value) => {
            if scope.is_none() && timed.is_some() {
                None
            } else if scope == Some(shiori_api::SelectionScope::Timed) {
                Some(parse_timed_save_as_timing(value)?)
            } else {
                Some(parse_save_as_timing(value)?)
            }
        }
    };
    if scope == Some(shiori_api::SelectionScope::Timed) {
        if sequence.is_some() {
            return Err(invalid(
                "sequence is not allowed for timed selection",
                "selection.sequence",
                "field_not_allowed",
            ));
        }
        if frame_keys.is_some() {
            return Err(invalid(
                "frame_keys is not allowed for timed selection",
                "selection.frame_keys",
                "field_not_allowed",
            ));
        }
    } else if scope.is_some() && timed.is_some() {
        return Err(invalid(
            "timed is only allowed for timed selection",
            "selection.timed",
            "field_not_allowed",
        ));
    }
    Ok(SaveAsSelection {
        scope,
        sequence,
        frame_keys,
        timing,
        timed,
    })
}

fn parse_pivot(raw: &Value) -> Result<Point, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "pivot must be an object",
            "selection.timing.pivot",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "x" | "y") {
            return Err(invalid(
                format!("unknown field `selection.timing.pivot.{key}`"),
                &format!("selection.timing.pivot.{key}"),
                "unknown_field",
            ));
        }
    }
    let x = object.get("x").and_then(Value::as_i64).ok_or_else(|| {
        invalid(
            "pivot.x must be an integer",
            "selection.timing.pivot.x",
            "invalid_type",
        )
    })?;
    let y = object.get("y").and_then(Value::as_i64).ok_or_else(|| {
        invalid(
            "pivot.y must be an integer",
            "selection.timing.pivot.y",
            "invalid_type",
        )
    })?;
    if x < i32::MIN as i64 || x > i32::MAX as i64 || y < i32::MIN as i64 || y > i32::MAX as i64 {
        return Err(invalid(
            "pivot coordinate is out of range",
            "selection.timing.pivot",
            "out_of_range",
        ));
    }
    Ok(Point {
        x: x as i32,
        y: y as i32,
    })
}

fn validate_fps_value(value: &Value) -> Result<f64, ApiError> {
    let Some(number) = value.as_f64() else {
        return Err(invalid(
            "fps must be a number",
            "selection.timing.fps",
            "invalid_type",
        ));
    };
    if !number.is_finite() || number <= 0.0 || number > 1000.0 {
        return Err(invalid(
            "fps must be greater than 0 and at most 1000",
            "selection.timing.fps",
            "invalid_fps",
        ));
    }
    Ok(number)
}

pub(super) fn parse_save_as_timing(raw: &Value) -> Result<SaveAsTiming, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "timing must be an object",
            "selection.timing",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "fps" | "frame_durations_ms" | "loop" | "pivot"
        ) {
            return Err(invalid(
                format!("unknown field `selection.timing.{key}`"),
                &format!("selection.timing.{key}"),
                "unknown_field",
            ));
        }
    }
    let fps = match object.get("fps") {
        None => None,
        Some(value) => Some(validate_fps_value(value)?),
    };
    let frame_durations_ms = match object.get("frame_durations_ms") {
        None => None,
        Some(value) => {
            let Some(items) = value.as_array() else {
                return Err(invalid(
                    "frame_durations_ms must be an array",
                    "selection.timing.frame_durations_ms",
                    "invalid_type",
                ));
            };
            let mut durations = Vec::with_capacity(items.len());
            for (position, item) in items.iter().enumerate() {
                let Some(number) = item.as_u64() else {
                    return Err(invalid(
                        "frame_durations_ms entries must be positive integers",
                        "selection.timing.frame_durations_ms",
                        "invalid_type",
                    ));
                };
                if number == 0 || number > u32::MAX as u64 {
                    return Err(invalid(
                        "frame duration must be greater than zero",
                        "selection.timing.frame_durations_ms",
                        "invalid_frame_duration",
                    )
                    .with_detail("position", position as u64));
                }
                durations.push(number as u32);
            }
            Some(durations)
        }
    };
    match (&fps, &frame_durations_ms) {
        (Some(_), Some(_)) => {
            return Err(invalid(
                "provide either fps or frame_durations_ms, not both",
                "selection.timing",
                "timing_conflict",
            ));
        }
        (None, None) => {
            return Err(invalid(
                "timing requires fps or frame_durations_ms",
                "selection.timing",
                "timing_required",
            ));
        }
        _ => {}
    }
    let loop_play = match object.get("loop") {
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(invalid(
                "loop must be a boolean",
                "selection.timing.loop",
                "invalid_type",
            ));
        }
        None => {
            return Err(invalid(
                "missing field `loop`",
                "selection.timing.loop",
                "missing_field",
            ));
        }
    };
    let pivot = match object.get("pivot") {
        None => None,
        Some(value) => Some(parse_pivot(value)?),
    };
    Ok(SaveAsTiming {
        fps,
        frame_durations_ms,
        loop_play,
        pivot,
    })
}

pub(super) fn parse_raw_params(values: &Value) -> Result<RawSaveAs, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "asset_id",
            "version_id",
            "selection",
            "placement",
            "metadata",
            "delivery_id",
            "delivery_item_index",
        ],
        "save_as params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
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
    let selection = match object.get("selection") {
        None => None,
        Some(value) => Some(parse_save_as_selection(value)?),
    };
    let placement = match object.get("placement") {
        None => None,
        Some(value) => Some(crate::assets::placement::parse_placement_value(value)?),
    };
    let metadata = match object.get("metadata") {
        None => None,
        Some(Value::Null) => None,
        Some(value) => Some(value.clone()),
    };
    let delivery_id = match object.get("delivery_id") {
        None => None,
        Some(value) => {
            Some(crate::process::params::require_string(value, "delivery_id", false)?.to_string())
        }
    };
    let delivery_item_index = match object.get("delivery_item_index") {
        None => None,
        Some(value) => {
            let Some(number) = value.as_u64() else {
                return Err(invalid(
                    "delivery_item_index must be a non-negative integer",
                    "delivery_item_index",
                    "invalid_type",
                ));
            };
            if number > u32::MAX as u64 {
                return Err(invalid(
                    "delivery_item_index is out of range",
                    "delivery_item_index",
                    "out_of_range",
                ));
            }
            Some(number as u32)
        }
    };
    Ok(RawSaveAs {
        asset_id,
        version_id,
        selection,
        placement,
        metadata,
        delivery_id,
        delivery_item_index,
    })
}

fn check_scalar_limit(field: &str, value: &str) -> Result<(), ApiError> {
    let limit = match field {
        "title" => 256,
        "summary" => 1024,
        "description" => 8192,
        _ => 1024,
    };
    if value.chars().count() > limit {
        return Err(invalid(
            format!("{field} exceeds {limit} characters"),
            field,
            "too_long",
        ));
    }
    Ok(())
}

pub(super) fn parse_save_as_metadata(
    raw: Option<&Value>,
    normalizer: &TagNormalizer,
) -> Result<MetadataFields, ApiError> {
    let Some(value) = raw else {
        return Ok(MetadataFields::default());
    };
    let Some(object) = value.as_object() else {
        return Err(invalid(
            "metadata must be an object",
            "metadata",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "title"
                | "summary"
                | "description"
                | "category"
                | "series"
                | "applicable_scenes"
                | "avoid_scenes"
                | "notes"
                | "tags"
        ) {
            return Err(invalid(
                format!("metadata field `{key}` is not writable here"),
                key,
                "field_not_writable",
            ));
        }
    }
    let scalar = |field: &str| -> Result<Option<String>, ApiError> {
        match object.get(field) {
            None => Ok(None),
            Some(Value::String(text)) => {
                check_scalar_limit(field, text)?;
                Ok(Some(text.clone()))
            }
            Some(_) => Err(invalid(
                format!("{field} must be a string"),
                field,
                "invalid_type",
            )),
        }
    };
    let list = |field: &str, item_limit: usize| -> Result<Vec<String>, ApiError> {
        let Some(value) = object.get(field) else {
            return Ok(Vec::new());
        };
        let Some(items) = value.as_array() else {
            return Err(invalid(
                format!("{field} must be an array of strings"),
                field,
                "invalid_type",
            ));
        };
        if items.len() > 64 {
            return Err(invalid(
                format!("{field} may contain at most 64 entries"),
                field,
                "too_long",
            ));
        }
        let mut result = Vec::with_capacity(items.len());
        for item in items {
            let Some(text) = item.as_str() else {
                return Err(invalid(
                    format!("{field} must be an array of strings"),
                    field,
                    "invalid_type",
                ));
            };
            if text.chars().count() > item_limit {
                return Err(invalid(
                    format!("{field} entries exceed {item_limit} characters"),
                    field,
                    "too_long",
                ));
            }
            result.push(text.to_string());
        }
        Ok(result)
    };
    let tags_raw = list("tags", 1024)?;
    let mut tags = Vec::with_capacity(tags_raw.len());
    for tag in tags_raw {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            return Err(invalid(
                "tags must not be empty after trimming",
                "tags",
                "invalid_value",
            ));
        }
        if trimmed.chars().count() > 64 {
            return Err(invalid("tag exceeds 64 characters", "tags", "too_long"));
        }
        tags.push(normalizer.normalize(trimmed));
    }
    Ok(MetadataFields {
        title: scalar("title")?,
        summary: scalar("summary")?,
        description: scalar("description")?,
        category: scalar("category")?,
        series: scalar("series")?,
        applicable_scenes: list("applicable_scenes", 1024)?,
        avoid_scenes: list("avoid_scenes", 1024)?,
        notes: scalar("notes")?,
        tags,
        relations: Vec::new(),
        collections: Vec::new(),
    })
}
