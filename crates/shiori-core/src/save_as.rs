//! Save selected content as a new asset (`assets.save_as`, contract §8.40).

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    ActorRef, ApiError, AssetClass, ErrorCode, ExportManifest, FieldSource, FieldSourceKind,
    FileRefView, FileRole, FrameMapView, FrameStructureMode, FrameStructureSummary, FrameView,
    IDEMPOTENCY_RETENTION_SECONDS, JobKind, JobOwnerKind, JobResult, JobStatus, MetadataChange,
    MetadataFields, Placement, Point, Rect, RelationKind, RelationRef, SaveAsJobResult,
    SaveAsSelection, SaveAsSubmitResult, SaveAsTiming, SelectionScope, SequenceView, Size,
    TechnicalFacts, TimedSamplingPlan, TimedSamplingSpec, VersionOrigin,
};

use crate::assets::{self, VersionRow};
use crate::auth::sha256_hex;
use crate::blob;
use crate::canonical_json::canonical_json_string;
use crate::controlled_terms;
use crate::db;
use crate::dispatch::AuthContext;
use crate::fault;
use crate::frames;
use crate::jobs::{self, ClaimedJob, JobRunner, NewJob};
use crate::metadata::{self, TagNormalizer};
use crate::placement;
use crate::preview;
use crate::processor;
use crate::state::CoreState;
use crate::store;
use crate::time::{now_epoch, now_rfc3339};

const METHOD_SUBMIT: &str = "assets.save_as";
const METHOD_COMMIT: &str = "assets.save_as.commit";

#[derive(Debug, Clone)]
struct RawSaveAs {
    asset_id: String,
    version_id: Option<String>,
    selection: Option<SaveAsSelection>,
    placement: Option<Placement>,
    metadata: Option<Value>,
    delivery_id: Option<String>,
    delivery_item_index: Option<u32>,
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn parse_timed_save_as_timing(raw: &Value) -> Result<SaveAsTiming, ApiError> {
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

fn parse_save_as_timing(raw: &Value) -> Result<SaveAsTiming, ApiError> {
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

fn parse_raw_params(values: &Value) -> Result<RawSaveAs, ApiError> {
    crate::params::check_known_keys(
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
        .ok_or_else(|| crate::params::invalid_params("params must be an object"))?;
    let asset_id_value = object.get("asset_id").ok_or_else(|| {
        crate::params::invalid_params("missing field `asset_id`")
            .with_detail("field", "asset_id")
            .with_detail("reason", "missing_field")
    })?;
    let asset_id = crate::params::require_string(asset_id_value, "asset_id", false)?.to_string();
    let version_id = match object.get("version_id") {
        None => None,
        Some(value) => Some(crate::params::require_string(value, "version_id", false)?.to_string()),
    };
    let selection = match object.get("selection") {
        None => None,
        Some(value) => Some(parse_save_as_selection(value)?),
    };
    let placement = match object.get("placement") {
        None => None,
        Some(value) => Some(placement::parse_placement_value(value)?),
    };
    let metadata = match object.get("metadata") {
        None => None,
        Some(Value::Null) => None,
        Some(value) => Some(value.clone()),
    };
    let delivery_id = match object.get("delivery_id") {
        None => None,
        Some(value) => {
            Some(crate::params::require_string(value, "delivery_id", false)?.to_string())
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

fn parse_save_as_metadata(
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

#[derive(Debug, Clone)]
enum ResolvedSaveAsSelection {
    Sequence {
        sequence: SequenceView,
        timing: SaveAsTiming,
    },
    Frames {
        frame_keys: Vec<String>,
        timing: SaveAsTiming,
    },
    Timed {
        plan: TimedSamplingPlan,
        timing: SaveAsTiming,
    },
    All,
}

fn timing_from_sequence(sequence: &SequenceView) -> Result<SaveAsTiming, ApiError> {
    if (sequence.fps.is_some()) == (sequence.frame_durations_ms.is_some()) {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "stored sequence has invalid timing",
        ));
    }
    Ok(SaveAsTiming {
        fps: sequence.fps,
        frame_durations_ms: sequence.frame_durations_ms.clone(),
        loop_play: sequence.loop_play,
        pivot: sequence.pivot,
    })
}

fn timing_json(timing: &SaveAsTiming) -> Value {
    let mut object = Map::new();
    if let Some(fps) = timing.fps {
        object.insert("fps".to_string(), json!(fps));
    }
    if let Some(durations) = &timing.frame_durations_ms {
        object.insert("frame_durations_ms".to_string(), json!(durations));
    }
    object.insert("loop".to_string(), Value::Bool(timing.loop_play));
    if let Some(pivot) = timing.pivot {
        object.insert("pivot".to_string(), json!({"x": pivot.x, "y": pivot.y}));
    }
    Value::Object(object)
}

fn default_sequence_for_rule(version: &VersionRow) -> Option<&SequenceView> {
    version
        .sequences
        .iter()
        .find(|sequence| sequence.name == "default")
        .or_else(|| version.sequences.first())
}

impl ResolvedSaveAsSelection {
    fn selection_json(&self) -> Value {
        match self {
            ResolvedSaveAsSelection::Sequence { sequence, timing } => json!({
                "scope": "sequence",
                "sequence": sequence.name,
                "timing": timing_json(timing),
            }),
            ResolvedSaveAsSelection::Frames { frame_keys, timing } => json!({
                "scope": "frames",
                "frame_keys": frame_keys,
                "timing": timing_json(timing),
            }),
            ResolvedSaveAsSelection::Timed { plan, timing } => json!({
                "scope": "timed",
                "timed": plan.spec,
                "plan": plan,
                "timing": timing_json(timing),
            }),
            ResolvedSaveAsSelection::All => json!({ "scope": "all" }),
        }
    }

    fn from_stored_value(value: &Value, version: &VersionRow) -> Result<Self, ApiError> {
        let scope = value.get("scope").and_then(Value::as_str).ok_or_else(|| {
            ApiError::new(ErrorCode::Internal, "stored save_as selection is invalid")
        })?;
        match scope {
            "sequence" => {
                let name = value
                    .get("sequence")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::new(
                            ErrorCode::Internal,
                            "stored save_as selection is missing sequence",
                        )
                    })?;
                let sequence = version
                    .sequences
                    .iter()
                    .find(|sequence| sequence.name == name)
                    .cloned()
                    .ok_or_else(|| {
                        ApiError::new(ErrorCode::Internal, "stored save_as sequence disappeared")
                    })?;
                let timing = timing_from_sequence(&sequence)?;
                Ok(ResolvedSaveAsSelection::Sequence { sequence, timing })
            }
            "frames" => {
                let frame_keys = value
                    .get("frame_keys")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        ApiError::new(
                            ErrorCode::Internal,
                            "stored save_as selection is missing frame_keys",
                        )
                    })?
                    .iter()
                    .map(|item| {
                        item.as_str().map(str::to_string).ok_or_else(|| {
                            ApiError::new(
                                ErrorCode::Internal,
                                "stored save_as frame key is not a string",
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                for key in &frame_keys {
                    if !version
                        .frame_map
                        .frames
                        .iter()
                        .any(|frame| &frame.key == key)
                    {
                        return Err(ApiError::new(
                            ErrorCode::Internal,
                            "stored save_as frame key disappeared",
                        ));
                    }
                }
                let timing_value = value.get("timing").ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::Internal,
                        "stored save_as selection is missing timing",
                    )
                })?;
                let timing = parse_save_as_timing(timing_value).map_err(|_| {
                    ApiError::new(ErrorCode::Internal, "stored save_as timing is invalid")
                })?;
                if let Some(durations) = &timing.frame_durations_ms
                    && durations.len() != frame_keys.len()
                {
                    return Err(ApiError::new(
                        ErrorCode::Internal,
                        "stored save_as timing length mismatch",
                    ));
                }
                Ok(ResolvedSaveAsSelection::Frames { frame_keys, timing })
            }
            "timed" => {
                let spec_value = value.get("timed").cloned().ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::Internal,
                        "stored timed selection is missing spec",
                    )
                })?;
                let spec: TimedSamplingSpec = serde_json::from_value(spec_value).map_err(|_| {
                    ApiError::new(
                        ErrorCode::Internal,
                        "stored timed selection spec is invalid",
                    )
                })?;
                let plan_value = value.get("plan").cloned().ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::Internal,
                        "stored timed selection is missing plan",
                    )
                })?;
                let plan: TimedSamplingPlan = serde_json::from_value(plan_value).map_err(|_| {
                    ApiError::new(
                        ErrorCode::Internal,
                        "stored timed selection plan is invalid",
                    )
                })?;
                if plan.version_id != version.version_id
                    || plan.target_count as usize != plan.targets.len()
                    || spec.track_id != plan.spec.track_id
                {
                    return Err(ApiError::new(
                        ErrorCode::Internal,
                        "stored timed selection does not match the source version",
                    ));
                }
                let timing_value = value.get("timing").cloned().ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::Internal,
                        "stored timed selection is missing timing",
                    )
                })?;
                let timing = parse_timed_save_as_timing(&timing_value).map_err(|_| {
                    ApiError::new(ErrorCode::Internal, "stored timed timing is invalid")
                })?;
                let timing = SaveAsTiming {
                    fps: timing.fps,
                    frame_durations_ms: None,
                    loop_play: timing.loop_play,
                    pivot: timing.pivot,
                };
                Ok(ResolvedSaveAsSelection::Timed { plan, timing })
            }
            "all" => Ok(ResolvedSaveAsSelection::All),
            _ => Err(ApiError::new(
                ErrorCode::Internal,
                "stored save_as selection scope is invalid",
            )),
        }
    }
}

