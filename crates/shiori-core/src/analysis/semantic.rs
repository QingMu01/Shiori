//! Semantic segmentation of frame sequences, result aggregation and coverage summaries.

use rusqlite::OptionalExtension;
use std::collections::HashSet;

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use shiori_api::{ApiError, PreviewBackground, PreviewKind, SemanticCoverageInterval, TaskKind};

use super::ProviderIdentity;
use super::index_head::resolve_effective_provider;
use super::providers::ProviderRow;
use super::serialize_value;
use crate::assets::VersionRow;
use crate::preview::SelectedFrame;
use crate::preview::processor::{FrameLayoutInput, LayoutRequest};
use crate::process::auth::sha256_hex;

pub(super) const MAX_SEMANTIC_SEGMENT_FRAMES: usize = 64;

const MAX_SEMANTIC_REPRESENTATIVE_FRAMES: usize = 16;

/// Provider contact-sheet payloads keep the conservative v1 preview budget
/// rather than the larger source-frame decode budget.
const SEMANTIC_PREVIEW_MAX_DIMENSION: u32 = 8192;

const SEMANTIC_PREVIEW_MAX_PIXELS: u64 = 16_777_216;

const MAX_AGGREGATED_LIST_ITEMS: usize = 128;

const MAX_AGGREGATED_STAGES: usize = 64;

const MAX_AGGREGATED_SUMMARY_CHARS: usize = 16_384;

const MAX_AGGREGATED_DESCRIPTION_CHARS: usize = 65_536;

