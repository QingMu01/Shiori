//! Frame-level candidate selection and stage targets.

use std::collections::HashSet;

use shiori_api::{AssetClass, FrameView, SequenceView};

use super::scoring::SequenceFrameInfo;
use super::snapshot::Candidate;
use crate::assets::VersionRow;

pub(crate) fn frame_lookup<'a>(version: &'a VersionRow, frame_key: &str) -> Option<&'a FrameView> {
    version
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == frame_key)
}

pub(crate) fn sequence_by_name<'a>(
    version: &'a VersionRow,
    name: &str,
) -> Option<&'a SequenceView> {
    version
        .sequences
        .iter()
        .find(|sequence| sequence.name == name)
}

pub(crate) fn sequence_time_ms(sequence: &SequenceView, position: usize) -> Option<f64> {
    if let Some(fps) = sequence.fps {
        return (fps > 0.0).then_some(position as f64 * 1000.0 / fps);
    }
    let durations = sequence.frame_durations_ms.as_ref()?;
    if position == 0 {
        return Some(0.0);
    }
    if position > durations.len() {
        return None;
    }
    Some(
        durations
            .iter()
            .take(position)
            .map(|value| *value as f64)
            .sum(),
    )
}

/// Frame-level search candidates: non-empty frames from the matched/default
/// sequence (or all non-empty FrameMap slots). Empty slots remain part of
/// FrameMap/Sequence/preview identity but are excluded from frame retrieval.
pub(super) fn candidate_frame_key_set(
    candidate: &Candidate,
    matched_sequence: Option<&str>,
) -> HashSet<String> {
    candidate_frames(candidate, matched_sequence)
        .into_iter()
        .map(|frame| frame.search_key())
        .collect()
}

pub(crate) fn candidate_frames(
    candidate: &Candidate,
    matched_sequence: Option<&str>,
) -> Vec<SequenceFrameInfo> {
    if candidate.asset_class == AssetClass::TimedMedia {
        let mut frames = Vec::new();
        let mut seen = HashSet::new();
        for (position, timed) in candidate.timed_frames.iter().enumerate() {
            if !seen.insert(timed.analysis_key()) {
                continue;
            }
            frames.push(SequenceFrameInfo {
                frame_key: timed.frame_key.clone(),
                track_id: Some(timed.track_id.clone()),
                timed: Some(timed.clone()),
                sequence: None,
                order: position,
                frame_index: timed.decode_index,
                frame_label: position as u32 + 1,
                time_ms: Some(timed.start_ms as f64),
                height: timed.height,
            });
        }
        return frames;
    }
    let version = &candidate.version;
    let sequence = matched_sequence
        .and_then(|name| sequence_by_name(version, name))
        .or_else(|| {
            version
                .default_sequence
                .as_deref()
                .and_then(|name| sequence_by_name(version, name))
        })
        .or_else(|| version.sequences.first());
    let mut frames = Vec::new();
    let mut seen = HashSet::new();
    if let Some(sequence) = sequence {
        for (position, frame_key) in sequence.frames.iter().enumerate() {
            if !seen.insert(frame_key.clone()) {
                continue;
            }
            let Some(frame) = frame_lookup(version, frame_key) else {
                continue;
            };
            // Empty slots stay in FrameMap, Sequence and previews, but are
            // not searchable frame candidates (no pixels/vectors/features).
            if frame.empty {
                continue;
            }
            frames.push(SequenceFrameInfo {
                frame_key: frame.key.clone(),
                track_id: None,
                timed: None,
                sequence: Some(sequence.name.clone()),
                order: position,
                frame_index: frame.index,
                frame_label: position as u32 + 1,
                time_ms: sequence_time_ms(sequence, position),
                height: frame.frame_size().height,
            });
        }
    } else {
        for (position, frame) in version.frame_map.frames.iter().enumerate() {
            if frame.empty || !seen.insert(frame.key.clone()) {
                continue;
            }
            frames.push(SequenceFrameInfo {
                frame_key: frame.key.clone(),
                track_id: None,
                timed: None,
                sequence: None,
                order: position,
                frame_index: frame.index,
                frame_label: frame.index + 1,
                time_ms: None,
                height: frame.frame_size().height,
            });
        }
    }
    frames
}

pub(super) fn semantic_stage_frame(
    candidate: &Candidate,
    stage: &str,
    sequence: Option<&str>,
) -> Option<String> {
    if sequence.is_some() && sequence != candidate.version.default_sequence.as_deref() {
        return None;
    }
    let key = match stage {
        "start" => "start_frame",
        "peak" => "peak_frame",
        "fade" => "fade_frame",
        _ => return None,
    };
    candidate
        .semantic
        .as_ref()?
        .suggestion
        .get("stage_hints")?
        .get(key)?
        .as_str()
        .map(str::to_owned)
}

pub(super) fn derived_stage_frame(candidate: &Candidate, stage: &str) -> Option<String> {
    let derived = candidate.derived.as_ref()?;
    let key = match stage {
        "start" => derived.stage_frames.start_frame.as_ref(),
        "peak" => derived.stage_frames.peak_frame.as_ref(),
        "fade" => derived.stage_frames.fade_frame.as_ref(),
        _ => None,
    }?;
    frame_lookup(&candidate.version, key).map(|_| key.clone())
}

pub(super) fn resolve_stage_target(
    candidate: &Candidate,
    stage: &str,
    frames: &[SequenceFrameInfo],
) -> Option<(String, &'static str)> {
    if candidate.asset_class == AssetClass::StaticImage {
        return None;
    }
    if let Some(key) = semantic_stage_frame(candidate, stage, frames.first()?.sequence.as_deref())
        && frames.iter().any(|frame| frame.frame_key == key)
    {
        return Some((key, "semantic_hint"));
    }
    if let Some(key) = derived_stage_frame(candidate, stage)
        && frames.iter().any(|frame| frame.frame_key == key)
    {
        return Some((key, "derived"));
    }
    let key = match stage {
        "start" => frames.first()?.frame_key.clone(),
        "fade" => frames.last()?.frame_key.clone(),
        "peak" => {
            if let Some(representative) = &candidate.derived.as_ref()?.representative_frame
                && frames
                    .iter()
                    .any(|frame| &frame.frame_key == representative)
            {
                representative.clone()
            } else {
                frames.last()?.frame_key.clone()
            }
        }
        _ => return None,
    };
    Some((key, "sequence_order"))
}