#[derive(Debug, Clone)]
struct PreparedTimedSaveAs {
    plan: TimedSamplingPlan,
    timing: SaveAsTiming,
}

fn resolve_save_as_selection(
    selection: Option<&SaveAsSelection>,
    version: &VersionRow,
    asset_class: AssetClass,
    prepared_timed: Option<&PreparedTimedSaveAs>,
) -> Result<ResolvedSaveAsSelection, ApiError> {
    let scope = match selection.and_then(|selection| selection.scope) {
        Some(scope) => scope,
        None if asset_class == AssetClass::TimedMedia => {
            return Err(invalid(
                "timed media requires an explicit timed selection",
                "selection.scope",
                "timed_selection_required",
            ));
        }
        None if selection
            .and_then(|selection| selection.timed.as_ref())
            .is_some() =>
        {
            return Err(invalid(
                "timed selection is only supported for timed media assets",
                "selection.scope",
                "timed_not_applicable",
            ));
        }
        None if version.sequences.is_empty() => SelectionScope::All,
        None => SelectionScope::Sequence,
    };
    if scope != SelectionScope::Timed {
        if asset_class == AssetClass::TimedMedia {
            return Err(invalid(
                "timed media requires an explicit timed selection",
                "selection.scope",
                "timed_selection_required",
            ));
        }
        if selection
            .and_then(|selection| selection.timed.as_ref())
            .is_some()
        {
            return Err(invalid(
                "timed is only allowed for timed selection",
                "selection.timed",
                "field_not_allowed",
            ));
        }
    }
    match scope {
        SelectionScope::Timed => {
            if asset_class != AssetClass::TimedMedia {
                return Err(invalid(
                    "timed selection is only supported for timed media assets",
                    "selection.scope",
                    "timed_not_applicable",
                ));
            }
            let Some(selection) = selection else {
                return Err(invalid(
                    "timed selection requires a timed specification",
                    "selection.timed",
                    "missing_field",
                ));
            };
            let Some(spec) = selection.timed.as_ref() else {
                return Err(invalid(
                    "timed selection requires a timed specification",
                    "selection.timed",
                    "missing_field",
                ));
            };
            let Some(prepared) = prepared_timed else {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "timed save-as selection was not pre-resolved",
                ));
            };
            let _ = spec;
            Ok(ResolvedSaveAsSelection::Timed {
                plan: prepared.plan.clone(),
                timing: prepared.timing.clone(),
            })
        }
        SelectionScope::Sequence => {
            if let Some(selection) = selection {
                if selection.frame_keys.is_some() {
                    return Err(invalid(
                        "frame_keys is not allowed for sequence selection",
                        "selection.frame_keys",
                        "field_not_allowed",
                    ));
                }
                if selection.timing.is_some() {
                    return Err(invalid(
                        "timing is not allowed for sequence selection",
                        "selection.timing",
                        "field_not_allowed",
                    ));
                }
            }
            if version.sequences.is_empty() {
                return Err(invalid(
                    "version has no sequences",
                    "selection.scope",
                    "sequence_not_available",
                ));
            }
            let sequence = match selection.and_then(|selection| selection.sequence.as_deref()) {
                Some(name) => version
                    .sequences
                    .iter()
                    .find(|sequence| sequence.name == name)
                    .ok_or_else(|| {
                        ApiError::new(ErrorCode::NotFound, "resource not found")
                            .with_detail("reason", "sequence_not_found")
                    })?,
                None => default_sequence_for_rule(version).ok_or_else(|| {
                    invalid(
                        "version has no sequences",
                        "selection.scope",
                        "sequence_not_available",
                    )
                })?,
            };
            let timing = timing_from_sequence(sequence)?;
            Ok(ResolvedSaveAsSelection::Sequence {
                sequence: sequence.clone(),
                timing,
            })
        }
        SelectionScope::Frames => {
            if let Some(selection) = selection
                && selection.sequence.is_some()
            {
                return Err(invalid(
                    "sequence is not allowed for frames selection",
                    "selection.sequence",
                    "field_not_allowed",
                ));
            }
            let keys = selection.and_then(|selection| selection.frame_keys.as_ref());
            let Some(keys) = keys else {
                return Err(invalid(
                    "frame_keys is required for frames selection",
                    "selection.frame_keys",
                    "empty_frame_keys",
                ));
            };
            if keys.is_empty() {
                return Err(invalid(
                    "frame_keys must not be empty",
                    "selection.frame_keys",
                    "empty_frame_keys",
                ));
            }
            if keys.len() > shiori_api::MAX_EXPORT_FRAMES_PER_ITEM {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "selection exceeds maximum frame count",
                )
                .with_detail("field", "selection.frame_keys")
                .with_detail("reason", "item_frame_limit_exceeded")
                .with_detail("max_frames", shiori_api::MAX_EXPORT_FRAMES_PER_ITEM));
            }
            let mut seen = BTreeSet::new();
            for key in keys {
                if key.is_empty() || key.chars().count() > 128 {
                    return Err(invalid(
                        "frame key must be 1 to 128 characters",
                        "selection.frame_keys",
                        "invalid_value",
                    )
                    .with_detail("frame_key", key.as_str()));
                }
                if !seen.insert(key.clone()) {
                    return Err(invalid(
                        "frame_keys must not contain duplicates",
                        "selection.frame_keys",
                        "duplicate_frame_key",
                    )
                    .with_detail("frame_key", key.as_str()));
                }
                if !version
                    .frame_map
                    .frames
                    .iter()
                    .any(|frame| &frame.key == key)
                {
                    return Err(invalid(
                        "frame key does not exist in the version",
                        "selection.frame_keys",
                        "unknown_frame_key",
                    )
                    .with_detail("frame_key", key.as_str()));
                }
            }
            let timing = match selection.and_then(|selection| selection.timing.as_ref()) {
                Some(timing) => {
                    if let Some(durations) = &timing.frame_durations_ms
                        && durations.len() != keys.len()
                    {
                        return Err(invalid(
                            "frame_durations_ms must have one entry per frame",
                            "selection.timing",
                            "frame_durations_length_mismatch",
                        )
                        .with_detail("expected", keys.len() as u64)
                        .with_detail("actual", durations.len() as u64));
                    }
                    timing.clone()
                }
                None => {
                    let inherited = default_sequence_for_rule(version).and_then(|sequence| {
                        sequence.fps.map(|fps| SaveAsTiming {
                            fps: Some(fps),
                            frame_durations_ms: None,
                            loop_play: sequence.loop_play,
                            pivot: sequence.pivot,
                        })
                    });
                    inherited.ok_or_else(|| {
                        invalid(
                            "timing is required for frames selection",
                            "selection.timing",
                            "timing_required",
                        )
                    })?
                }
            };
            Ok(ResolvedSaveAsSelection::Frames {
                frame_keys: keys.clone(),
                timing,
            })
        }
        SelectionScope::All => {
            if let Some(selection) = selection {
                if selection.sequence.is_some() {
                    return Err(invalid(
                        "sequence is not allowed for all selection",
                        "selection.sequence",
                        "field_not_allowed",
                    ));
                }
                if selection.frame_keys.is_some() {
                    return Err(invalid(
                        "frame_keys is not allowed for all selection",
                        "selection.frame_keys",
                        "field_not_allowed",
                    ));
                }
                if selection.timing.is_some() {
                    return Err(invalid(
                        "timing is not allowed for all selection",
                        "selection.timing",
                        "field_not_allowed",
                    ));
                }
            }
            Ok(ResolvedSaveAsSelection::All)
        }
    }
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