pub(crate) fn semantic_digest(version: &VersionRow) -> Result<String, ApiError> {
    let mut refs = Vec::with_capacity(version.file_refs.len());
    for file_ref in &version.file_refs {
        let facts =
            crate::preview::file_ref_facts(version, file_ref).unwrap_or(&version.technical_facts);
        refs.push(json!({
            "role": crate::assets::role_as_str(file_ref.role),
            "blob_sha256": file_ref.blob_sha256,
            "size_bytes": file_ref.size_bytes,
            "width": facts.source_width,
            "height": facts.source_height,
        }));
    }
    let asset_class = match version.frame_map.mode {
        shiori_api::FrameStructureMode::Single => "static_image",
        _ => "frame_sequence",
    };
    let payload = json!({
        "asset_class": asset_class,
        "file_refs": refs,
        "frame_map": serialize_value(&version.frame_map)?,
        "sequences": serialize_value(&version.sequences)?,
        "default_sequence": version.default_sequence,
    });
    Ok(sha256_hex(crate::storage::store::canonical_json(&payload)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SemanticSegmentKind {
    All,
    Representative,
    Range,
}

impl SemanticSegmentKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            SemanticSegmentKind::All => "all",
            SemanticSegmentKind::Representative => "representative",
            SemanticSegmentKind::Range => "range",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct SemanticSegment {
    pub(super) key: String,
    pub(super) index: u32,
    pub(super) count: u32,
    pub(super) kind: SemanticSegmentKind,
    pub(super) frames: Vec<SelectedFrame>,
    pub(super) target_indices: Vec<u32>,
    pub(super) preview_kind: PreviewKind,
    pub(super) columns: u32,
    pub(super) input_digest: String,
}

#[derive(Debug, Clone)]
pub(super) struct SemanticPlan {
    base_digest: String,
    pub(super) target_frame_keys: Vec<String>,
    pub(super) sequence: Option<crate::preview::SequenceContext>,
    pub(super) manifest_sequence: Option<String>,
    pub(super) segments: Vec<SemanticSegment>,
}

fn preview_layout_for(
    params: crate::preview::processor::LayoutParams,
    kind: PreviewKind,
    columns: u32,
    frames: &[SelectedFrame],
) -> Option<(u32, u32)> {
    if frames.is_empty() || columns == 0 {
        return None;
    }
    let request = LayoutRequest {
        kind,
        background: PreviewBackground::Checkerboard,
        columns,
        frames: frames
            .iter()
            .map(|frame| FrameLayoutInput {
                frame_key: frame.frame_key.clone(),
                empty: frame.empty,
                source_rect: frame.source_rect,
                display_size: frame.display_size(),
            })
            .collect(),
    };
    crate::preview::processor::compute_layout_with_limits(
        params,
        &request,
        SEMANTIC_PREVIEW_MAX_DIMENSION,
        SEMANTIC_PREVIEW_MAX_PIXELS,
    )
    .ok()
    .map(|layout| (layout.width, layout.height))
}

fn contact_sheet_columns(
    params: crate::preview::processor::LayoutParams,
    frames: &[SelectedFrame],
) -> Option<u32> {
    if frames.is_empty() {
        return None;
    }
    let max_columns = frames.len().min(16) as u32;
    let mut best: Option<(u32, u32, u64, u32)> = None;
    for columns in 1..=max_columns {
        if let Some((width, height)) =
            preview_layout_for(params, PreviewKind::ContactSheet, columns, frames)
        {
            let key = (
                width.max(height),
                width,
                (width as u64) * (height as u64),
                columns,
            );
            if best.is_none_or(|current| key < current) {
                best = Some(key);
            }
        }
    }
    best.map(|(_, _, _, columns)| columns)
}

fn max_contact_sheet_prefix(
    params: crate::preview::processor::LayoutParams,
    frames: &[SelectedFrame],
    max_len: usize,
) -> Option<(usize, u32)> {
    let limit = frames.len().min(max_len);
    if limit == 0 {
        return None;
    }
    let first_columns = contact_sheet_columns(params, &frames[..1])?;
    let mut low = 1usize;
    let mut high = limit;
    let mut best = (1usize, first_columns);
    while low <= high {
        let mid = (low + high) / 2;
        if let Some(columns) = contact_sheet_columns(params, &frames[..mid]) {
            best = (mid, columns);
            low = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            high = mid - 1;
        }
    }
    Some(best)
}

fn evenly_spaced_indices(total: usize, count: usize) -> Vec<u32> {
    if total == 0 || count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![0];
    }
    let mut indices = Vec::with_capacity(count);
    for i in 0..count {
        let index = (i * (total - 1)) / (count - 1);
        let index = index as u32;
        if indices.last().copied() != Some(index) {
            indices.push(index);
        }
    }
    indices
}

#[allow(clippy::too_many_arguments)]
fn semantic_segment_digest(
    semantic_digest_value: &str,
    index: u32,
    count: u32,
    kind: SemanticSegmentKind,
    preview_kind: PreviewKind,
    columns: u32,
    total_frames: usize,
    target_indices: &[u32],
    frame_keys: &[String],
) -> Result<String, ApiError> {
    let preview_kind_text = match preview_kind {
        PreviewKind::Filmstrip => "filmstrip",
        _ => "contact_sheet",
    };
    let payload = json!({
        "schema": "semantic-segment-v1",
        "semantic_input_digest": semantic_digest_value,
        "index": index,
        "count": count,
        "kind": kind.as_str(),
        "preview_kind": preview_kind_text,
        "columns": columns,
        "total_frames": total_frames,
        "frame_indices": target_indices,
        "frame_keys": frame_keys,
    });
    Ok(sha256_hex(crate::storage::store::canonical_json(&payload)))
}

pub(super) fn semantic_plan(version: &VersionRow) -> Result<SemanticPlan, ApiError> {
    let semantic_digest_value = semantic_digest(version)?;
    let is_single = version.frame_map.mode == shiori_api::FrameStructureMode::Single;
    let (base_kind, base_columns) = if is_single {
        (PreviewKind::ContactSheet, Some(1))
    } else if !version.sequences.is_empty() {
        (PreviewKind::Filmstrip, None)
    } else {
        let slots = version.frame_map.frames.len().max(1) as u32;
        (PreviewKind::ContactSheet, Some(slots.clamp(1, 4)))
    };
    let selection = crate::preview::select_frames(
        &version.frame_map,
        &version.sequences,
        version.default_sequence.as_deref(),
        base_kind,
        None,
        None,
        base_columns,
    )?;
    let mut seen = HashSet::new();
    let mut target_frames = Vec::new();
    for frame in selection.frames {
        if seen.insert(frame.frame_key.clone()) {
            target_frames.push(frame);
        }
    }
    let target_frame_keys: Vec<String> = target_frames
        .iter()
        .map(|frame| frame.frame_key.clone())
        .collect();
    let mut plan = SemanticPlan {
        base_digest: semantic_digest_value.clone(),
        target_frame_keys,
        sequence: selection.sequence,
        manifest_sequence: selection.manifest_sequence,
        segments: Vec::new(),
    };
    if target_frames.is_empty() {
        return Ok(plan);
    }
    let base_params = crate::preview::processor::selected_processor(base_kind)?
        .descriptor()
        .layout;
    let legacy_fits = target_frames.len() <= MAX_SEMANTIC_SEGMENT_FRAMES
        && preview_layout_for(base_params, base_kind, selection.columns, &target_frames).is_some();
    if legacy_fits || target_frames.len() == 1 {
        let target_indices: Vec<u32> = (0..target_frames.len() as u32).collect();
        let key = String::new();
        plan.segments.push(SemanticSegment {
            key,
            index: 0,
            count: 1,
            kind: SemanticSegmentKind::All,
            frames: target_frames,
            target_indices,
            preview_kind: base_kind,
            columns: selection.columns,
            input_digest: semantic_digest_value,
        });
        return Ok(plan);
    }

    let sheet_params = crate::preview::processor::selected_processor(PreviewKind::ContactSheet)?
        .descriptor()
        .layout;
    let total = target_frames.len();
    let max_representative = MAX_SEMANTIC_REPRESENTATIVE_FRAMES.min(total.saturating_sub(1));
    let mut representative: Option<(Vec<u32>, Vec<SelectedFrame>, u32)> = None;
    for count in (1..=max_representative).rev() {
        let indices = evenly_spaced_indices(total, count);
        let frames: Vec<SelectedFrame> = indices
            .iter()
            .map(|index| target_frames[*index as usize].clone())
            .collect();
        if let Some(columns) = contact_sheet_columns(sheet_params, &frames) {
            representative = Some((indices, frames, columns));
            break;
        }
    }
    let (rep_indices, rep_frames, rep_columns) =
        representative.unwrap_or_else(|| (vec![0u32], vec![target_frames[0].clone()], 1u32));
    let rep_set: HashSet<u32> = rep_indices.iter().copied().collect();
    let mut remaining: Vec<u32> = (0..total as u32)
        .filter(|index| !rep_set.contains(index))
        .collect();
    let mut raw_segments: Vec<(SemanticSegmentKind, Vec<u32>, Vec<SelectedFrame>, u32)> =
        Vec::new();
    raw_segments.push((
        SemanticSegmentKind::Representative,
        rep_indices,
        rep_frames,
        rep_columns,
    ));
    while !remaining.is_empty() {
        let frames_remaining: Vec<SelectedFrame> = remaining
            .iter()
            .map(|index| target_frames[*index as usize].clone())
            .collect();
        let (take, columns) = match max_contact_sheet_prefix(
            sheet_params,
            &frames_remaining,
            MAX_SEMANTIC_SEGMENT_FRAMES,
        ) {
            Some((take, columns)) => (take, columns),
            None => (1, 1),
        };
        let indices: Vec<u32> = remaining.drain(..take).collect();
        let frames: Vec<SelectedFrame> = indices
            .iter()
            .map(|index| target_frames[*index as usize].clone())
            .collect();
        raw_segments.push((SemanticSegmentKind::Range, indices, frames, columns));
    }
    let count = raw_segments.len() as u32;
    for (index, (kind, target_indices, frames, columns)) in raw_segments.into_iter().enumerate() {
        let index = index as u32;
        let frame_keys: Vec<String> = frames.iter().map(|frame| frame.frame_key.clone()).collect();
        let input_digest = semantic_segment_digest(
            &semantic_digest_value,
            index,
            count,
            kind,
            PreviewKind::ContactSheet,
            columns,
            total,
            &target_indices,
            &frame_keys,
        )?;
        plan.segments.push(SemanticSegment {
            key: format!("seg:{index:04}"),
            index,
            count,
            kind,
            frames,
            target_indices,
            preview_kind: PreviewKind::ContactSheet,
            columns,
            input_digest,
        });
    }
    Ok(plan)
}

pub(super) fn semantic_segment_blocked(
    conn: &Connection,
    version: &VersionRow,
    plan: &SemanticPlan,
    frame_key: &str,
    provider_identity: &(String, String, String),
) -> Result<bool, ApiError> {
    let Some(position) = plan
        .segments
        .iter()
        .position(|segment| segment.key == frame_key)
    else {
        return Ok(false);
    };
    for earlier in &plan.segments[..position] {
        let exists: Option<i64> = crate::storage::db::map_db(
            "semantic earlier segment result lookup",
            conn.query_row(
                "SELECT 1 FROM analysis_results
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1 AND version_id = ?2
                   AND frame_key = ?3 AND input_digest = ?4
                   AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                 LIMIT 1",
                params![
                    version.asset_id,
                    version.version_id,
                    earlier.key,
                    earlier.input_digest,
                    provider_identity.0,
                    provider_identity.1,
                    provider_identity.2
                ],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if exists.is_some() {
            continue;
        }
        let status: Option<String> = crate::storage::db::map_db(
            "semantic earlier segment status lookup",
            conn.query_row(
                "SELECT status FROM analysis_units
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1
                   AND version_id = ?2 AND frame_key = ?3
                 ORDER BY unit_id DESC LIMIT 1",
                params![version.asset_id, version.version_id, earlier.key],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if matches!(status.as_deref(), Some("failed" | "unknown" | "skipped")) {
            continue;
        }
        return Ok(true);
    }
    Ok(false)
}

#[derive(Debug, Clone)]
pub(crate) struct SemanticEvidence {
    pub suggestion: Value,
    pub input_digest: String,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub coverage_complete: bool,
}

type SemanticStoredResult = Option<(Value, Vec<String>)>;

#[derive(Debug, Clone)]
pub(super) struct SemanticCoverageSummary {
    pub(super) applicable_frames: u64,
    pub(super) segments_total: u64,
    pub(super) segments_valid: u64,
    pub(super) frames_seen: Vec<String>,
    pub(super) intervals: Vec<SemanticCoverageInterval>,
    pub(super) complete: bool,
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

pub(super) fn coverage_intervals_for(
    target_keys: &[String],
    seen: &HashSet<String>,
) -> Vec<SemanticCoverageInterval> {
    let mut intervals = Vec::new();
    let mut start: Option<usize> = None;
    for (index, key) in target_keys.iter().enumerate() {
        let is_seen = seen.contains(key);
        match (start, is_seen) {
            (None, true) => start = Some(index),
            (Some(first), false) => {
                let last = index - 1;
                intervals.push(SemanticCoverageInterval {
                    start_index: first as u32,
                    end_index: last as u32,
                    start_frame_key: target_keys[first].clone(),
                    end_frame_key: target_keys[last].clone(),
                    frame_count: (last - first + 1) as u32,
                });
                start = None;
            }
            _ => {}
        }
    }
    if let Some(first) = start {
        let last = target_keys.len() - 1;
        intervals.push(SemanticCoverageInterval {
            start_index: first as u32,
            end_index: last as u32,
            start_frame_key: target_keys[first].clone(),
            end_frame_key: target_keys[last].clone(),
            frame_count: (last - first + 1) as u32,
        });
    }
    intervals
}

fn semantic_coverage_summary(
    plan: &SemanticPlan,
    results: &[SemanticStoredResult],
) -> SemanticCoverageSummary {
    let valid_segments = results.iter().filter(|entry| entry.is_some()).count() as u64;
    let mut seen_set = HashSet::new();
    for (_, frames_seen) in results.iter().flatten() {
        for key in frames_seen {
            seen_set.insert(key.clone());
        }
    }
    let frames_seen: Vec<String> = plan
        .target_frame_keys
        .iter()
        .filter(|key| seen_set.contains(key.as_str()))
        .cloned()
        .collect();
    let intervals = coverage_intervals_for(&plan.target_frame_keys, &seen_set);
    let complete = !plan.segments.is_empty()
        && valid_segments == plan.segments.len() as u64
        && frames_seen.len() == plan.target_frame_keys.len();
    SemanticCoverageSummary {
        applicable_frames: plan.target_frame_keys.len() as u64,
        segments_total: plan.segments.len() as u64,
        segments_valid: valid_segments,
        frames_seen,
        intervals,
        complete,
    }
}

fn load_semantic_segment_results(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
    plan: &SemanticPlan,
    provider_identity: &(String, String, String),
) -> Result<Vec<SemanticStoredResult>, ApiError> {
    let target_set: HashSet<&str> = plan.target_frame_keys.iter().map(String::as_str).collect();
    let mut results = Vec::with_capacity(plan.segments.len());
    for segment in &plan.segments {
        let raw: Option<String> = crate::storage::db::map_db(
            "semantic segment result lookup",
            conn.query_row(
                "SELECT result_json FROM analysis_results
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1 AND version_id = ?2
                   AND frame_key = ?3 AND input_digest = ?4
                   AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                 ORDER BY created_at DESC LIMIT 1",
                params![
                    asset_id,
                    version.version_id,
                    segment.key,
                    segment.input_digest,
                    provider_identity.0,
                    provider_identity.1,
                    provider_identity.2
                ],
                |row| row.get(0),
            )
            .optional(),
        )?;
        let Some(text) = raw else {
            results.push(None);
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            results.push(None);
            continue;
        };
        let frames_seen = match value.get("frames_seen").and_then(Value::as_array) {
            Some(items) => {
                let mut seen = HashSet::new();
                for item in items {
                    if let Some(key) = item.as_str()
                        && target_set.contains(key)
                    {
                        seen.insert(key.to_string());
                    }
                }
                plan.target_frame_keys
                    .iter()
                    .filter(|key| seen.contains(key.as_str()))
                    .cloned()
                    .collect()
            }
            None => segment
                .target_indices
                .iter()
                .filter_map(|index| plan.target_frame_keys.get(*index as usize).cloned())
                .collect(),
        };
        results.push(Some((value, frames_seen)));
    }
    Ok(results)
}

fn semantic_hint_key<'a>(
    hint: &Value,
    segment: &'a SemanticSegment,
    frames_seen: &[String],
) -> Option<&'a str> {
    // Labels restart at one on each sheet. An explicit frame key takes precedence.
    let frame = match hint {
        Value::String(text) => segment
            .frames
            .iter()
            .find(|frame| frame.frame_key == *text)
            .or_else(|| {
                segment
                    .frames
                    .get(text.parse::<usize>().ok()?.checked_sub(1)?)
            })?,
        Value::Number(number) => {
            let label = usize::try_from(number.as_u64()?).ok()?;
            segment.frames.get(label.checked_sub(1)?)?
        }
        _ => return None,
    };
    (!frame.empty && frames_seen.contains(&frame.frame_key)).then_some(frame.frame_key.as_str())
}

fn aggregate_semantic_results(
    plan: &SemanticPlan,
    results: &[SemanticStoredResult],
) -> Option<(Value, SemanticCoverageSummary)> {
    if results.iter().all(Option::is_none) {
        return None;
    }
    let summary = semantic_coverage_summary(plan, results);
    let mut summaries: Vec<String> = Vec::new();
    let mut descriptions: Vec<String> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut applicable_scenes: Vec<String> = Vec::new();
    let mut avoid_scenes: Vec<String> = Vec::new();
    let mut stages: Vec<Value> = Vec::new();
    let mut stage_keys: HashSet<String> = HashSet::new();
    let mut stage_hints = Map::new();
    let mut confidences: Vec<f64> = Vec::new();
    let push_unique = |list: &mut Vec<String>, seen: &mut HashSet<String>, value: &str| {
        if seen.insert(value.to_string()) && list.len() < MAX_AGGREGATED_LIST_ITEMS {
            list.push(value.to_string());
        }
    };
    let mut seen_tags: HashSet<String> = HashSet::new();
    let mut seen_applicable: HashSet<String> = HashSet::new();
    let mut seen_avoid: HashSet<String> = HashSet::new();
    let mut seen_summary: HashSet<String> = HashSet::new();
    let mut seen_description: HashSet<String> = HashSet::new();
    for (segment, result) in plan.segments.iter().zip(results) {
        let Some((value, frames_seen)) = result else {
            continue;
        };
        if let Some(text) = value.get("summary").and_then(Value::as_str) {
            push_unique(&mut summaries, &mut seen_summary, text);
        }
        if let Some(text) = value.get("description").and_then(Value::as_str) {
            push_unique(&mut descriptions, &mut seen_description, text);
        }
        for (field, list, seen) in [
            ("tags", &mut tags, &mut seen_tags),
            (
                "applicable_scenes",
                &mut applicable_scenes,
                &mut seen_applicable,
            ),
            ("avoid_scenes", &mut avoid_scenes, &mut seen_avoid),
        ] {
            if let Some(items) = value.get(field).and_then(Value::as_array) {
                for item in items {
                    if let Some(text) = item.as_str() {
                        push_unique(list, seen, text);
                    }
                }
            }
        }
        if let Some(hints) = value.get("stage_hints").and_then(Value::as_object) {
            for (key, hint) in hints {
                if !matches!(key.as_str(), "start_frame" | "peak_frame" | "fade_frame") {
                    continue;
                }
                if !stage_hints.contains_key(key)
                    && let Some(frame_key) = semantic_hint_key(hint, segment, frames_seen)
                {
                    stage_hints.insert(key.clone(), Value::String(frame_key.to_owned()));
                }
            }
        }
        if let Some(items) = value.get("stages").and_then(Value::as_array) {
            for item in items {
                if stages.len() >= MAX_AGGREGATED_STAGES {
                    break;
                }
                let canonical = crate::storage::store::canonical_json(item);
                if stage_keys.insert(canonical) {
                    stages.push(item.clone());
                }
            }
        }
        if let Some(confidence) = value.get("confidence").and_then(Value::as_f64)
            && confidence.is_finite()
            && (0.0..=1.0).contains(&confidence)
        {
            confidences.push(confidence);
        }
    }
    let summary_text = truncate_chars(&summaries.join("；"), MAX_AGGREGATED_SUMMARY_CHARS);
    let mut aggregate = Map::new();
    aggregate.insert("summary".to_string(), Value::String(summary_text));
    if !descriptions.is_empty() {
        aggregate.insert(
            "description".to_string(),
            Value::String(truncate_chars(
                &descriptions.join("\n"),
                MAX_AGGREGATED_DESCRIPTION_CHARS,
            )),
        );
    }
    aggregate.insert(
        "tags".to_string(),
        Value::Array(tags.into_iter().map(Value::String).collect()),
    );
    aggregate.insert(
        "applicable_scenes".to_string(),
        Value::Array(applicable_scenes.into_iter().map(Value::String).collect()),
    );
    aggregate.insert(
        "avoid_scenes".to_string(),
        Value::Array(avoid_scenes.into_iter().map(Value::String).collect()),
    );
    if !stage_hints.is_empty() {
        aggregate.insert("stage_hints".to_string(), Value::Object(stage_hints));
    }
    if !stages.is_empty() {
        aggregate.insert("stages".to_string(), Value::Array(stages));
    }
    if !confidences.is_empty() {
        let total: f64 = confidences.iter().sum();
        aggregate.insert(
            "confidence".to_string(),
            Value::from((total / confidences.len() as f64).clamp(0.0, 1.0)),
        );
    }
    aggregate.insert(
        "frames_seen".to_string(),
        Value::Array(
            summary
                .frames_seen
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    aggregate.insert(
        "coverage".to_string(),
        json!({
            "complete": summary.complete,
            "frames_seen": summary.frames_seen.clone(),
            "applicable_frames": summary.applicable_frames,
            "processed_frames": summary.frames_seen.len() as u64,
            "processed_segments": summary.segments_valid,
            "applicable_segments": summary.segments_total,
            "coverage_intervals": summary.intervals.clone(),
        }),
    );
    Some((Value::Object(aggregate), summary))
}

pub(crate) fn current_semantic_evidence(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
) -> Result<Option<SemanticEvidence>, ApiError> {
    let plan = semantic_plan(version)?;
    if plan.segments.is_empty() {
        return Ok(None);
    }
    let provider = resolve_effective_provider(conn, TaskKind::SemanticAnalysis)?;
    let Some(provider) = provider.provider() else {
        return Ok(None);
    };
    let identity = (
        provider.provider_id.clone(),
        provider.model.clone(),
        provider.version.clone(),
    );
    semantic_evidence_for_plan(conn, asset_id, version, plan, &identity)
}

/// Snapshot variant that reuses the provider identity already resolved for a
/// search snapshot instead of resolving it per candidate.
pub(crate) fn current_semantic_evidence_for_identity(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
    identity: &ProviderIdentity,
) -> Result<Option<SemanticEvidence>, ApiError> {
    let plan = semantic_plan(version)?;
    if plan.segments.is_empty() {
        return Ok(None);
    }
    semantic_evidence_for_plan(conn, asset_id, version, plan, identity)
}

fn semantic_evidence_for_plan(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
    plan: SemanticPlan,
    identity: &ProviderIdentity,
) -> Result<Option<SemanticEvidence>, ApiError> {
    let results = load_semantic_segment_results(conn, asset_id, version, &plan, identity)?;
    let Some((suggestion, summary)) = aggregate_semantic_results(&plan, &results) else {
        return Ok(None);
    };
    Ok(Some(SemanticEvidence {
        suggestion,
        input_digest: plan.base_digest,
        provider_id: identity.0.clone(),
        model: identity.1.clone(),
        model_version: identity.2.clone(),
        coverage_complete: summary.complete,
    }))
}

pub(super) fn semantic_asset_coverage(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
    provider: &ProviderRow,
) -> Result<Option<SemanticCoverageSummary>, ApiError> {
    let plan = semantic_plan(version)?;
    if plan.segments.is_empty() {
        return Ok(None);
    }
    let identity = (
        provider.provider_id.clone(),
        provider.model.clone(),
        provider.version.clone(),
    );
    let results = load_semantic_segment_results(conn, asset_id, version, &plan, &identity)?;
    Ok(Some(semantic_coverage_summary(&plan, &results)))
}

pub(crate) fn rerank_enabled(conn: &Connection) -> Result<bool, ApiError> {
    let visual = resolve_effective_provider(conn, TaskKind::VisualEmbedding)?;
    Ok(visual
        .provider()
        .is_some_and(|row| row.supports(TaskKind::MultimodalRerank)))
}
