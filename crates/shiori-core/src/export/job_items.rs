//! Per-item export processing inside the export job.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, ExportFormat, ExportItemStatus, ExportJobItemResult, ExportManifestItem,
    ExportManifestOutput, ExportManifestTimedFrame, ExportManifestTimedFrames, ExportMode,
    ExportOutputSourceFile, ExportToolRef, FileRole, MAX_EXPORT_OUTPUT_FILE_BYTES,
    MAX_EXPORT_TOTAL_BYTES, Size, TimedSamplingPlan, TimedSamplingSpec,
};

use super::EXPORT_PROCESSOR_TIMEOUT;
use super::finalize::export_cancel_requested;
use crate::assets;
use crate::export::manifest::{ResolvedExportSelection, SelectedOutputFrame, VersionManifestParts};
use crate::preview::PreviewFilePixels;
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// Export job runner and publish/recovery flow
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub(super) struct DeliveryItemRow {
    pub(super) index: u32,
    pub(super) asset_id: String,
    pub(super) version_id: String,
    pub(super) bind_current: bool,
    selection_json: String,
    pub(super) status: String,
    pub(super) output_count: i64,
    pub(super) output_bytes: i64,
    pub(super) error_json: Option<String>,
}

pub(super) fn load_delivery_items(
    conn: &Connection,
    delivery_id: &str,
) -> Result<Vec<DeliveryItemRow>, ApiError> {
    let mut statement = crate::storage::db::map_db(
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
    crate::storage::db::map_db("delivery items query", mapped)
}

#[derive(Clone, Copy)]
pub(super) struct ExportProcessorBudget {
    base_elapsed_ms: u64,
    timeout_ms: u64,
    started_at: Instant,
    synthetic_elapsed_ms: u64,
    step_ms: Option<u64>,
}

impl ExportProcessorBudget {
    pub(super) fn new(base_elapsed_ms: u64) -> Self {
        let timeout = crate::process::fault::export_processor_timeout_override()
            .unwrap_or(EXPORT_PROCESSOR_TIMEOUT);
        Self {
            base_elapsed_ms,
            timeout_ms: timeout.as_millis().min(u128::from(u64::MAX)) as u64,
            started_at: Instant::now(),
            synthetic_elapsed_ms: 0,
            step_ms: crate::process::fault::export_processor_step_override(),
        }
    }

    pub(super) fn elapsed_ms(&self) -> u64 {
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
        let delay = crate::process::fault::export_processor_delay();
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        self.check(item)
    }
}

pub(super) struct ItemOutcome {
    pub(super) result: ExportJobItemResult,
    pub(super) manifest_item: Option<ExportManifestItem>,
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
            crate::storage::db::internal_error("export candidate dir", format!("failed: {error}"))
        })?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options.open(path).map_err(|error| {
        crate::storage::db::internal_error("export candidate create", format!("{error}"))
    })?;
    file.write_all(bytes).map_err(|error| {
        crate::storage::db::internal_error("export candidate write", format!("{error}"))
    })?;
    file.sync_all().map_err(|error| {
        crate::storage::db::internal_error("export candidate sync", format!("{error}"))
    })?;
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
    let package_mode = crate::export::manifest::is_package_version(&version);

    let files = if version.frame_map.mode == shiori_api::FrameStructureMode::None {
        Vec::new()
    } else {
        crate::preview::load_version_preview_files(state.library.root(), &version)?
    };
    let parts: VersionManifestParts =
        crate::export::manifest::compute_version_parts(&version, &files)?;
    let mut outputs: Vec<ExportManifestOutput> = Vec::new();
    let mut item_output_bytes = 0u64;
    let mut next_output_index = output_index_start;
    let mut timed_frames_manifest: Option<ExportManifestTimedFrames> = None;
    let processor: shiori_api::ExportManifestProcessor = match mode {
        ExportMode::Frames => {
            let stored_selection: Value = serde_json::from_str(&item.selection_json)
                .map_err(|error| crate::storage::db::internal_error("selection decode", error))?;
            let resolved = ResolvedExportSelection::from_stored_json(&stored_selection)?;
            let selected: Vec<SelectedOutputFrame> =
                crate::export::manifest::selected_output_frames(&resolved, &version)?;
            let total = selected.len() as u32;
            for (output_position, selection) in selected.iter().enumerate() {
                budget.check(item)?;
                if export_cancel_requested(state, job_id) {
                    return Err(crate::jobs::job_cancelled_error(job_id));
                }
                let info = parts.frames.get(&selection.frame_key).ok_or_else(|| {
                    crate::storage::db::internal_error("frame lookup", "frame missing")
                })?;
                let file = find_preview_file(
                    &files,
                    info.selected.source_file,
                    info.selected.source_file_ordinal,
                )
                .ok_or_else(|| {
                    crate::storage::db::internal_error("file lookup", "source file missing")
                })?;
                let canvas = crate::preview::render_frame_canvas(file, &info.selected)?;
                let png = crate::preview::processor::encode_rgba_png(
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
                let path = crate::export::manifest::frame_output_path(
                    item.index,
                    output_position as u32,
                    total,
                );
                let candidate_path = outputs_dir.join(&path);
                write_candidate_file(&candidate_path, &png)?;
                let disk_bytes = fs::read(&candidate_path).map_err(|error| {
                    crate::storage::db::internal_error("export candidate read", format!("{error}"))
                })?;
                if disk_bytes != png {
                    return Err(verification_error(item, &path, "sha256"));
                }
                let size_bytes = disk_bytes.len() as u64;
                let sha256 = sha256_hex(&disk_bytes);
                if crate::export::manifest::verify_png_no_ancillary(&disk_bytes).is_err() {
                    return Err(verification_error(item, &path, "chunks"));
                }
                let decoded = crate::preview::media::decode_png_bytes(&disk_bytes)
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
                outputs.push(crate::export::manifest::frame_output_entry(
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
            crate::export::manifest::frame_processor(resolved.manifest_params())
        }
        ExportMode::SourceFiles => {
            for (file_ref_index, file_ref) in version.file_refs.iter().enumerate() {
                budget.check(item)?;
                if export_cancel_requested(state, job_id) {
                    return Err(crate::jobs::job_cancelled_error(job_id));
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
                let blob_path =
                    crate::storage::blob::blob_path(state.library.root(), &file_ref.blob_sha256);
                let bytes = fs::read(&blob_path).map_err(|error| {
                    crate::storage::db::internal_error(
                        "export source blob read",
                        format!("{error}"),
                    )
                })?;
                let size_bytes = bytes.len() as u64;
                let sha256 = sha256_hex(&bytes);
                let path = if package_mode {
                    let relative = file_ref
                        .relative_path
                        .clone()
                        .unwrap_or_else(|| file_ref.name.clone());
                    let path = crate::export::manifest::package_output_path(item.index, &relative)?;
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
                    crate::export::manifest::source_output_path(item.index, file_ref_index as u32)
                };
                if size_bytes != file_ref.size_bytes || sha256 != file_ref.blob_sha256 {
                    return Err(verification_error(item, &path, "sha256"));
                }
                let candidate_path = outputs_dir.join(&path);
                write_candidate_file(&candidate_path, &bytes)?;
                let disk_bytes = fs::read(&candidate_path).map_err(|error| {
                    crate::storage::db::internal_error("export candidate read", format!("{error}"))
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
                outputs.push(crate::export::manifest::source_output_entry(
                    next_output_index,
                    path,
                    file_ref.mime.clone(),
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
                let mut processor = crate::export::manifest::package_processor(json!({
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
                crate::export::manifest::frame_processor(json!({
                    "format": ExportFormat::Png.as_str(),
                    "mode": ExportMode::SourceFiles.as_str(),
                }))
            }
        }
        ExportMode::TimedFrames => {
            let stored_selection: Value = serde_json::from_str(&item.selection_json)
                .map_err(|error| crate::storage::db::internal_error("selection decode", error))?;
            if stored_selection.get("scope").and_then(Value::as_str) != Some("timed") {
                return Err(crate::storage::db::internal_error(
                    "timed export selection",
                    "stored timed selection scope is invalid",
                ));
            }
            let timed_value = stored_selection.get("timed").cloned().ok_or_else(|| {
                crate::storage::db::internal_error(
                    "timed export selection",
                    "stored timed spec is missing",
                )
            })?;
            let spec: TimedSamplingSpec = serde_json::from_value(timed_value)
                .map_err(|error| crate::storage::db::internal_error("timed spec decode", error))?;
            let stored_plan_value = stored_selection.get("plan").cloned().ok_or_else(|| {
                crate::storage::db::internal_error(
                    "timed export selection",
                    "stored timed plan is missing",
                )
            })?;
            let stored_plan: TimedSamplingPlan = serde_json::from_value(stored_plan_value)
                .map_err(|error| crate::storage::db::internal_error("timed plan decode", error))?;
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
            let (actual_sha, _) =
                crate::preview::media::file_sha256(&blob_path).map_err(|error| {
                    crate::storage::db::internal_error(
                        "export source blob hash",
                        format!("{error}"),
                    )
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
                        return Err(crate::jobs::job_cancelled_error(job_id));
                    }
                    Ok(())
                },
                |source| {
                    budget_ref.check(item)?;
                    if export_cancel_requested(state, job_id) {
                        return Err(crate::jobs::job_cancelled_error(job_id));
                    }
                    let decode_index = source.frame.decode_index;
                    let slots = groups.get(&decode_index).ok_or_else(|| {
                        crate::storage::db::internal_error(
                            "timed export",
                            "extracted source frame has no target",
                        )
                    })?;
                    let canvas = &source.pixels;
                    let png = crate::preview::processor::encode_rgba_png(
                        canvas.width,
                        canvas.height,
                        &canvas.rgba,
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
                    for &slot in slots {
                        budget_ref.check(item)?;
                        if export_cancel_requested(state, job_id) {
                            return Err(crate::jobs::job_cancelled_error(job_id));
                        }
                        let path =
                            crate::export::manifest::timed_output_path(item.index, slot as u32);
                        let candidate_path = outputs_dir.join(&path);
                        write_candidate_file(&candidate_path, &png)?;
                        let disk_bytes = fs::read(&candidate_path).map_err(|error| {
                            crate::storage::db::internal_error(
                                "export candidate read",
                                format!("{error}"),
                            )
                        })?;
                        if disk_bytes != png {
                            return Err(verification_error(item, &path, "sha256"));
                        }
                        let size_bytes = disk_bytes.len() as u64;
                        let sha256 = sha256_hex(&disk_bytes);
                        if crate::export::manifest::verify_png_no_ancillary(&disk_bytes).is_err() {
                            return Err(verification_error(item, &path, "chunks"));
                        }
                        let decoded = crate::preview::media::decode_png_bytes(&disk_bytes)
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
                    return Err(crate::storage::db::internal_error(
                        "timed export",
                        "extracted source frame is missing",
                    ));
                };
                let output_index = output_base.saturating_add(slot as u32);
                outputs.push(crate::export::manifest::frame_output_entry(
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
    let source = crate::export::manifest::manifest_source(&item.asset_id, &version, asset_class);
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
pub(super) fn process_export_item(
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