fn prepare_timed_save_as(
    state: &CoreState,
    auth: &AuthContext,
    raw: &RawSaveAs,
    selection: &SaveAsSelection,
) -> Result<PreparedTimedSaveAs, ApiError> {
    let spec = selection.timed.as_ref().ok_or_else(|| {
        invalid(
            "timed selection requires a timed specification",
            "selection.timed",
            "missing_field",
        )
    })?;
    let (version, version_class) = {
        let conn = state.db.lock();
        let asset = assets::load_asset(&conn, &raw.asset_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        assets::require_access_asset(&conn, auth, &asset)?;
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
        let version_id = match &raw.version_id {
            Some(version_id) => version_id.clone(),
            None => asset
                .current_version_id
                .clone()
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
        };
        let version = assets::load_version(&conn, &version_id)?
            .filter(|version| version.asset_id == raw.asset_id)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        let version_class = assets::asset_class_for_version(&conn, &version)?;
        (version, version_class)
    };
    if version_class != AssetClass::TimedMedia {
        return Err(invalid(
            "timed selection is only supported for timed media assets",
            "selection.scope",
            "timed_not_applicable",
        ));
    }
    let resolved =
        crate::timed::resolve_timed_track(state, &raw.asset_id, &version, spec.track_id.as_deref())
            .map_err(|error| {
                if error.details.get("field").and_then(Value::as_str) == Some("timed.track_id") {
                    error.with_detail("field", "selection.timed.track_id")
                } else {
                    error
                }
            })?;
    let plan = crate::timed::build_timed_sampling_plan(
        &version.version_id,
        spec,
        &resolved.track,
        &resolved.tools,
    )?;
    crate::timed::map_targets_to_frames(&plan, &resolved.track, &resolved.frames)?;
    let base_timing = selection.timing.clone().unwrap_or(SaveAsTiming {
        fps: None,
        frame_durations_ms: None,
        loop_play: true,
        pivot: None,
    });
    if base_timing.frame_durations_ms.is_some() {
        return Err(invalid(
            "frame_durations_ms is not allowed for timed selection",
            "selection.timing.frame_durations_ms",
            "field_not_allowed",
        ));
    }
    let fps = base_timing
        .fps
        .unwrap_or_else(|| plan.spec.sample_rate_hz.as_f64());
    if !fps.is_finite() || fps <= 0.0 || fps > 1000.0 {
        return Err(invalid(
            "fps must be greater than 0 and at most 1000",
            "selection.timing.fps",
            "invalid_fps",
        ));
    }
    let timing = SaveAsTiming {
        fps: Some(fps),
        frame_durations_ms: None,
        loop_play: base_timing.loop_play,
        pivot: base_timing.pivot,
    };
    Ok(PreparedTimedSaveAs { plan, timing })
}

fn delivery_timed_mismatch(field: &str, message: impl Into<String>) -> ApiError {
    invalid(message, field, "delivery_timed_mismatch")
}

fn verify_delivery_timed_spec_tx(
    conn: &Connection,
    delivery_id: &str,
    item_index: u32,
    plan: &TimedSamplingPlan,
) -> Result<(), ApiError> {
    let manifest_json: Option<String> = db::map_db(
        "save_as delivery manifest read",
        conn.query_row(
            "SELECT manifest_json FROM export_deliveries WHERE delivery_id = ?1",
            params![delivery_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(manifest_json) = manifest_json else {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "delivery manifest is missing",
        ));
    };
    let manifest: ExportManifest = serde_json::from_str(&manifest_json)
        .map_err(|error| db::internal_error("delivery manifest decode", error))?;
    let Some(item) = manifest.items.iter().find(|item| item.index == item_index) else {
        return Err(delivery_timed_mismatch(
            "delivery_item_index",
            "delivery item is missing from the manifest",
        ));
    };
    let Some(timed) = item.timed_frames.as_ref() else {
        return Err(delivery_timed_mismatch(
            "delivery_item_index",
            "delivery item is not a timed frame export",
        ));
    };
    let spec_matches = timed.spec.track_id == plan.spec.track_id
        && timed.spec.start_ms == plan.spec.start_ms
        && timed.spec.end_ms == plan.spec.end_ms
        && timed.spec.sample_rate_hz == plan.spec.sample_rate_hz
        && timed.spec.playback_fps == plan.spec.playback_fps
        && timed.track_id == plan.track_id
        && timed.time_base == plan.time_base
        && timed.frames.len() == plan.targets.len();
    if !spec_matches {
        return Err(delivery_timed_mismatch(
            "delivery_item_index",
            "delivery timed sampling plan does not match the request",
        ));
    }
    for (frame, target) in timed.frames.iter().zip(plan.targets.iter()) {
        if frame.index != target.index
            || frame.frame_key != target.frame_key
            || frame.target_time != target.target_time
        {
            return Err(delivery_timed_mismatch(
                "delivery_item_index",
                "delivery timed frame mapping does not match the request",
            ));
        }
    }
    Ok(())
}

fn submit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<(Value, bool), ApiError> {
    let raw = parse_raw_params(values)?;
    let placement_path = raw
        .placement
        .as_ref()
        .map(|placement| placement.path.clone())
        .unwrap_or_else(|| "/".to_string());
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                store::check_idempotency(&tx, &principal, METHOD_SUBMIT, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
            return Ok((replayed, true));
        }
        db::map_db("transaction commit", tx.commit())?;
    }
    let normalizer = {
        let conn = state.db.lock();
        controlled_terms::load_normalizer(&conn)?
    };
    let provided_metadata = parse_save_as_metadata(raw.metadata.as_ref(), &normalizer)?;
    let metadata_provided = raw.metadata.is_some();
    let provided_metadata_value = serde_json::to_value(&provided_metadata)
        .map_err(|error| db::internal_error("metadata encode", error))?;

    let owner_kind = match auth {
        AuthContext::Admin => JobOwnerKind::Admin,
        AuthContext::Session(_) => JobOwnerKind::Session,
    };
    let owner_session_id = auth.session().map(|session| session.session_id.clone());
    let actor_ref = auth.actor_ref();
    let field_source_kind = match auth {
        AuthContext::Admin => FieldSourceKind::Admin,
        AuthContext::Session(session) => match session.principal.kind {
            shiori_api::PrincipalKind::Ai => FieldSourceKind::Ai,
            shiori_api::PrincipalKind::Human => FieldSourceKind::Human,
        },
    };
    let field_source_kind_text = match field_source_kind {
        FieldSourceKind::Ai => "ai",
        FieldSourceKind::Human => "human",
        FieldSourceKind::Admin => "admin",
        _ => "admin",
    };
    let actor_ref_value = serde_json::to_value(&actor_ref)
        .map_err(|error| db::internal_error("actor encode", error))?;
    let adapter = match auth {
        AuthContext::Admin => Some("admin".to_string()),
        AuthContext::Session(session) => Some(session.adapter.clone()),
    };

    let prepared_timed = match raw.selection.as_ref() {
        Some(selection) if selection.scope == Some(SelectionScope::Timed) => {
            Some(prepare_timed_save_as(state, auth, &raw, selection)?)
        }
        _ => None,
    };

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            store::check_idempotency(&tx, &principal, METHOD_SUBMIT, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok((replayed, true));
    }
    let delivery = match (&raw.delivery_id, raw.delivery_item_index) {
        (Some(delivery_id), Some(item_index)) => {
            let Some((status, item_count)) =
                crate::export::delivery_visibility_info(&tx, auth, delivery_id)?
            else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if status != shiori_api::DeliveryStatus::Delivered {
                return Err(
                    ApiError::new(ErrorCode::Conflict, "delivery is not delivered")
                        .with_detail("reason", "delivery_not_delivered"),
                );
            }
            if item_index >= item_count {
                return Err(invalid(
                    "delivery_item_index is out of range",
                    "delivery_item_index",
                    "out_of_range",
                ));
            }
            Some((delivery_id.clone(), item_index))
        }
        (Some(_), None) => {
            return Err(invalid(
                "missing field `delivery_item_index`",
                "delivery_item_index",
                "missing_field",
            ));
        }
        (None, Some(_)) => {
            return Err(invalid(
                "missing field `delivery_id`",
                "delivery_id",
                "missing_field",
            ));
        }
        (None, None) => None,
    };

    let asset = assets::load_asset(&tx, &raw.asset_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    assets::require_access_asset(&tx, auth, &asset)?;
    assets::require_access_placement(&tx, auth, &placement_path)?;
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
    let (version_id, bind_current) = match &raw.version_id {
        Some(version_id) => (version_id.clone(), false),
        None => {
            let Some(version_id) = asset.current_version_id.clone() else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            (version_id, true)
        }
    };
    let version = assets::load_version(&tx, &version_id)?
        .filter(|version| version.asset_id == raw.asset_id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if let Some(prepared) = &prepared_timed
        && prepared.plan.version_id != version_id
    {
        if bind_current {
            return Err(save_as_stale_error(&tx, &raw.asset_id, &version_id));
        }
        return Err(ApiError::new(
            ErrorCode::Internal,
            "timed selection was resolved against a different version",
        ));
    }
    let version_class = assets::asset_class_for_version(&tx, &version)?;
    let resolved_selection = resolve_save_as_selection(
        raw.selection.as_ref(),
        &version,
        version_class,
        prepared_timed.as_ref(),
    )?;
    if version_class != AssetClass::TimedMedia && version.frame_map.mode == FrameStructureMode::None
    {
        let mut error = ApiError::new(
            ErrorCode::UnsupportedType,
            "save_as is only supported for frame assets",
        )
        .with_detail("reason", "unsupported_asset_class")
        .with_detail("asset_class", assets::asset_class_as_str(version_class))
        .with_detail("capability", {
            let mut preview_via = "content.preview";
            if version_class == AssetClass::TimedMedia {
                preview_via = "previews.timed";
            }
            let mut capability = serde_json::json!({
                "supported": false,
                "asset_class": assets::asset_class_as_str(version_class),
                "preview_via": preview_via,
                "message": "non-frame assets cannot be materialized as frame sequences",
            });
            if let Some(stored) = crate::content::load_profile_view(&tx, &version.version_id)? {
                capability["format_id"] = serde_json::json!(stored.profile.format_id);
                capability["parse_state"] = serde_json::json!(stored.profile.parse_state.as_str());
            }
            capability
        });
        if let Some(capability) = error.details.get("capability").cloned() {
            error = error.with_detail("capability", capability);
        }
        return Err(error);
    }
    let selection_value = resolved_selection.selection_json();
    let selection_json = canonical_json_string(&selection_value)
        .map_err(|error| db::internal_error("selection canonical", error))?;
    let _ = selection_json;
    if !placement::is_root(&placement_path)
        && let Some(owner) = placement::find_active_placement_owner(&tx, &placement_path, None)?
    {
        return Err(placement::placement_conflict_error(&owner, &placement_path));
    }
    if let Some((delivery_id, item_index)) = &delivery {
        let Some((item_asset_id, item_version_id)) =
            crate::export::delivery_item_identity(&tx, delivery_id, *item_index)?
        else {
            return Err(invalid(
                "delivery_item_index is out of range",
                "delivery_item_index",
                "out_of_range",
            ));
        };
        if item_asset_id != raw.asset_id || item_version_id != version_id {
            return Err(invalid(
                "delivery item does not match the source asset and version",
                "delivery_item_index",
                "delivery_item_mismatch",
            ));
        }
        if let ResolvedSaveAsSelection::Timed { plan, .. } = &resolved_selection {
            verify_delivery_timed_spec_tx(&tx, delivery_id, *item_index, plan)?;
        }
    }
    let job_id = jobs::new_job_id();
    let library_visible = owner_kind == JobOwnerKind::Admin;
    let plan_payload = json!({
        "source_asset_id": raw.asset_id,
        "source_version_id": version_id,
        "bind_current": bind_current,
        "selection": selection_value,
        "placement_path": placement_path,
        "metadata": provided_metadata_value,
        "metadata_provided": metadata_provided,
        "actor": {
            "field_source_kind": field_source_kind_text,
            "actor_ref": actor_ref_value,
            "session_id": actor_ref.session_id,
            "adapter": adapter,
        },
        "delivery_id": delivery.as_ref().map(|(id, _)| id.clone()),
        "delivery_item_index": delivery.as_ref().map(|(_, index)| *index),
    });
    jobs::insert_job(
        &tx,
        &NewJob {
            job_id: job_id.clone(),
            kind: JobKind::SaveAs,
            owner_kind,
            owner_session_id: if library_visible {
                None
            } else {
                owner_session_id
            },
            library_visible,
            total: 1,
            payload: plan_payload,
            created_at: now_text.clone(),
        },
        &[jobs::JobItemInput {
            index: 0,
            payload: json!({}),
        }],
    )?;
    let resource = format!("asset:{}", raw.asset_id);
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD_SUBMIT,
            Some(&resource),
            "ok",
            None,
            json!({
                "job_id": job_id,
                "source_version_id": version_id,
                "selection": selection_value,
                "placement": { "path": placement_path },
                "has_metadata": metadata_provided,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    let result = SaveAsSubmitResult {
        job_id: job_id.clone(),
        status: JobStatus::Queued,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD_SUBMIT,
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
// Save-as job runner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SaveAsActorPayload {
    field_source_kind: FieldSourceKind,
    created_by: ActorRef,
    session_id: Option<String>,
    adapter: Option<String>,
}

#[derive(Debug, Clone)]
struct SaveAsPlanPayload {
    source_asset_id: String,
    source_version_id: String,
    bind_current: bool,
    selection: Value,
    placement_path: String,
    metadata: MetadataFields,
    metadata_provided: bool,
    actor: SaveAsActorPayload,
    delivery_id: Option<String>,
    delivery_item_index: Option<u32>,
}

fn parse_actor_payload(raw: &Value) -> Result<SaveAsActorPayload, ApiError> {
    let kind_text = raw
        .get("field_source_kind")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as actor kind is missing"))?;
    let field_source_kind = match kind_text {
        "ai" => FieldSourceKind::Ai,
        "human" => FieldSourceKind::Human,
        "admin" => FieldSourceKind::Admin,
        _ => {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "save_as actor kind is invalid",
            ));
        }
    };
    let actor_ref_value = raw
        .get("actor_ref")
        .cloned()
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as actor_ref is missing"))?;
    let created_by: ActorRef = serde_json::from_value(actor_ref_value)
        .map_err(|error| db::internal_error("save_as actor decode", error))?;
    let session_id = raw
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let adapter = raw
        .get("adapter")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(SaveAsActorPayload {
        field_source_kind,
        created_by,
        session_id,
        adapter,
    })
}

fn parse_plan_payload(job: &ClaimedJob) -> Result<SaveAsPlanPayload, ApiError> {
    let payload = &job.payload;
    let source_asset_id = payload
        .get("source_asset_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing asset"))?
        .to_string();
    let source_version_id = payload
        .get("source_version_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing version"))?
        .to_string();
    let bind_current = payload
        .get("bind_current")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            ApiError::new(ErrorCode::Internal, "save_as payload missing bind_current")
        })?;
    let selection = payload
        .get("selection")
        .cloned()
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing selection"))?;
    let placement_path = payload
        .get("placement_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing placement"))?
        .to_string();
    let metadata_value = payload
        .get("metadata")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let metadata: MetadataFields = serde_json::from_value(metadata_value)
        .map_err(|error| db::internal_error("save_as metadata decode", error))?;
    let metadata_provided = payload
        .get("metadata_provided")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let actor_raw = payload
        .get("actor")
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as payload missing actor"))?;
    let actor = parse_actor_payload(actor_raw)?;
    let delivery_id = payload
        .get("delivery_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let delivery_item_index = payload
        .get("delivery_item_index")
        .and_then(Value::as_u64)
        .map(|value| value as u32);
    Ok(SaveAsPlanPayload {
        source_asset_id,
        source_version_id,
        bind_current,
        selection,
        placement_path,
        metadata,
        metadata_provided,
        actor,
        delivery_id,
        delivery_item_index,
    })
}

