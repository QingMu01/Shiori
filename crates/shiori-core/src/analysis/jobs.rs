//! Analysis job recovery, result building, finalization and reconciliation.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    AnalysisBatchCounts, AnalysisBatchJobResult, AnalysisBatchUnitOutcome, ApiError, ErrorCode,
    JobResult,
};

use super::policy::parse_task_kind;
use super::settle::unit_outcome;
use super::unit_snapshot::load_unit_by_id;
use super::{decode_unit_error, unit_error, unit_error_json};
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

const JOB_RESULT_MAX_ITEMS: usize = 200;

pub(crate) fn recover_analysis(state: &CoreState) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let running_ids: Vec<i64> = {
        let mut statement = crate::storage::db::map_db(
            "recover running units prepare",
            tx.prepare(
                "SELECT unit_id FROM analysis_units WHERE status = 'running' ORDER BY unit_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, i64>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("recover running units", rows)?
    };
    for unit_id in running_ids {
        let Some(unit) = load_unit_by_id(&tx, unit_id)? else {
            continue;
        };
        let error = unit_error(
            "result_unknown",
            "provider call result unknown after restart",
        );
        crate::storage::db::map_db(
            "recover unit fail",
            tx.execute(
                "UPDATE analysis_units
                 SET status = 'failed', wait_reason = NULL, error_json = ?1,
                     finished_at = ?2, updated_at = ?2
                 WHERE unit_id = ?3 AND status = 'running'",
                params![unit_error_json(&error), now_text, unit_id],
            ),
        )?;
        crate::storage::db::map_db(
            "recover usage unknown",
            tx.execute(
                "UPDATE analysis_usage
                 SET status = 'unknown', settled_at = ?1, failure_reason = 'result_unknown'
                 WHERE unit_id = ?2 AND status = 'reserved'",
                params![now_text, unit_id],
            ),
        )?;
        let outcome_value = unit_outcome(
            &unit.asset_id,
            &unit.version_id,
            &unit.frame_key,
            Some(unit.unit_id),
            "failed",
            None,
            Some(&error),
            unit.provider_id.as_deref(),
            unit.model.as_deref(),
        );
        crate::jobs::mark_items_for_unit(
            &tx,
            unit.unit_id.max(0) as u64,
            "failed",
            &outcome_value,
            &now_text,
        )?;
    }
    crate::storage::db::map_db(
        "recover reserved usage",
        tx.execute(
            "UPDATE analysis_usage
             SET status = 'unknown', settled_at = ?1, failure_reason = 'result_unknown'
             WHERE status = 'reserved'",
            params![now_text],
        ),
    )?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn set_job_item_failed(
    conn: &Connection,
    job_id: &str,
    item_index: u32,
    outcome: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let result_json = serde_json::to_string(outcome)
        .map_err(|error| crate::storage::db::internal_error("job item result encode", error))?;
    let changed = crate::storage::db::map_db(
        "job item waiting update",
        conn.execute(
            "UPDATE job_items
             SET status = 'failed', result_json = ?1, updated_at = ?2
             WHERE job_id = ?3 AND item_index = ?4 AND status = 'pending'",
            params![result_json, now_text, job_id, item_index],
        ),
    )?;
    if changed > 0 {
        crate::jobs::refresh_job_progress(conn, job_id, now_text)?;
    }
    Ok(())
}

fn build_analysis_job_result(
    conn: &Connection,
    job_id: &str,
    payload: &Value,
) -> Result<Value, ApiError> {
    let task_kind = payload
        .get("task_kind")
        .and_then(Value::as_str)
        .and_then(parse_task_kind)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "analysis job payload is invalid"))?;
    let reused = payload
        .get("reused_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut statement = crate::storage::db::map_db(
        "analysis job items prepare",
        conn.prepare(
            "SELECT item_index, payload_json, status, result_json FROM job_items
             WHERE job_id = ?1 ORDER BY item_index ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![job_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("analysis job items", rows)?;
    drop(statement);
    let mut outcomes: Vec<AnalysisBatchUnitOutcome> = Vec::with_capacity(rows.len());
    for (index, payload_text, status, result_text) in rows {
        let item_payload: Value = serde_json::from_str(&payload_text).unwrap_or(Value::Null);
        let outcome = match result_text {
            Some(text) => serde_json::from_str::<AnalysisBatchUnitOutcome>(&text).ok(),
            None => None,
        };
        let outcome = outcome.unwrap_or_else(|| AnalysisBatchUnitOutcome {
            asset_id: item_payload
                .get("asset_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            version_id: item_payload
                .get("version_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            frame_key: item_payload
                .get("frame_key")
                .and_then(Value::as_str)
                .filter(|key| !key.is_empty())
                .map(str::to_string),
            unit_id: item_payload.get("unit_id").and_then(Value::as_u64),
            status: if status == "succeeded" {
                "succeeded".to_string()
            } else {
                "failed".to_string()
            },
            wait_reason: None,
            error: Some(unit_error(
                "result_missing",
                format!("job item {index} has no recorded outcome"),
            )),
            provider_id: item_payload
                .get("provider_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            model: item_payload
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
        outcomes.push(outcome);
    }
    outcomes.sort_by(|a, b| {
        a.asset_id
            .cmp(&b.asset_id)
            .then_with(|| a.version_id.cmp(&b.version_id))
            .then_with(|| a.frame_key.cmp(&b.frame_key))
            .then_with(|| a.unit_id.cmp(&b.unit_id))
    });
    let total = outcomes.len() as u64;
    let succeeded = outcomes
        .iter()
        .filter(|outcome| outcome.status == "succeeded")
        .count() as u64;
    let waiting = outcomes
        .iter()
        .filter(|outcome| outcome.status == "waiting")
        .count() as u64;
    let failed = total.saturating_sub(succeeded).saturating_sub(waiting);
    let items_truncated = outcomes.len() > JOB_RESULT_MAX_ITEMS;
    if items_truncated {
        outcomes.truncate(JOB_RESULT_MAX_ITEMS);
    }
    let job_result = AnalysisBatchJobResult {
        task_kind,
        counts: AnalysisBatchCounts {
            total,
            succeeded,
            failed,
            waiting,
            reused,
        },
        items: outcomes,
        items_truncated,
    };
    serde_json::to_value(JobResult::AnalysisBatch(job_result))
        .map_err(|error| crate::storage::db::internal_error("job result encode", error))
}

fn finalize_analysis_job(
    conn: &Connection,
    job_id: &str,
    payload: &Value,
    now_text: &str,
    cancelled: bool,
) -> Result<(), ApiError> {
    let result_value = build_analysis_job_result(conn, job_id, payload)?;
    if cancelled {
        crate::jobs::mark_job_cancelled(conn, job_id, Some(&result_value), now_text)?;
    } else {
        crate::jobs::finish_job(conn, job_id, Some(&result_value), None, now_text)?;
    }
    Ok(())
}

/// Closes a cancelled analysis job: queued units become skipped and pending
/// job items become failed (`job_cancelled`) before the result summary is
/// built from all persisted item outcomes (including prior successes).
pub(crate) fn finalize_cancelled_analysis_job_tx(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<Value, ApiError> {
    crate::jobs::cancel_queued_analysis_units(conn, job_id, now_text)?;
    let cancel_error = unit_error("job_cancelled", "job cancelled");
    crate::jobs::fail_pending_items_quiet(conn, job_id, now_text, |_item_index, payload| {
        let outcome = unit_outcome(
            payload
                .get("asset_id")
                .and_then(Value::as_str)
                .unwrap_or(""),
            payload
                .get("version_id")
                .and_then(Value::as_str)
                .unwrap_or(""),
            payload
                .get("frame_key")
                .and_then(Value::as_str)
                .unwrap_or(""),
            payload.get("unit_id").and_then(Value::as_i64),
            "failed",
            None,
            Some(&cancel_error),
            None,
            None,
        );
        serde_json::to_value(&outcome)
            .map_err(|error| crate::storage::db::internal_error("job item result encode", error))
    })?;
    let payload_json: Option<String> = crate::storage::db::map_db(
        "analysis job payload read",
        conn.query_row(
            "SELECT payload_json FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(payload_json) = payload_json else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    let payload: Value = serde_json::from_str(&payload_json)
        .map_err(|error| crate::storage::db::internal_error("job payload decode", error))?;
    build_analysis_job_result(conn, job_id, &payload)
}

pub(super) fn reconcile_jobs(state: &CoreState) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let jobs_list: Vec<(String, String, String, i64, i64, Option<String>)> = {
        let mut statement = crate::storage::db::map_db(
            "analysis jobs reconcile prepare",
            tx.prepare(
                "SELECT job_id, status, payload_json, progress_completed, progress_total,
                        cancel_requested_at
                 FROM jobs
                 WHERE kind = 'analysis_batch' AND status IN ('queued', 'running')
                 ORDER BY created_at ASC, rowid ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("analysis jobs reconcile", rows)?
    };
    for (job_id, status, payload_text, completed, total, cancel_requested_at) in jobs_list {
        let payload: Value = serde_json::from_str(&payload_text).unwrap_or(Value::Null);
        let cancel_requested = cancel_requested_at.is_some();
        if status == "queued" {
            if cancel_requested {
                let result_value = finalize_cancelled_analysis_job_tx(&tx, &job_id, &now_text)?;
                crate::jobs::mark_job_cancelled(&tx, &job_id, Some(&result_value), &now_text)?;
                continue;
            }
            crate::storage::db::map_db(
                "analysis job promote",
                tx.execute(
                    "UPDATE jobs
                     SET status = 'running', started_at = COALESCE(started_at, ?1),
                         attempts = attempts + 1, updated_at = ?1
                     WHERE job_id = ?2 AND status = 'queued'",
                    params![now_text, job_id],
                ),
            )?;
            let attempt: i64 = crate::storage::db::map_db(
                "analysis job attempt read",
                tx.query_row(
                    "SELECT attempts FROM jobs WHERE job_id = ?1",
                    params![job_id],
                    |row| row.get(0),
                ),
            )?;
            crate::jobs::record_job_history(
                &tx,
                &job_id,
                &now_text,
                "started",
                &json!({ "attempt": attempt.max(0) }),
            )?;
            crate::storage::store::insert_event(
                &tx,
                "job.updated",
                &now_text,
                &json!({
                    "job_id": job_id,
                    "status": "running",
                    "progress": { "completed": completed.max(0), "total": total.max(0) },
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        }
        let pending_before = crate::jobs::pending_job_items(&tx, &job_id)?;
        let mut had_unstarted = false;
        for (_, _, unit_id) in &pending_before {
            match unit_id {
                None => had_unstarted = true,
                Some(unit_id) => {
                    if let Some(unit) = load_unit_by_id(&tx, *unit_id as i64)?
                        && unit.status == "queued"
                    {
                        had_unstarted = true;
                    }
                }
            }
        }
        let cancel_skipped_before: i64 = crate::storage::db::map_db(
            "analysis cancel skipped count",
            tx.query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE job_id = ?1 AND status = 'skipped'
                   AND error_json LIKE '%job_cancelled%'",
                params![job_id],
                |row| row.get(0),
            ),
        )?;
        if cancel_requested {
            crate::jobs::cancel_queued_analysis_units(&tx, &job_id, &now_text)?;
        }
        let pending = crate::jobs::pending_job_items(&tx, &job_id)?;
        for (item_index, _payload, unit_id) in pending {
            let Some(unit_id) = unit_id else {
                let outcome = unit_outcome(
                    "",
                    "",
                    "",
                    None,
                    "failed",
                    None,
                    Some(&unit_error("unit_missing", "analysis unit is missing")),
                    None,
                    None,
                );
                set_job_item_failed(&tx, &job_id, item_index, &outcome, &now_text)?;
                continue;
            };
            let Some(unit) = load_unit_by_id(&tx, unit_id as i64)? else {
                let outcome = unit_outcome(
                    "",
                    "",
                    "",
                    Some(unit_id as i64),
                    "failed",
                    None,
                    Some(&unit_error("unit_missing", "analysis unit is missing")),
                    None,
                    None,
                );
                set_job_item_failed(&tx, &job_id, item_index, &outcome, &now_text)?;
                continue;
            };
            if cancel_requested
                && unit.status == "skipped"
                && unit
                    .error_json
                    .as_deref()
                    .is_some_and(|text| text.contains("job_cancelled"))
            {
                let error = unit_error("job_cancelled", "job cancelled");
                let outcome = unit_outcome(
                    &unit.asset_id,
                    &unit.version_id,
                    &unit.frame_key,
                    Some(unit.unit_id),
                    "failed",
                    None,
                    Some(&error),
                    unit.provider_id.as_deref(),
                    unit.model.as_deref(),
                );
                set_job_item_failed(&tx, &job_id, item_index, &outcome, &now_text)?;
                continue;
            }
            match unit.status.as_str() {
                "succeeded" => {
                    let outcome = unit_outcome(
                        &unit.asset_id,
                        &unit.version_id,
                        &unit.frame_key,
                        Some(unit.unit_id),
                        "succeeded",
                        None,
                        None,
                        unit.provider_id.as_deref(),
                        unit.model.as_deref(),
                    );
                    crate::jobs::mark_items_for_unit(
                        &tx,
                        unit.unit_id.max(0) as u64,
                        "succeeded",
                        &outcome,
                        &now_text,
                    )?;
                }
                "failed" | "unknown" => {
                    let error = decode_unit_error(unit.error_json.as_deref())
                        .unwrap_or_else(|| unit_error("result_unknown", "analysis unit failed"));
                    let outcome = unit_outcome(
                        &unit.asset_id,
                        &unit.version_id,
                        &unit.frame_key,
                        Some(unit.unit_id),
                        "failed",
                        None,
                        Some(&error),
                        unit.provider_id.as_deref(),
                        unit.model.as_deref(),
                    );
                    crate::jobs::mark_items_for_unit(
                        &tx,
                        unit.unit_id.max(0) as u64,
                        "failed",
                        &outcome,
                        &now_text,
                    )?;
                }
                "skipped" => {
                    let error = decode_unit_error(unit.error_json.as_deref())
                        .unwrap_or_else(|| unit_error("input_changed", "analysis input changed"));
                    let outcome = unit_outcome(
                        &unit.asset_id,
                        &unit.version_id,
                        &unit.frame_key,
                        Some(unit.unit_id),
                        "stale",
                        None,
                        Some(&error),
                        unit.provider_id.as_deref(),
                        unit.model.as_deref(),
                    );
                    crate::jobs::mark_items_for_unit(
                        &tx,
                        unit.unit_id.max(0) as u64,
                        "failed",
                        &outcome,
                        &now_text,
                    )?;
                }
                "queued" | "running" => {}
                _ => {}
            }
        }
        let remaining = crate::jobs::pending_job_items(&tx, &job_id)?;
        if remaining.is_empty() {
            let cancel_skipped_now: i64 = crate::storage::db::map_db(
                "analysis cancel skipped count final",
                tx.query_row(
                    "SELECT COUNT(*) FROM analysis_units
                     WHERE job_id = ?1 AND error_json LIKE '%job_cancelled%'",
                    params![job_id],
                    |row| row.get(0),
                ),
            )?;
            let should_cancel = cancel_requested
                && (had_unstarted || cancel_skipped_before > 0 || cancel_skipped_now > 0);
            finalize_analysis_job(&tx, &job_id, &payload, &now_text, should_cancel)?;
            continue;
        }
        let mut waiting_outcomes: Vec<(u32, Value)> = Vec::new();
        let mut all_waiting = true;
        for (item_index, _payload, unit_id) in &remaining {
            let Some(unit_id) = unit_id else {
                all_waiting = false;
                break;
            };
            let Some(unit) = load_unit_by_id(&tx, *unit_id as i64)? else {
                all_waiting = false;
                break;
            };
            if unit.status == "queued"
                && let Some(reason) = unit.wait_reason.as_deref()
            {
                let outcome = unit_outcome(
                    &unit.asset_id,
                    &unit.version_id,
                    &unit.frame_key,
                    Some(unit.unit_id),
                    "waiting",
                    Some(reason),
                    None,
                    unit.provider_id.as_deref(),
                    unit.model.as_deref(),
                );
                waiting_outcomes.push((*item_index, outcome));
            } else {
                all_waiting = false;
                break;
            }
        }
        if all_waiting {
            for (item_index, outcome) in waiting_outcomes {
                set_job_item_failed(&tx, &job_id, item_index, &outcome, &now_text)?;
            }
            finalize_analysis_job(&tx, &job_id, &payload, &now_text, false)?;
        }
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}
