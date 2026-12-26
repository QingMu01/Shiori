//! Building the output files (frame PNGs or timed frames) for a save-as job.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;
use rusqlite::params;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ErrorCode, ExportManifest, FileRefView, FileRole, FrameMapView,
    FrameStructureMode, FrameStructureSummary, FrameView, Rect, SaveAsTiming, SequenceView, Size,
    TechnicalFacts, TimedSamplingPlan,
};

use super::params::invalid;
use super::selection::{ResolvedSaveAsSelection, timing_json};
use crate::assets::{self, VersionRow};
use crate::jobs::ClaimedJob;
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;

struct SaveAsFrameSpec {
    source_frame: FrameView,
    role: FileRole,
    ordinal: u32,
    name: String,
    display_size: shiori_api::Size,
}

pub(super) struct BuiltSaveAsFiles {
    pub(super) asset_class: AssetClass,
    pub(super) file_refs: Vec<FileRefView>,
    pub(super) technical_facts: TechnicalFacts,
    pub(super) frame_map: FrameMapView,
    pub(super) sequences: Vec<SequenceView>,
    pub(super) default_sequence: Option<String>,
    pub(super) summary: FrameStructureSummary,
    pub(super) created_blob_count: u32,
    pub(super) total_bytes: u64,
    pub(super) placed_blobs: Vec<crate::storage::blob::PlacedBlob>,
    pub(super) derivation_selection: Option<Value>,
    pub(super) derivation_processor: Option<(String, String, Value)>,
}

pub(super) fn save_as_derived_dir(library_root: &Path, job_id: &str) -> PathBuf {
    library_root
        .join("derived")
        .join("jobs")
        .join("save_as")
        .join(job_id)
}

fn write_temp_png(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            crate::storage::db::internal_error("save_as temp dir", format!("{error}"))
        })?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options.open(path).map_err(|error| {
        crate::storage::db::internal_error("save_as temp create", format!("{error}"))
    })?;
    file.write_all(bytes).map_err(|error| {
        crate::storage::db::internal_error("save_as temp write", format!("{error}"))
    })?;
    file.sync_all().map_err(|error| {
        crate::storage::db::internal_error("save_as temp sync", format!("{error}"))
    })?;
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
    files: &[crate::preview::PreviewFilePixels],
    role: FileRole,
    ordinal: u32,
) -> Option<&crate::preview::PreviewFilePixels> {
    files
        .iter()
        .find(|file| file.info.role == role && file.info.ordinal == ordinal)
}

pub(super) fn build_save_as_files(
    state: &CoreState,
    job: &ClaimedJob,
    version: &VersionRow,
    selection: &ResolvedSaveAsSelection,
) -> Result<BuiltSaveAsFiles, ApiError> {
    let files = crate::preview::load_version_preview_files(state.library.root(), version)?;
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

    let summary =
        crate::assets::frames::summarize(&frame_map, &sequences, default_sequence.as_deref());
    let mut file_refs = Vec::with_capacity(frame_specs.len());
    let mut placed_blobs = Vec::with_capacity(frame_specs.len());
    let mut created_blob_count = 0u32;
    let mut total_bytes = 0u64;
    for (slot, spec) in frame_specs.iter().enumerate() {
        if crate::jobs::is_cancel_requested(state, &job.job_id) {
            let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
            return Err(crate::jobs::job_cancelled_error(&job.job_id));
        }
        let source_file = find_source_file(
            &files,
            spec.source_frame.source_file,
            spec.source_frame.source_file_ordinal,
        )
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "save_as source file disappeared"))?;
        let selected = crate::preview::SelectedFrame::from_frame(&spec.source_frame, None);
        let canvas = crate::preview::render_frame_canvas(source_file, &selected)?;
        let png = crate::preview::processor::encode_rgba_png(
            spec.display_size.width,
            spec.display_size.height,
            &canvas,
        )?;
        if png.len() as u64 > shiori_api::MAX_EXPORT_OUTPUT_FILE_BYTES {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "generated frame PNG exceeds size limit",
            ));
        }
        let temp_path = derived_dir.join(format!("frame-{slot:04}.png"));
        write_temp_png(&temp_path, &png)?;
        let staged = crate::storage::blob::stage_source_file(
            state.library.root(),
            &temp_path,
            spec.name.clone(),
        )?;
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
pub(super) fn build_save_as_timed_files(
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
    let (actual_blob_sha, _) = crate::preview::media::file_sha256(&blob_path).map_err(|error| {
        crate::storage::db::internal_error("save_as source blob hash", format!("{error}"))
    })?;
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
            crate::storage::db::map_db(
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
            if crate::jobs::is_cancel_requested(state, &job.job_id) {
                Err(crate::jobs::job_cancelled_error(&job.job_id))
            } else {
                Ok(())
            }
        },
        |source| {
            if crate::jobs::is_cancel_requested(state, &job.job_id) {
                return Err(crate::jobs::job_cancelled_error(&job.job_id));
            }
            let decode_index = source.frame.decode_index;
            let slots = groups.get(&decode_index).ok_or_else(|| {
                crate::storage::db::internal_error(
                    "timed save-as",
                    "extracted source frame has no target",
                )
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
            let png = crate::preview::processor::encode_rgba_png(
                pixels.width,
                pixels.height,
                &pixels.rgba,
            )?;
            if png.len() as u64 > shiori_api::MAX_EXPORT_OUTPUT_FILE_BYTES {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "generated frame PNG exceeds size limit",
                ));
            }
            let sha256 = sha256_hex(&png);
            let size_bytes = png.len() as u64;
            for &slot in slots {
                if crate::jobs::is_cancel_requested(state, &job.job_id) {
                    return Err(crate::jobs::job_cancelled_error(&job.job_id));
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
        if crate::jobs::is_cancel_requested(state, &job.job_id) {
            let _ = fs::remove_dir_all(&derived_dir);
            return Err(crate::jobs::job_cancelled_error(&job.job_id));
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
        let staged = crate::storage::blob::stage_source_file(
            state.library.root(),
            &slot_output.path,
            name.clone(),
        )?;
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
    let summary = crate::assets::frames::summarize(&frame_map, &sequences, Some("default"));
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
        .map_err(|error| crate::storage::db::internal_error("tools encode", error))?;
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

pub(super) fn classify_save_as_failure(error: &ApiError) -> Option<(String, Option<Value>)> {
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