fn save_as_stale_error(conn: &Connection, asset_id: &str, current_version_id: &str) -> ApiError {
    let version_number: i64 = db::map_db(
        "save_as stale version read",
        conn.query_row(
            "SELECT version_number FROM asset_versions WHERE version_id = ?1",
            params![current_version_id],
            |row| row.get(0),
        )
        .optional(),
    )
    .ok()
    .flatten()
    .unwrap_or(0);
    ApiError::new(ErrorCode::StaleVersion, "asset version changed").with_detail(
        "current",
        json!({
            "asset_id": asset_id,
            "current_version_id": current_version_id,
            "version": {
                "version_id": current_version_id,
                "version_number": version_number.max(0),
            },
            "version_number": version_number.max(0),
        }),
    )
}

fn save_as_access_scope(
    conn: &Connection,
    actor: &SaveAsActorPayload,
) -> Result<crate::access::AccessScope, ApiError> {
    if matches!(actor.field_source_kind, FieldSourceKind::Admin) {
        return Ok(crate::access::AccessScope::admin());
    }
    let kind = match actor.created_by.kind {
        shiori_api::ActorKind::Ai => shiori_api::PrincipalKind::Ai,
        _ => shiori_api::PrincipalKind::Human,
    };
    match actor.created_by.principal_id.as_deref() {
        Some(principal_id) => {
            crate::access::AccessScope::load_for_principal(conn, kind, principal_id)
        }
        None => Ok(crate::access::AccessScope::unrestricted()),
    }
}

fn save_as_access_reason(
    conn: &Connection,
    actor: &SaveAsActorPayload,
    source_asset_id: &str,
    placement_path: &str,
) -> Result<Option<String>, ApiError> {
    let scope = save_as_access_scope(conn, actor)?;
    if scope.is_unrestricted() {
        return Ok(None);
    }
    let Some(asset) = assets::load_asset(conn, source_asset_id)? else {
        return Ok(None);
    };
    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
        return Ok(Some("asset_out_of_scope".to_string()));
    }
    if !scope.can_access_placement(placement_path) {
        return Ok(Some("placement_out_of_scope".to_string()));
    }
    Ok(None)
}

fn recheck_source_version(
    conn: &Connection,
    source_asset_id: &str,
    source_version_id: &str,
    bind_current: bool,
) -> Result<VersionRow, ApiError> {
    let asset = assets::load_asset(conn, source_asset_id)?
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
    if bind_current {
        match asset.current_version_id.as_deref() {
            Some(current) if current == source_version_id => {}
            Some(current) => {
                return Err(save_as_stale_error(conn, source_asset_id, current));
            }
            None => {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
        }
    }
    assets::load_version(conn, source_version_id)?
        .filter(|version| version.asset_id == source_asset_id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))
}

struct SaveAsFrameSpec {
    source_frame: FrameView,
    role: FileRole,
    ordinal: u32,
    name: String,
    display_size: shiori_api::Size,
}

struct BuiltSaveAsFiles {
    asset_class: AssetClass,
    file_refs: Vec<FileRefView>,
    technical_facts: TechnicalFacts,
    frame_map: FrameMapView,
    sequences: Vec<SequenceView>,
    default_sequence: Option<String>,
    summary: FrameStructureSummary,
    created_blob_count: u32,
    total_bytes: u64,
    placed_blobs: Vec<blob::PlacedBlob>,
    derivation_selection: Option<Value>,
    derivation_processor: Option<(String, String, Value)>,
}

fn save_as_derived_dir(library_root: &Path, job_id: &str) -> PathBuf {
    library_root
        .join("derived")
        .join("jobs")
        .join("save_as")
        .join(job_id)
}

fn write_temp_png(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| db::internal_error("save_as temp dir", format!("{error}")))?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options
        .open(path)
        .map_err(|error| db::internal_error("save_as temp create", format!("{error}")))?;
    file.write_all(bytes)
        .map_err(|error| db::internal_error("save_as temp write", format!("{error}")))?;
    file.sync_all()
        .map_err(|error| db::internal_error("save_as temp sync", format!("{error}")))?;
    Ok(())
}

fn find_source_frame<'a>(version: &'a VersionRow, key: &str) -> Option<&'a FrameView> {
    version
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == key)
}

fn find_source_file(
    files: &[preview::PreviewFilePixels],
    role: FileRole,
    ordinal: u32,
) -> Option<&preview::PreviewFilePixels> {
    files
        .iter()
        .find(|file| file.info.role == role && file.info.ordinal == ordinal)
}

