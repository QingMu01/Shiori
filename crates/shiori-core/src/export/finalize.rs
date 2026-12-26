//! Job finalization: cancelled / failed / delivered outcomes, recovery and audit owner.

use std::fs::{self};
use std::path::PathBuf;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, DeliveryStatus, EXPORT_MANIFEST_SCHEMA, ErrorCode, ExportItemStatus,
    ExportJobItemResult, ExportJobResult, ExportManifest, JobResult,
};

use super::deliveries::DeliveryRow;
use super::job_items::{DeliveryItemRow, load_delivery_items};
use super::staging::{cleanup_working_dirs, derived_export_job_dir};
use super::verify::verify_published_target;
use crate::jobs::ClaimedJob;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

pub(super) fn results_from_delivery_rows(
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
        if let Some(row) = crate::process::sessions::find_session_by_id(conn, session_id)? {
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
        principal_id: Some(crate::process::sessions::ADMIN_PRINCIPAL_ID.to_string()),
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
) -> crate::storage::store::AuditRecord<'a> {
    crate::storage::store::AuditRecord {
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
            .map_err(|error| crate::storage::db::internal_error("job item result encode", error))?;
        if result.ok {
            crate::jobs::mark_item_succeeded(
                conn,
                job_id,
                result.index,
                Some(&result.asset_id),
                &value,
                now_text,
            )?;
        } else {
            crate::jobs::mark_item_failed(conn, job_id, result.index, &value, now_text)?;
        }
    }
    let pending = crate::jobs::pending_job_items(conn, job_id)?;
    if !pending.is_empty() {
        let fallback_value = serde_json::to_value(ApiError::new(
            ErrorCode::JobFailed,
            fallback_error.message.clone(),
        ))
        .unwrap_or_else(|_| json!({ "code": "job_failed" }));
        for (index, _, _) in pending {
            crate::jobs::mark_item_failed(conn, job_id, index, &fallback_value, now_text)?;
        }
    }
    Ok(())
}

pub(super) fn save_manifest_window(
    conn: &Connection,
    delivery: &DeliveryRow,
    manifest_sha256: &str,
    manifest_size_bytes: u64,
    manifest_json: &str,
    results: &[ExportJobItemResult],
    now_text: &str,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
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
                    .map_err(|err| crate::storage::db::internal_error("item error encode", err))?,
            ),
            None => None,
        };
        crate::storage::db::map_db(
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
        .map_err(|error| crate::storage::db::internal_error("job result encode", error))?;
    let error_json = serde_json::to_string(cancel_error)
        .map_err(|error| crate::storage::db::internal_error("job error encode", error))?;
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let owner = load_worker_owner(&tx, delivery)?;
    crate::storage::db::map_db(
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
    crate::storage::db::map_db(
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
    crate::storage::store::insert_audit(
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
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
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
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::jobs::mark_job_cancelled(&tx, &job.job_id, Some(&result_value), &now_text)?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

pub(super) fn export_cancel_requested(state: &CoreState, job_id: &str) -> bool {
    crate::jobs::is_cancel_requested(state, job_id)
}

pub(super) fn finalize_export_cancellation(
    state: &CoreState,
    job: &ClaimedJob,
    delivery: &DeliveryRow,
    rows: &[DeliveryItemRow],
) -> Result<(), ApiError> {
    let cancel_error = crate::jobs::job_failed_error(&job.job_id, "job_cancelled");
    let results = results_from_delivery_rows(rows, &cancel_error);
    cleanup_working_dirs(state, &job.job_id, delivery);
    finalize_export_cancelled(state, job, delivery, results, &cancel_error)
}

pub(super) fn finalize_export_failure(
    state: &CoreState,
    job: &ClaimedJob,
    delivery: &DeliveryRow,
    reason: &str,
    results: Vec<ExportJobItemResult>,
    fallback_error: &ApiError,
) -> Result<(), ApiError> {
    let job_error = crate::jobs::job_failed_error(&job.job_id, reason);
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
        .map_err(|error| crate::storage::db::internal_error("job result encode", error))?;
    let error_json = serde_json::to_string(&job_error)
        .map_err(|error| crate::storage::db::internal_error("job error encode", error))?;
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let owner = load_worker_owner(&tx, delivery)?;
    crate::storage::db::map_db(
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
    crate::storage::db::map_db(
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
                    .map_err(|err| crate::storage::db::internal_error("item error encode", err))?,
            ),
            None => None,
        };
        crate::storage::db::map_db(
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
    crate::storage::store::insert_audit(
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
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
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
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::jobs::finish_job(
        &tx,
        &job.job_id,
        Some(&result_value),
        Some(&job_error),
        &now_text,
    )?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_export_delivered(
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
        .map_err(|error| crate::storage::db::internal_error("job result encode", error))?;
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let owner = load_worker_owner(&tx, delivery)?;
    crate::storage::db::map_db(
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
                    .map_err(|err| crate::storage::db::internal_error("item error encode", err))?,
            ),
            None => None,
        };
        crate::storage::db::map_db(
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
    crate::storage::store::insert_audit(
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
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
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
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::jobs::finish_job(&tx, &job.job_id, Some(&result_value), None, &now_text)?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

pub(super) fn handle_recovery(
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
