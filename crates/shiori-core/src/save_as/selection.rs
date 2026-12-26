//! Resolving the requested selection against frames, sequences and playback timing.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, AssetClass, ErrorCode, SaveAsSelection, SaveAsTiming, SelectionScope, SequenceView,
    TimedSamplingPlan, TimedSamplingSpec,
};

use super::params::{invalid, parse_save_as_timing, parse_timed_save_as_timing};
use crate::assets::VersionRow;

#[derive(Debug, Clone)]
pub(super) enum ResolvedSaveAsSelection {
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

pub(super) fn timing_json(timing: &SaveAsTiming) -> Value {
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
    pub(super) fn selection_json(&self) -> Value {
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

    pub(super) fn from_stored_value(value: &Value, version: &VersionRow) -> Result<Self, ApiError> {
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
pub(super) struct PreparedTimedSaveAs {
    pub(super) plan: TimedSamplingPlan,
    pub(super) timing: SaveAsTiming,
}

pub(super) fn resolve_save_as_selection(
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