fn build_save_as_files(
    state: &CoreState,
    job: &ClaimedJob,
    version: &VersionRow,
    selection: &ResolvedSaveAsSelection,
) -> Result<BuiltSaveAsFiles, ApiError> {
    let files = preview::load_version_preview_files(state.library.root(), version)?;
    let derived_dir = save_as_derived_dir(state.library.root(), &job.job_id);
    let static_source = matches!(selection, ResolvedSaveAsSelection::All)
        && assets::asset_class_for_frame_map(&version.frame_map) == AssetClass::StaticImage;

    let (asset_class, frame_map, sequences, default_sequence, frame_specs) = if static_source {
        let source_frame = version
            .frame_map
            .frames
            .iter()
            .find(|frame| frame.key == "f00")
            .or_else(|| version.frame_map.frames.first())
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "static version has no frame"))?
            .clone();
        let display_size = source_frame.frame_size();
        let new_frame = FrameView {
            key: "f00".to_string(),
            index: 0,
            source_file: FileRole::Primary,
            source_file_ordinal: 0,
            rect: Rect {
                x: 0,
                y: 0,
                width: display_size.width,
                height: display_size.height,
            },
            empty: source_frame.empty,
            rotated: None,
            trim: None,
            source_size: None,
            pivot: source_frame.pivot,
        };
        let frame_map = FrameMapView {
            mode: FrameStructureMode::Single,
            grid: None,
            frames: vec![new_frame],
        };
        let specs = vec![SaveAsFrameSpec {
            source_frame,
            role: FileRole::Primary,
            ordinal: 0,
            name: "frame-0000.png".to_string(),
            display_size,
        }];
        (AssetClass::StaticImage, frame_map, Vec::new(), None, specs)
    } else {
        let (selected_keys, new_sequences, new_default) = match selection {
            ResolvedSaveAsSelection::Sequence { sequence, .. } => {
                let mut seen = BTreeSet::new();
                let keys: Vec<String> = sequence
                    .frames
                    .iter()
                    .filter(|key| seen.insert((*key).clone()))
                    .cloned()
                    .collect();
                (keys, vec![sequence.clone()], Some(sequence.name.clone()))
            }
            ResolvedSaveAsSelection::Frames { frame_keys, timing } => {
                let sequence = SequenceView {
                    name: "default".to_string(),
                    frames: frame_keys.clone(),
                    fps: timing.fps,
                    frame_durations_ms: timing.frame_durations_ms.clone(),
                    loop_play: timing.loop_play,
                    pivot: timing.pivot,
                };
                (
                    frame_keys.clone(),
                    vec![sequence],
                    Some("default".to_string()),
                )
            }
            ResolvedSaveAsSelection::All => {
                let mut ordered: Vec<&FrameView> = version.frame_map.frames.iter().collect();
                ordered.sort_by_key(|frame| frame.index);
                let keys = ordered.into_iter().map(|frame| frame.key.clone()).collect();
                let sequences = version.sequences.clone();
                let default_sequence = if sequences.is_empty() {
                    None
                } else {
                    export_manifest_default_sequence(version, &sequences)
                };
                (keys, sequences, default_sequence)
            }
            ResolvedSaveAsSelection::Timed { .. } => {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "timed selection requires the timed save-as worker",
                ));
            }
        };
        let mut new_frames = Vec::with_capacity(selected_keys.len());
        let mut specs = Vec::with_capacity(selected_keys.len());
        for (slot, key) in selected_keys.iter().enumerate() {
            let source_frame = find_source_frame(version, key).ok_or_else(|| {
                ApiError::new(ErrorCode::Internal, "save_as source frame disappeared")
            })?;
            let display_size = source_frame.frame_size();
            let (role, ordinal) = if slot == 0 {
                (FileRole::Primary, 0u32)
            } else {
                (FileRole::Attachment, (slot - 1) as u32)
            };
            let name = format!("frame-{slot:04}.png");
            let new_frame = FrameView {
                key: source_frame.key.clone(),
                index: slot as u32,
                source_file: role,
                source_file_ordinal: ordinal,
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: display_size.width,
                    height: display_size.height,
                },
                empty: source_frame.empty,
                rotated: None,
                trim: None,
                source_size: None,
                pivot: source_frame.pivot,
            };
            new_frames.push(new_frame);
            specs.push(SaveAsFrameSpec {
                source_frame: source_frame.clone(),
                role,
                ordinal,
                name,
                display_size,
            });
        }
        let frame_map = FrameMapView {
            mode: FrameStructureMode::Files,
            grid: None,
            frames: new_frames,
        };
        (
            AssetClass::FrameSequence,
            frame_map,
            new_sequences,
            new_default,
            specs,
        )
    };

    let summary = frames::summarize(&frame_map, &sequences, default_sequence.as_deref());
    let mut file_refs = Vec::with_capacity(frame_specs.len());
    let mut placed_blobs = Vec::with_capacity(frame_specs.len());
    let mut created_blob_count = 0u32;
    let mut total_bytes = 0u64;
    for (slot, spec) in frame_specs.iter().enumerate() {
        if jobs::is_cancel_requested(state, &job.job_id) {
            let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
            return Err(jobs::job_cancelled_error(&job.job_id));
        }
        let source_file = find_source_file(
            &files,
            spec.source_frame.source_file,
            spec.source_frame.source_file_ordinal,
        )
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as source file disappeared"))?;
        let selected = preview::SelectedFrame::from_frame(&spec.source_frame, None);
        let canvas = preview::render_frame_canvas(source_file, &selected)?;
        let png =
            processor::encode_rgba_png(spec.display_size.width, spec.display_size.height, &canvas)?;
        if png.len() as u64 > shiori_api::MAX_EXPORT_OUTPUT_FILE_BYTES {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "generated frame PNG exceeds size limit",
            ));
        }
        let temp_path = derived_dir.join(format!("frame-{slot:04}.png"));
        write_temp_png(&temp_path, &png)?;
        let staged = blob::stage_source_file(state.library.root(), &temp_path, spec.name.clone())?;
        if staged.sha256 != sha256_hex(&png) || staged.size_bytes != png.len() as u64 {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "staged frame PNG verification failed",
            ));
        }
        let technical_facts = staged.technical_facts();
        if technical_facts.source_width != spec.display_size.width
            || technical_facts.source_height != spec.display_size.height
        {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "staged frame PNG dimensions mismatch",
            ));
        }
        let placed = staged.finalize()?;
        let _ = fs::remove_file(&temp_path);
        if placed.created {
            created_blob_count = created_blob_count.saturating_add(1);
        }
        total_bytes = total_bytes.saturating_add(placed.size_bytes);
        file_refs.push(FileRefView {
            role: spec.role,
            ordinal: spec.ordinal,
            name: spec.name.clone(),
            mime: "image/png".to_string(),
            blob_sha256: placed.sha256.clone(),
            size_bytes: placed.size_bytes,
            relative_path: None,
            technical_facts: Some(placed.technical_facts.clone()),
        });
        placed_blobs.push(placed);
    }
    let technical_facts = file_refs
        .first()
        .and_then(|file_ref| file_ref.technical_facts.clone())
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as produced no files"))?;
    Ok(BuiltSaveAsFiles {
        asset_class,
        file_refs,
        technical_facts,
        frame_map,
        sequences,
        default_sequence,
        summary,
        created_blob_count,
        total_bytes,
        placed_blobs,
        derivation_selection: None,
        derivation_processor: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_save_as_timed_files(
    state: &CoreState,
    job: &ClaimedJob,
    version: &VersionRow,
    stored_plan: &TimedSamplingPlan,
    timing: &SaveAsTiming,
    delivery_id: Option<&str>,
    delivery_item_index: Option<u32>,
) -> Result<BuiltSaveAsFiles, ApiError> {
    let resolved = crate::timed::resolve_timed_track(
        state,
        &version.asset_id,
        version,
        stored_plan.spec.track_id.as_deref(),
    )?;
    let fresh_plan = crate::timed::build_timed_sampling_plan(
        &version.version_id,
        &stored_plan.spec,
        &resolved.track,
        &resolved.tools,
    )?;
    let same_plan = fresh_plan.track_id == stored_plan.track_id
        && fresh_plan.time_base == stored_plan.time_base
        && fresh_plan.start_ms == stored_plan.start_ms
        && fresh_plan.end_ms == stored_plan.end_ms
        && fresh_plan.target_count == stored_plan.target_count
        && fresh_plan.spec == stored_plan.spec
        && fresh_plan.targets == stored_plan.targets;
    if !same_plan {
        return Err(invalid(
            "stored timed plan does not match the source version",
            "selection.timed",
            "timed_plan_mismatch",
        ));
    }
    let mapped =
        crate::timed::map_targets_to_frames(&fresh_plan, &resolved.track, &resolved.frames)?;
    let (blob_path, expected_blob_sha) = crate::timed::primary_blob_path(state, version)?;
    let (actual_blob_sha, _) = crate::media::file_sha256(&blob_path)
        .map_err(|error| db::internal_error("save_as source blob hash", format!("{error}")))?;
    if actual_blob_sha != expected_blob_sha {
        return Err(invalid(
            "source blob does not match the version reference",
            "selection.timed",
            "source_blob_mismatch",
        ));
    }
    let delivery_frames = if let Some(delivery_id) = delivery_id {
        let Some(item_index) = delivery_item_index else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "delivery item index is missing",
            ));
        };
        let manifest_json: Option<String> = {
            let conn = state.db.lock();
            db::map_db(
                "save_as delivery manifest read",
                conn.query_row(
                    "SELECT manifest_json FROM export_deliveries WHERE delivery_id = ?1",
                    params![delivery_id],
                    |row| row.get(0),
                )
                .optional(),
            )?
        };
        let verification_failed =
            |message: &str| invalid(message, "selection.timed", "delivery_verification_failed");
        let Some(manifest_json) = manifest_json else {
            return Err(verification_failed("delivery manifest is missing"));
        };
        let manifest: ExportManifest = serde_json::from_str(&manifest_json)
            .map_err(|_| verification_failed("delivery manifest is invalid"))?;
        let item = manifest
            .items
            .iter()
            .find(|item| item.index == item_index)
            .ok_or_else(|| verification_failed("delivery item is missing"))?;
        let timed = item
            .timed_frames
            .as_ref()
            .ok_or_else(|| verification_failed("delivery item is not a timed export"))?;
        if timed.track_id != fresh_plan.track_id
            || timed.time_base != fresh_plan.time_base
            || timed.spec != fresh_plan.spec
            || timed.frames.len() != mapped.len()
        {
            return Err(verification_failed(
                "delivery timed plan does not match the extracted frames",
            ));
        }
        Some(timed.frames.clone())
    } else {
        None
    };
    let derived_dir = save_as_derived_dir(state.library.root(), &job.job_id);
    let mut groups: std::collections::HashMap<u32, Vec<usize>> = std::collections::HashMap::new();
    for (slot, target) in mapped.iter().enumerate() {
        groups.entry(target.decode_index).or_default().push(slot);
    }
    struct SlotPng {
        path: PathBuf,
        sha256: String,
        size_bytes: u64,
        width: u32,
        height: u32,
        pixel_sha256: String,
    }
    let mut slot_outputs: Vec<Option<SlotPng>> = (0..mapped.len()).map(|_| None).collect();
    let temp_dir = state.library.root().join("tmp").join("content");
    let extracted = crate::timed::stream_frames_for_mapping(
        &blob_path,
        &resolved.track,
        &resolved.frames,
        &mapped,
        &resolved.tools,
        &temp_dir,
        || {
            if jobs::is_cancel_requested(state, &job.job_id) {
                Err(jobs::job_cancelled_error(&job.job_id))
            } else {
                Ok(())
            }
        },
        |source| {
            if jobs::is_cancel_requested(state, &job.job_id) {
                return Err(jobs::job_cancelled_error(&job.job_id));
            }
            let decode_index = source.frame.decode_index;
            let slots = groups.get(&decode_index).ok_or_else(|| {
                db::internal_error("timed save-as", "extracted source frame has no target")
            })?;
            let pixels = &source.pixels;
            if let Some(expected_frames) = &delivery_frames {
                let verification_failed = |message: &str| {
                    invalid(message, "selection.timed", "delivery_verification_failed")
                };
                for &slot in slots {
                    let target = &mapped[slot];
                    let frame = expected_frames
                        .get(slot)
                        .ok_or_else(|| verification_failed("delivery timed frame is missing"))?;
                    let expected_size = Size {
                        width: pixels.width,
                        height: pixels.height,
                    };
                    let matches = frame.index == slot as u32
                        && frame.frame_key == target.frame_key
                        && frame.target_time == target.target_time
                        && frame.source_pts_ticks == target.source_pts_ticks
                        && frame.source_pts_time_base == target.source_pts_time_base
                        && frame.decode_index == target.decode_index
                        && frame.source_frame_key == target.source_frame_key
                        && frame.display_size == expected_size
                        && frame.pixel_sha256 == source.pixel_sha256;
                    if !matches {
                        return Err(verification_failed(
                            "delivery timed frame does not match the re-extracted source",
                        ));
                    }
                }
            }
            let png = processor::encode_rgba_png(pixels.width, pixels.height, &pixels.rgba)?;
            if png.len() as u64 > shiori_api::MAX_EXPORT_OUTPUT_FILE_BYTES {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "generated frame PNG exceeds size limit",
                ));
            }
            let sha256 = sha256_hex(&png);
            let size_bytes = png.len() as u64;
            for &slot in slots {
                if jobs::is_cancel_requested(state, &job.job_id) {
                    return Err(jobs::job_cancelled_error(&job.job_id));
                }
                let temp_path = derived_dir.join(format!("frame-{slot:04}.png"));
                write_temp_png(&temp_path, &png)?;
                slot_outputs[slot] = Some(SlotPng {
                    path: temp_path,
                    sha256: sha256.clone(),
                    size_bytes,
                    width: pixels.width,
                    height: pixels.height,
                    pixel_sha256: source.pixel_sha256.clone(),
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
    let mut file_refs = Vec::with_capacity(mapped.len());
    let mut placed_blobs = Vec::with_capacity(mapped.len());
    let mut new_frames = Vec::with_capacity(mapped.len());
    let mut frame_keys = Vec::with_capacity(mapped.len());
    let mut derived_frames = Vec::with_capacity(mapped.len());
    let mut created_blob_count = 0u32;
    let mut total_bytes = 0u64;
    for (slot, target) in mapped.iter().enumerate() {
        if jobs::is_cancel_requested(state, &job.job_id) {
            let _ = fs::remove_dir_all(&derived_dir);
            return Err(jobs::job_cancelled_error(&job.job_id));
        }
        let Some(slot_output) = slot_outputs[slot].take() else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "timed save-as output frame is missing",
            ));
        };
        let (role, ordinal) = if slot == 0 {
            (FileRole::Primary, 0u32)
        } else {
            (FileRole::Attachment, (slot - 1) as u32)
        };
        let name = format!("frame-{slot:04}.png");
        let staged =
            blob::stage_source_file(state.library.root(), &slot_output.path, name.clone())?;
        if staged.sha256 != slot_output.sha256 || staged.size_bytes != slot_output.size_bytes {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "staged frame PNG verification failed",
            ));
        }
        let technical_facts = staged.technical_facts();
        if technical_facts.source_width != slot_output.width
            || technical_facts.source_height != slot_output.height
        {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "staged frame PNG dimensions mismatch",
            ));
        }
        let placed = staged.finalize()?;
        let _ = fs::remove_file(&slot_output.path);
        if placed.created {
            created_blob_count = created_blob_count.saturating_add(1);
        }
        total_bytes = total_bytes.saturating_add(placed.size_bytes);
        file_refs.push(FileRefView {
            role,
            ordinal,
            name,
            mime: "image/png".to_string(),
            blob_sha256: placed.sha256.clone(),
            size_bytes: placed.size_bytes,
            relative_path: None,
            technical_facts: Some(placed.technical_facts.clone()),
        });
        placed_blobs.push(placed);
        let frame_key = format!("f{slot:02}");
        frame_keys.push(frame_key.clone());
        new_frames.push(FrameView {
            key: frame_key,
            index: slot as u32,
            source_file: role,
            source_file_ordinal: ordinal,
            rect: Rect {
                x: 0,
                y: 0,
                width: slot_output.width,
                height: slot_output.height,
            },
            empty: false,
            rotated: None,
            trim: None,
            source_size: None,
            pivot: timing.pivot,
        });
        derived_frames.push(json!({
            "index": slot,
            "frame_key": format!("f{slot:02}"),
            "target_frame_key": target.frame_key,
            "target_time": {"num": target.target_time.num, "den": target.target_time.den},
            "target_time_ms": target.target_time_ms,
            "source_pts_ticks": target.source_pts_ticks,
            "source_pts_time_base": {"num": target.source_pts_time_base.num, "den": target.source_pts_time_base.den},
            "source_frame_key": target.source_frame_key,
            "decode_index": target.decode_index,
            "pixel_sha256": slot_output.pixel_sha256,
            "display_size": {"width": slot_output.width, "height": slot_output.height},
        }));
    }
    let frame_map = FrameMapView {
        mode: FrameStructureMode::Files,
        grid: None,
        frames: new_frames,
    };
    let sequence = SequenceView {
        name: "default".to_string(),
        frames: frame_keys,
        fps: timing.fps,
        frame_durations_ms: None,
        loop_play: timing.loop_play,
        pivot: timing.pivot,
    };
    let sequences = vec![sequence];
    let default_sequence = Some("default".to_string());
    let summary = crate::frames::summarize(&frame_map, &sequences, Some("default"));
    let technical_facts = file_refs
        .first()
        .and_then(|file_ref| file_ref.technical_facts.clone())
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as produced no files"))?;
    let derivation_selection = json!({
        "scope": "timed",
        "timed": fresh_plan.spec,
        "timing": timing_json(timing),
        "plan": fresh_plan,
        "frames": derived_frames,
    });
    let tools_json = serde_json::to_value(crate::timed::tool_refs_json(&resolved.tools))
        .map_err(|error| db::internal_error("tools encode", error))?;
    let params = json!({
        "format": "png",
        "extractor": {
            "id": crate::timed::EXTRACTOR_ID,
            "version": crate::timed::EXTRACTOR_VERSION,
        },
        "mapping_policy": crate::timed::MAPPING_POLICY,
        "tools": tools_json,
    });
    Ok(BuiltSaveAsFiles {
        asset_class: AssetClass::FrameSequence,
        file_refs,
        technical_facts,
        frame_map,
        sequences,
        default_sequence,
        summary,
        created_blob_count,
        total_bytes,
        placed_blobs,
        derivation_selection: Some(derivation_selection),
        derivation_processor: Some((
            crate::timed::TIMED_SAVE_AS_PROCESSOR_ID.to_string(),
            crate::timed::TIMED_SAVE_AS_PROCESSOR_VERSION.to_string(),
            params,
        )),
    })
}

