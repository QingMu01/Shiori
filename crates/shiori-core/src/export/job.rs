//! The export job runner (`JobRunner` impl) driving stage, verify and publish.

use std::fs::{self};
use std::path::PathBuf;
use std::sync::Arc;

use rusqlite::params;
use serde_json::Value;
use shiori_api::{
    ApiError, EXPORT_MANIFEST_SCHEMA, ErrorCode, ExportJobItemResult, ExportManifest,
    ExportManifestItem, ExportMode,
};

use super::deliveries::load_delivery_by_job;
use super::finalize::{
    export_cancel_requested, finalize_export_cancellation, finalize_export_delivered,
    finalize_export_failure, handle_recovery, results_from_delivery_rows, save_manifest_window,
};
use super::job_items::{ExportProcessorBudget, load_delivery_items, process_export_item};
use super::staging::{
    STAGING_PREFIX, cleanup_own_staging, cleanup_working_dirs, derived_export_job_dir,
    stage_export_dir,
};
use super::verify::{
    apply_verification_failure_to_results, publish_precheck_reason, recheck_assets_before_publish,
};
use crate::jobs::{ClaimedJob, JobRunner};
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

fn run_export_job_inner(state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
    let (delivery, rows) = {
        let conn = state.db.lock();
        let delivery = load_delivery_by_job(&conn, &job.job_id)?.ok_or_else(|| {
            crate::storage::db::internal_error("export job delivery", "delivery record is missing")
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
    fs::create_dir_all(&outputs_dir).map_err(|error| {
        crate::storage::db::internal_error("export derived dir", format!("failed: {error}"))
    })?;
    {
        let now_text = now_rfc3339();
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        crate::storage::db::map_db(
            "export delivery running update",
            tx.execute(
                "UPDATE export_deliveries
                 SET status = 'running', started_at = COALESCE(started_at, ?1)
                 WHERE delivery_id = ?2 AND status IN ('queued', 'running')",
                params![now_text, delivery.delivery_id],
            ),
        )?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }
    let mode = match job.payload.get("mode").and_then(Value::as_str) {
        Some("frames") => ExportMode::Frames,
        Some("source_files") => ExportMode::SourceFiles,
        Some("timed_frames") => ExportMode::TimedFrames,
        _ => {
            return Err(crate::storage::db::internal_error(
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
                return Err(crate::jobs::job_cancelled_error(&job.job_id));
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
        crate::jobs::update_job_payload_u64(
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
        crate::export::manifest::canonical_manifest_bytes(&manifest)?;
    let manifest_json = String::from_utf8(manifest_bytes.clone()).map_err(|_| {
        crate::storage::db::internal_error("manifest utf8", "canonical manifest is not UTF-8")
    })?;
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
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        save_manifest_window(
            &tx,
            &delivery,
            &manifest_sha256,
            manifest_size_bytes,
            &manifest_json,
            &results,
            &now_text,
        )?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }
    let stage_delay = crate::process::fault::export_stage_delay();
    if !stage_delay.is_zero() {
        std::thread::sleep(stage_delay);
    }
    crate::process::fault::export_stage_gate(&job.job_id, job.attempts);
    let Some(target_parent) = target.parent() else {
        return Err(crate::storage::db::internal_error(
            "export target",
            "target has no parent",
        ));
    };
    let staging = target_parent.join(format!("{STAGING_PREFIX}{}.tmp", delivery.delivery_id));
    match fs::symlink_metadata(&staging) {
        Ok(_) => {
            return Err(crate::storage::db::internal_error(
                "export staging",
                "staging directory already exists",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(crate::storage::db::internal_error(
                "export staging",
                "failed to inspect staging directory",
            ));
        }
    }
    fs::create_dir(&staging).map_err(|error| {
        crate::storage::db::internal_error("export staging create", format!("{error}"))
    })?;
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
    crate::process::fault::trigger("export.after_staging_before_rename");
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
    match crate::storage::fsutil::rename_dir_noreplace(&staging, &target) {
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
    crate::process::fault::trigger("export.after_rename_before_delivery_commit");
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
                && !crate::jobs::is_cancel_requested(state, &job.job_id) =>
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
    crate::jobs::register_runner(Arc::new(ExportAssetsRunner));
}

impl JobRunner for ExportAssetsRunner {
    fn kind(&self) -> &'static str {
        "export_assets"
    }

    fn run(&self, state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
        run_export_job(state, job)
    }
}