fn export_manifest_default_sequence(
    version: &VersionRow,
    sequences: &[SequenceView],
) -> Option<String> {
    let _ = version;
    sequences
        .iter()
        .find(|sequence| sequence.name == "default")
        .or_else(|| sequences.first())
        .map(|sequence| sequence.name.clone())
}

fn classify_save_as_failure(error: &ApiError) -> Option<(String, Option<Value>)> {
    match error.code {
        ErrorCode::StaleVersion => Some((
            "stale_version".to_string(),
            error.details.get("current").cloned(),
        )),
        ErrorCode::NotFound => {
            let reason = error
                .details
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if reason == "asset_purged" {
                Some(("asset_purged".to_string(), None))
            } else {
                Some(("not_found".to_string(), None))
            }
        }
        ErrorCode::Conflict => {
            let reason = error
                .details
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match reason {
                "asset_not_active" => Some(("asset_not_active".to_string(), None)),
                "placement_conflict" => Some(("placement_conflict".to_string(), None)),
                _ => Some(("internal".to_string(), None)),
            }
        }
        ErrorCode::InvalidRequest | ErrorCode::UnsupportedType => {
            let reason = error
                .details
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match reason {
                "delivery_verification_failed"
                | "timed_plan_mismatch"
                | "source_blob_mismatch"
                | "tool_missing"
                | "invalid_timed_media"
                | "no_video_track"
                | "no_video_frames" => Some((reason.to_string(), None)),
                _ => Some(("internal".to_string(), None)),
            }
        }
        ErrorCode::Internal => None,
        _ => Some(("internal".to_string(), None)),
    }
}

fn finalize_save_as_failure(
    state: &CoreState,
    job: &ClaimedJob,
    reason: &str,
    current: Option<Value>,
) -> Result<(), ApiError> {
    let mut error = jobs::job_failed_error(&job.job_id, reason);
    if let Some(current) = current {
        error.details.insert("current".to_string(), current);
    }
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let item_value = json!({ "ok": false, "error": error });
    jobs::mark_item_failed(&tx, &job.job_id, 0, &item_value, &now_text)?;
    jobs::finish_job(&tx, &job.job_id, None, Some(&error), &now_text)?;
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
    Ok(())
}

/// Closes any pending save_as item as failed (`job_cancelled`) and returns a
/// `SaveAsJobResult` summary only when the asset item already succeeded.
pub(crate) fn finalize_cancelled_save_as_job_tx(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<Option<Value>, ApiError> {
    let cancel_error = jobs::job_failed_error(job_id, "job_cancelled");
    jobs::fail_pending_items_quiet(conn, job_id, now_text, |_index, _payload| {
        Ok(json!({ "ok": false, "error": cancel_error }))
    })?;
    let item: Option<(String, Option<String>)> = db::map_db(
        "save_as cancel result read",
        conn.query_row(
            "SELECT status, result_json FROM job_items
             WHERE job_id = ?1 AND item_index = 0",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )?;
    let Some((status, result_json)) = item else {
        return Ok(None);
    };
    if status != "succeeded" {
        return Ok(None);
    }
    let Some(result_json) = result_json else {
        return Ok(None);
    };
    let Ok(result) = serde_json::from_str::<SaveAsJobResult>(&result_json) else {
        return Ok(None);
    };
    serde_json::to_value(JobResult::SaveAs(result))
        .map(Some)
        .map_err(|error| db::internal_error("job result encode", error))
}

fn insert_save_as_commit(
    tx: &Connection,
    state: &CoreState,
    job: &ClaimedJob,
    plan: &SaveAsPlanPayload,
    built: &BuiltSaveAsFiles,
) -> Result<Option<SaveAsJobResult>, ApiError> {
    let item_status: Option<String> = db::map_db(
        "save_as job item status",
        tx.query_row(
            "SELECT status FROM job_items WHERE job_id = ?1 AND item_index = 0",
            params![job.job_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    if item_status.as_deref() != Some("pending") {
        return Ok(None);
    }
    placement::validate_placement_path(&plan.placement_path, "placement.path")?;
    if !placement::is_root(&plan.placement_path)
        && let Some(owner) = placement::find_active_placement_owner(tx, &plan.placement_path, None)?
    {
        return Err(placement::placement_conflict_error(
            &owner,
            &plan.placement_path,
        ));
    }
    let now_text = now_rfc3339();
    let new_asset_id = uuid::Uuid::new_v4().to_string();
    let new_version_id = uuid::Uuid::new_v4().to_string();
    let mut final_metadata = plan.metadata.clone();
    final_metadata.collections.clear();
    final_metadata.relations = vec![RelationRef {
        kind: RelationKind::DerivedFrom,
        asset_id: plan.source_asset_id.clone(),
    }];
    metadata::sort_relations(&mut final_metadata.relations);
    let field_source = FieldSource {
        kind: plan.actor.field_source_kind,
        principal_id: plan.actor.created_by.principal_id.clone(),
        session_id: plan.actor.session_id.clone(),
        adapter: plan.actor.adapter.clone(),
        written_at: now_text.clone(),
        based_on_version_id: Some(new_version_id.clone()),
        review_status: Some(metadata::default_review_status(
            plan.actor.field_source_kind,
        )),
        reviewed_at: None,
        reviewer_id: None,
        policy: None,
        promotion_batch: None,
    };
    let source_json = serde_json::to_string(&field_source)
        .map_err(|error| db::internal_error("field source encode", error))?;
    let created_by_json = serde_json::to_string(&plan.actor.created_by)
        .map_err(|error| db::internal_error("created_by encode", error))?;
    let scenes_a = serde_json::to_string(&final_metadata.applicable_scenes)
        .map_err(|error| db::internal_error("scenes encode", error))?;
    let scenes_b = serde_json::to_string(&final_metadata.avoid_scenes)
        .map_err(|error| db::internal_error("scenes encode", error))?;
    let tags_json = serde_json::to_string(&final_metadata.tags)
        .map_err(|error| db::internal_error("tags encode", error))?;
    db::map_db(
        "save_as asset insert",
        tx.execute(
            "INSERT INTO assets(
                asset_id, asset_class, lifecycle, placement_path, current_version_id,
                metadata_revision, title, summary, description, category, series,
                applicable_scenes_json, avoid_scenes_json, notes, tags_json,
                created_at, updated_at, trashed_at, purge_after, purge_after_epoch,
                created_by_json
             ) VALUES (?1, ?2, 'active', ?15, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                       ?13, ?13, NULL, NULL, NULL, ?14)",
            params![
                new_asset_id,
                assets::asset_class_as_str(built.asset_class),
                new_version_id,
                final_metadata.title,
                final_metadata.summary,
                final_metadata.description,
                final_metadata.category,
                final_metadata.series,
                scenes_a,
                scenes_b,
                final_metadata.notes,
                tags_json,
                now_text,
                created_by_json,
                plan.placement_path,
            ],
        ),
    )?;
    assets::insert_version_row(
        tx,
        &new_version_id,
        &new_asset_id,
        1,
        VersionOrigin::Import,
        &now_text,
        &plan.actor.created_by,
        &built.file_refs,
        &built.technical_facts,
        &built.frame_map,
        &built.sequences,
        built.default_sequence.as_deref(),
        &built.summary,
    )?;
    for file_ref in &built.file_refs {
        assets::ensure_blob_row(tx, &file_ref.blob_sha256, file_ref.size_bytes, &now_text)?;
    }
    crate::rights::seed_for_new_asset(tx, &new_asset_id, &now_text)?;
    for field in metadata::METADATA_FIELD_ORDER {
        if metadata::field_value_json(&final_metadata, field).is_some() {
            db::map_db(
                "save_as field source insert",
                tx.execute(
                    "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                     VALUES (?1, ?2, ?3)",
                    params![new_asset_id, field, source_json],
                ),
            )?;
        }
    }
    let changes: Vec<MetadataChange> = if plan.metadata_provided {
        metadata::initial_history_changes(&plan.metadata)
    } else {
        Vec::new()
    };
    let changes_json = serde_json::to_string(&changes)
        .map_err(|error| db::internal_error("history changes encode", error))?;
    db::map_db(
        "save_as history insert",
        tx.execute(
            "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
             VALUES (?1, 1, ?2, ?3, ?4)",
            params![new_asset_id, now_text, source_json, changes_json],
        ),
    )?;
    db::map_db(
        "save_as derived_from relation insert",
        tx.execute(
            "INSERT INTO asset_relations(asset_id, kind, target_asset_id, source_json)
             VALUES (?1, 'derived_from', ?2, ?3)",
            params![new_asset_id, plan.source_asset_id, source_json],
        ),
    )?;
    let committed_selection = built
        .derivation_selection
        .clone()
        .unwrap_or_else(|| plan.selection.clone());
    let selection_json = canonical_json_string(&committed_selection)
        .map_err(|error| db::internal_error("selection canonical", error))?;
    let (processor_id, processor_version, params_value) = match &built.derivation_processor {
        Some((id, version, params)) => (id.clone(), version.clone(), params.clone()),
        None => (
            shiori_api::SAVE_AS_PROCESSOR_ID.to_string(),
            shiori_api::SAVE_AS_PROCESSOR_VERSION.to_string(),
            json!({ "format": "png" }),
        ),
    };
    let params_json = canonical_json_string(&params_value)
        .map_err(|error| db::internal_error("save_as params canonical", error))?;
    db::map_db(
        "save_as derivation insert",
        tx.execute(
            "INSERT INTO asset_derivations(
                child_asset_id, source_asset_id, source_version_id, selection_json,
                processor_id, processor_version, params_json, source_delivery_id,
                source_delivery_item_index, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                new_asset_id,
                plan.source_asset_id,
                plan.source_version_id,
                selection_json,
                processor_id,
                processor_version,
                params_json,
                plan.delivery_id,
                plan.delivery_item_index.map(|index| index as i64),
                now_text,
            ],
        ),
    )?;
    let frame_count = built.frame_map.frames.len() as u32;
    let file_count = built.file_refs.len() as u32;
    let result = SaveAsJobResult {
        asset_id: new_asset_id.clone(),
        version_id: new_version_id.clone(),
        asset_class: built.asset_class,
        source_asset_id: plan.source_asset_id.clone(),
        source_version_id: plan.source_version_id.clone(),
        frame_count,
        file_count,
        created_blob_count: built.created_blob_count,
        total_bytes: built.total_bytes,
    };
    store::insert_outbox(
        tx,
        "derived.version_stats",
        &json!({ "asset_id": new_asset_id, "version_id": new_version_id }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_outbox(
        tx,
        "derived.preview",
        &json!({ "asset_id": new_asset_id, "version_id": new_version_id }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_outbox(
        tx,
        "derived.metadata_stats",
        &json!({ "asset_id": new_asset_id, "metadata_revision": 1 }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    crate::analysis::on_version_created_tx(tx, &new_asset_id, &new_version_id, &now_text)?;
    let event_actor = json!({
        "principal_kind": match plan.actor.field_source_kind {
            FieldSourceKind::Ai => "ai",
            FieldSourceKind::Human => "human",
            FieldSourceKind::Admin => "human",
            FieldSourceKind::Import => "human",
            FieldSourceKind::System => "system",
        },
        "principal_id": plan.actor.created_by.principal_id,
        "session_id": plan.actor.session_id,
        "adapter": plan.actor.adapter,
    });
    store::insert_event(
        tx,
        "asset.created",
        &now_text,
        &json!({
            "asset_id": new_asset_id,
            "version_id": new_version_id,
            "asset_class": assets::asset_class_as_str(built.asset_class),
            "source_asset_id": plan.source_asset_id,
            "source_version_id": plan.source_version_id,
            "actor": event_actor,
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    store::bump_index_generation(tx)?;
    let resource = format!("asset:{new_asset_id}");
    let principal_kind = match plan.actor.field_source_kind {
        FieldSourceKind::Ai => "ai",
        FieldSourceKind::Human => "human",
        FieldSourceKind::Admin => "human",
        _ => "human",
    };
    let mut detail = Map::new();
    detail.insert("job_id".to_string(), Value::String(job.job_id.clone()));
    detail.insert(
        "source_asset_id".to_string(),
        Value::String(plan.source_asset_id.clone()),
    );
    detail.insert(
        "source_version_id".to_string(),
        Value::String(plan.source_version_id.clone()),
    );
    detail.insert(
        "version_id".to_string(),
        Value::String(new_version_id.clone()),
    );
    detail.insert("selection".to_string(), committed_selection);
    detail.insert("frame_count".to_string(), json!(frame_count));
    detail.insert("file_count".to_string(), json!(file_count));
    detail.insert(
        "created_blob_count".to_string(),
        json!(built.created_blob_count),
    );
    if let Some(delivery_id) = &plan.delivery_id {
        detail.insert(
            "source_delivery_id".to_string(),
            Value::String(delivery_id.clone()),
        );
    }
    if let Some(item_index) = plan.delivery_item_index {
        detail.insert("source_delivery_item_index".to_string(), json!(item_index));
    }
    store::insert_audit(
        tx,
        &store::AuditRecord {
            at: &now_text,
            principal_kind: Some(principal_kind),
            principal_id: plan.actor.created_by.principal_id.as_deref(),
            session_id: plan.actor.session_id.as_deref(),
            adapter: plan.actor.adapter.as_deref(),
            request_id: Some(&job.job_id),
            command: METHOD_COMMIT,
            resource: Some(&resource),
            result: "ok",
            error_code: None,
            detail: Value::Object(detail),
        },
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    let item_result_value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("job item result encode", error))?;
    jobs::mark_item_succeeded(
        tx,
        &job.job_id,
        0,
        Some(&new_asset_id),
        &item_result_value,
        &now_text,
    )?;
    let job_result_value = serde_json::to_value(JobResult::SaveAs(result.clone()))
        .map_err(|error| db::internal_error("job result encode", error))?;
    jobs::finish_job(tx, &job.job_id, Some(&job_result_value), None, &now_text)?;
    let _ = state;
    Ok(Some(result))
}

fn run_save_as_job_inner(state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
    if jobs::is_cancel_requested(state, &job.job_id) {
        let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
        return Err(jobs::job_cancelled_error(&job.job_id));
    }
    let plan = parse_plan_payload(job)?;
    let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
    let access_reason = {
        let conn = state.db.lock();
        save_as_access_reason(
            &conn,
            &plan.actor,
            &plan.source_asset_id,
            &plan.placement_path,
        )?
    };
    if let Some(reason) = access_reason {
        finalize_save_as_failure(state, job, &reason, None)?;
        return Ok(Value::Null);
    }
    let version = {
        let conn = state.db.lock();
        match recheck_source_version(
            &conn,
            &plan.source_asset_id,
            &plan.source_version_id,
            plan.bind_current,
        ) {
            Ok(version) => version,
            Err(error) => {
                if let Some((reason, current)) = classify_save_as_failure(&error) {
                    finalize_save_as_failure(state, job, &reason, current)?;
                    return Ok(Value::Null);
                }
                return Err(error);
            }
        }
    };
    let selection = match ResolvedSaveAsSelection::from_stored_value(&plan.selection, &version) {
        Ok(selection) => selection,
        Err(error) => {
            return Err(error);
        }
    };
    let built_result = match &selection {
        ResolvedSaveAsSelection::Timed {
            plan: timed_plan,
            timing,
        } => build_save_as_timed_files(
            state,
            job,
            &version,
            timed_plan,
            timing,
            plan.delivery_id.as_deref(),
            plan.delivery_item_index,
        ),
        _ => build_save_as_files(state, job, &version, &selection),
    };
    let built = match built_result {
        Ok(built) => {
            let _ = built.placed_blobs.len();
            built
        }
        Err(error) => {
            if let Some((reason, current)) = classify_save_as_failure(&error) {
                finalize_save_as_failure(state, job, &reason, current)?;
                return Ok(Value::Null);
            }
            return Err(error);
        }
    };
    let access_reason = {
        let conn = state.db.lock();
        save_as_access_reason(
            &conn,
            &plan.actor,
            &plan.source_asset_id,
            &plan.placement_path,
        )?
    };
    if let Some(reason) = access_reason {
        drop(built);
        let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
        finalize_save_as_failure(state, job, &reason, None)?;
        return Ok(Value::Null);
    }
    let commit_result: Result<Option<SaveAsJobResult>, ApiError> = (|| {
        if jobs::is_cancel_requested(state, &job.job_id) {
            return Err(jobs::job_cancelled_error(&job.job_id));
        }
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        recheck_source_version(
            &tx,
            &plan.source_asset_id,
            &plan.source_version_id,
            plan.bind_current,
        )?;
        let result = insert_save_as_commit(&tx, state, job, &plan, &built)?;
        fault::trigger("tx.after_authority_writes_before_commit");
        db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        Ok(result)
    })();
    match commit_result {
        Ok(Some(_)) => {
            drop(built);
            let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
            fault::trigger("response.after_commit_before_send");
            Ok(Value::Null)
        }
        Ok(None) => {
            drop(built);
            let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
            Ok(Value::Null)
        }
        Err(error) => {
            drop(built);
            let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
            if let Some((reason, current)) = classify_save_as_failure(&error) {
                let current = if reason == "placement_conflict" && current.is_none() {
                    Some(json!({
                        "current_asset_id": error.details.get("current_asset_id"),
                        "placement": error.details.get("placement"),
                    }))
                } else {
                    current
                };
                finalize_save_as_failure(state, job, &reason, current)?;
                return Ok(Value::Null);
            }
            Err(error)
        }
    }
}

fn run_save_as_job(state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
    match run_save_as_job_inner(state, job) {
        Ok(value) => Ok(value),
        Err(error)
            if error.code == ErrorCode::Internal
                && job.attempts >= 3
                && !jobs::is_cancel_requested(state, &job.job_id) =>
        {
            finalize_save_as_failure(state, job, "internal", None)?;
            Ok(Value::Null)
        }
        Err(error) => Err(error),
    }
}

pub struct SaveAsRunner;

pub fn register_default_runner() {
    jobs::register_runner(Arc::new(SaveAsRunner));
}

impl JobRunner for SaveAsRunner {
    fn kind(&self) -> &'static str {
        "save_as"
    }

    fn run(&self, state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
        run_save_as_job(state, job)
    }
}
