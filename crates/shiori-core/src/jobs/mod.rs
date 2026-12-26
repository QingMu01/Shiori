//! Persistent job records, job views and the long-running task handler hooks.
//!
//! Job runners register their kind-specific handler here; the worker claims
//! queued rows and dispatches them to the matching runner.

pub mod derived;
pub mod worker;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use shiori_api::{
    ApiError, CancelJobParams, DEFAULT_DIAGNOSE_LIMIT, DEFAULT_DIAGNOSE_STALE_AFTER_SECONDS,
    DiagnoseJobsParams, ErrorCode, GetJobParams, JobCancelOutcome, JobCancelResult,
    JobDiagnoseFinding, JobDiagnoseItem, JobDiagnoseOutbox, JobDiagnoseQueue, JobDiagnoseReconcile,
    JobDiagnoseResult, JobDiagnoseServer, JobHistoryEntry, JobKind, JobOwner, JobOwnerKind,
    JobProgress, JobResult, JobStatus, JobSummary, JobView, JobsListParams, JobsListResult,
    MAX_DIAGNOSE_LIMIT, MAX_DIAGNOSE_STALE_AFTER_SECONDS, MIN_DIAGNOSE_STALE_AFTER_SECONDS,
    PublishedJobOutput,
};

use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

#[derive(Debug, Clone)]
pub struct NewJob {
    pub job_id: String,
    pub kind: JobKind,
    pub owner_kind: JobOwnerKind,
    pub owner_session_id: Option<String>,
    pub library_visible: bool,
    pub total: u32,
    pub payload: Value,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct JobItemInput {
    pub index: u32,
    pub payload: Value,
}

#[derive(Debug, Clone)]
pub struct ClaimedJob {
    pub job_id: String,
    pub kind: JobKind,
    pub payload: Value,
    pub total: u32,
    pub attempts: u32,
}

#[derive(Debug, Clone)]
pub struct JobItemRow {
    pub index: u32,
    pub status: String,
    pub result: Option<Value>,
    pub asset_id: Option<String>,
}

pub trait JobRunner: Send + Sync {
    fn kind(&self) -> &'static str;
    fn run(&self, state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError>;
}

fn runner_registry() -> &'static Mutex<Vec<Arc<dyn JobRunner>>> {
    static REGISTRY: OnceLock<Mutex<Vec<Arc<dyn JobRunner>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

/// Registers a job runner before the worker starts. Re-registering the same
/// kind replaces the previous handler.
pub fn register_runner(runner: Arc<dyn JobRunner>) {
    let mut registry = runner_registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    registry.retain(|existing| existing.kind() != runner.kind());
    registry.push(runner);
}

pub fn find_runner(kind: &str) -> Option<Arc<dyn JobRunner>> {
    let registry = runner_registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    registry
        .iter()
        .find(|runner| runner.kind() == kind)
        .cloned()
}

/// Job kinds with a registered runner, plus `analysis_batch` which is driven
/// by the analysis scheduler rather than the worker runner registry.
pub fn registered_kinds() -> Vec<String> {
    let mut kinds: Vec<String> = {
        let registry = runner_registry()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        registry
            .iter()
            .map(|runner| runner.kind().to_string())
            .collect()
    };
    if !kinds.iter().any(|kind| kind == "analysis_batch") {
        kinds.push("analysis_batch".to_string());
    }
    kinds.sort();
    kinds.dedup();
    kinds
}

pub fn kind_as_str(kind: JobKind) -> &'static str {
    kind.as_str()
}

pub fn parse_kind(kind: &str) -> Option<JobKind> {
    match kind {
        "import_commit" => Some(JobKind::ImportCommit),
        "analysis_batch" => Some(JobKind::AnalysisBatch),
        "export_assets" => Some(JobKind::ExportAssets),
        "save_as" => Some(JobKind::SaveAs),
        "media_index" => Some(JobKind::MediaIndex),
        _ => None,
    }
}

pub fn status_as_str(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Queued => "queued",
        JobStatus::Running => "running",
        JobStatus::Succeeded => "succeeded",
        JobStatus::Partial => "partial",
        JobStatus::Failed => "failed",
        JobStatus::Cancelled => "cancelled",
    }
}

pub fn parse_status(status: &str) -> Option<JobStatus> {
    match status {
        "queued" => Some(JobStatus::Queued),
        "running" => Some(JobStatus::Running),
        "succeeded" => Some(JobStatus::Succeeded),
        "partial" => Some(JobStatus::Partial),
        "failed" => Some(JobStatus::Failed),
        "cancelled" => Some(JobStatus::Cancelled),
        _ => None,
    }
}

pub fn record_job_history(
    conn: &Connection,
    job_id: &str,
    at: &str,
    kind: &str,
    detail: &Value,
) -> Result<(), ApiError> {
    let detail_json = serde_json::to_string(detail)
        .map_err(|error| crate::storage::db::internal_error("job history detail encode", error))?;
    crate::storage::db::map_db(
        "job history insert",
        conn.execute(
            "INSERT INTO job_history(job_id, at, kind, detail_json) VALUES (?1, ?2, ?3, ?4)",
            params![job_id, at, kind, detail_json],
        ),
    )?;
    Ok(())
}

pub fn load_job_history(conn: &Connection, job_id: &str) -> Result<Vec<JobHistoryEntry>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "job history prepare",
        conn.prepare(
            "SELECT seq, at, kind, detail_json FROM job_history
             WHERE job_id = ?1 ORDER BY seq ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![job_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("job history query", rows)?;
    let mut entries = Vec::with_capacity(rows.len());
    for (seq, at, kind, detail_json) in rows {
        let detail: Value = serde_json::from_str(&detail_json)
            .unwrap_or_else(|_| Value::Object(Default::default()));
        entries.push(JobHistoryEntry {
            seq: seq.max(0) as u64,
            at,
            kind,
            detail,
        });
    }
    Ok(entries)
}

/// Persists a queued job and its pending items. Authority-mutating callers
/// such as import commit invoke this inside their short transaction.
pub fn insert_job(conn: &Connection, job: &NewJob, items: &[JobItemInput]) -> Result<(), ApiError> {
    let payload_json = serde_json::to_string(&job.payload)
        .map_err(|error| crate::storage::db::internal_error("job payload encode", error))?;
    let owner_kind = match job.owner_kind {
        JobOwnerKind::Admin => "admin",
        JobOwnerKind::Session => "session",
    };
    let total = if job.total > 0 {
        job.total
    } else {
        items.len() as u32
    };
    crate::storage::db::map_db(
        "job insert",
        conn.execute(
            "INSERT INTO jobs(
                job_id, kind, status, owner_kind, owner_session_id, library_visible,
                progress_completed, progress_total, result_json, error_json, attempts,
                payload_json, created_at, started_at, finished_at, updated_at
             ) VALUES (?1, ?2, 'queued', ?3, ?4, ?5, 0, ?6, NULL, NULL, 0, ?7, ?8, NULL, NULL, ?8)",
            params![
                job.job_id,
                kind_as_str(job.kind),
                owner_kind,
                job.owner_session_id,
                if job.library_visible { 1i64 } else { 0i64 },
                total,
                payload_json,
                job.created_at,
            ],
        ),
    )?;
    for item in items {
        let item_payload = serde_json::to_string(&item.payload).map_err(|error| {
            crate::storage::db::internal_error("job item payload encode", error)
        })?;
        let unit_id = item
            .payload
            .get("unit_id")
            .and_then(Value::as_u64)
            .map(|v| v as i64);
        crate::storage::db::map_db(
            "job item insert",
            conn.execute(
                "INSERT INTO job_items(job_id, item_index, payload_json, status, updated_at, unit_id)
                 VALUES (?1, ?2, ?3, 'pending', ?4, ?5)",
                params![job.job_id, item.index, item_payload, job.created_at, unit_id],
            ),
        )?;
    }
    internal_event(conn, &job.job_id, "queued", 0, total, &job.created_at)?;
    record_job_history(
        conn,
        &job.job_id,
        &job.created_at,
        "queued",
        &serde_json::json!({ "total": total }),
    )?;
    Ok(())
}

fn internal_event(
    conn: &Connection,
    job_id: &str,
    status: &str,
    completed: u32,
    total: u32,
    at: &str,
) -> Result<(), ApiError> {
    crate::storage::store::insert_event(
        conn,
        "job.updated",
        at,
        &serde_json::json!({
            "job_id": job_id,
            "status": status,
            "progress": { "completed": completed, "total": total },
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    Ok(())
}

pub(crate) fn refresh_job_progress(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let (completed, total, status): (i64, i64, String) = crate::storage::db::map_db(
        "job progress read",
        conn.query_row(
            "SELECT
                (SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status != 'pending'),
                progress_total,
                status
             FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ),
    )?;
    crate::storage::db::map_db(
        "job progress update",
        conn.execute(
            "UPDATE jobs SET progress_completed = ?1, updated_at = ?2 WHERE job_id = ?3",
            params![completed, now_text, job_id],
        ),
    )?;
    internal_event(
        conn,
        job_id,
        &status,
        completed.max(0) as u32,
        total.max(0) as u32,
        now_text,
    )?;
    Ok(())
}

/// Marks one item and its persisted result inside the caller's transaction.
/// Repeating the same call is idempotent for already-completed items.
pub fn mark_item_succeeded(
    conn: &Connection,
    job_id: &str,
    item_index: u32,
    asset_id: Option<&str>,
    result: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let result_json = serde_json::to_string(result)
        .map_err(|error| crate::storage::db::internal_error("job item result encode", error))?;
    let changed = crate::storage::db::map_db(
        "job item succeed",
        conn.execute(
            "UPDATE job_items
             SET status = 'succeeded', result_json = ?1, asset_id = ?2, updated_at = ?3
             WHERE job_id = ?4 AND item_index = ?5 AND status = 'pending'",
            params![result_json, asset_id, now_text, job_id, item_index],
        ),
    )?;
    if changed == 0 {
        return Ok(());
    }
    refresh_job_progress(conn, job_id, now_text)
}

pub fn mark_item_failed(
    conn: &Connection,
    job_id: &str,
    item_index: u32,
    result: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let result_json = serde_json::to_string(result)
        .map_err(|error| crate::storage::db::internal_error("job item result encode", error))?;
    let changed = crate::storage::db::map_db(
        "job item fail",
        conn.execute(
            "UPDATE job_items
             SET status = 'failed', result_json = ?1, updated_at = ?2
             WHERE job_id = ?3 AND item_index = ?4 AND status = 'pending'",
            params![result_json, now_text, job_id, item_index],
        ),
    )?;
    if changed == 0 {
        return Ok(());
    }
    refresh_job_progress(conn, job_id, now_text)
}

pub fn completed_items(
    conn: &Connection,
    job_id: &str,
) -> Result<HashMap<u32, JobItemRow>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "job items prepare",
        conn.prepare(
            "SELECT item_index, status, result_json, asset_id FROM job_items
             WHERE job_id = ?1 AND status != 'pending' ORDER BY item_index",
        ),
    )?;
    let rows = statement
        .query_map(params![job_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("job items query", rows)?;
    let mut result = HashMap::new();
    for (index, status, result_json, asset_id) in rows {
        let parsed = match result_json {
            Some(text) => Some(serde_json::from_str::<Value>(&text).map_err(|error| {
                crate::storage::db::internal_error("job item result decode", error)
            })?),
            None => None,
        };
        result.insert(
            index.max(0) as u32,
            JobItemRow {
                index: index.max(0) as u32,
                status,
                result: parsed,
                asset_id,
            },
        );
    }
    Ok(result)
}

pub fn job_failed_error(job_id: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::JobFailed, "job failed")
        .with_detail("job_id", job_id)
        .with_detail("reason", reason)
}

/// Finalizes a job to its terminal state. Terminal jobs never change again.
pub fn finish_job(
    conn: &Connection,
    job_id: &str,
    result: Option<&Value>,
    error: Option<&ApiError>,
    now_text: &str,
) -> Result<(), ApiError> {
    let current: Option<(String, i64)> = crate::storage::db::map_db(
        "job final state read",
        conn.query_row(
            "SELECT status, progress_total FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )?;
    let Some((status_text, total)) = current else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    let Some(current_status) = parse_status(&status_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "invalid job status"));
    };
    if current_status.is_terminal() {
        return Ok(());
    }
    let (succeeded, failed): (i64, i64) = crate::storage::db::map_db(
        "job item counts",
        conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN status = 'succeeded' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN status = 'failed' THEN 1 ELSE 0 END), 0)
             FROM job_items WHERE job_id = ?1",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ),
    )?;
    let final_status = if error.is_some() {
        JobStatus::Failed
    } else if total <= 0 || succeeded == total {
        JobStatus::Succeeded
    } else if succeeded > 0 {
        JobStatus::Partial
    } else {
        JobStatus::Failed
    };
    let result_json = match result {
        Some(value) => Some(
            serde_json::to_string(value)
                .map_err(|error| crate::storage::db::internal_error("job result encode", error))?,
        ),
        None => None,
    };
    let error_json = match error {
        Some(value) => Some(
            serde_json::to_string(value)
                .map_err(|error| crate::storage::db::internal_error("job error encode", error))?,
        ),
        None => None,
    };
    let completed = (succeeded + failed).max(0);
    crate::storage::db::map_db(
        "job final state update",
        conn.execute(
            "UPDATE jobs
             SET status = ?1, result_json = ?2, error_json = ?3, finished_at = ?4,
                 progress_completed = ?5, updated_at = ?4
             WHERE job_id = ?6 AND status NOT IN ('succeeded', 'partial', 'failed', 'cancelled')",
            params![
                status_as_str(final_status),
                result_json,
                error_json,
                now_text,
                completed,
                job_id
            ],
        ),
    )?;
    internal_event(
        conn,
        job_id,
        status_as_str(final_status),
        completed as u32,
        total.max(0) as u32,
        now_text,
    )?;
    let mut history_detail = serde_json::json!({
        "status": status_as_str(final_status),
        "completed": completed.max(0),
        "total": total.max(0),
    });
    if let Some(error) = error
        && let Some(object) = history_detail.as_object_mut()
    {
        object.insert(
            "error_code".to_string(),
            Value::String(error.code.as_str().to_string()),
        );
        if let Some(reason) = error.details.get("reason").and_then(Value::as_str) {
            object.insert("reason".to_string(), Value::String(reason.to_string()));
        }
    }
    record_job_history(
        conn,
        job_id,
        now_text,
        status_as_str(final_status),
        &history_detail,
    )?;
    Ok(())
}

pub fn recover_interrupted(conn: &Connection, now_text: &str) -> Result<usize, ApiError> {
    let running: Vec<(String, i64)> = {
        let mut statement = crate::storage::db::map_db(
            "job recovery prepare",
            conn.prepare(
                "SELECT job_id, attempts FROM jobs WHERE status = 'running' ORDER BY job_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("job recovery query", rows)?
    };
    for (job_id, attempts) in &running {
        crate::storage::db::map_db(
            "job recovery",
            conn.execute(
                "UPDATE jobs SET status = 'queued', updated_at = ?1
                 WHERE job_id = ?2 AND status = 'running'",
                params![now_text, job_id],
            ),
        )?;
        record_job_history(
            conn,
            job_id,
            now_text,
            "retry",
            &serde_json::json!({
                "attempt": (*attempts).max(0),
                "error_code": ErrorCode::Internal.as_str(),
                "reason": "interrupted",
            }),
        )?;
    }
    Ok(running.len())
}

pub fn queued_jobs(conn: &Connection) -> Result<Vec<(String, String)>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "job queue prepare",
        conn.prepare(
            "SELECT job_id, kind FROM jobs WHERE status = 'queued'
             ORDER BY created_at ASC, rowid ASC",
        ),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("job queue query", rows)
}

/// Claims a queued job and marks it running inside the caller's transaction.
pub fn claim_job_in_tx(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<Option<ClaimedJob>, ApiError> {
    let changed = crate::storage::db::map_db(
        "job claim",
        conn.execute(
            "UPDATE jobs
             SET status = 'running',
                 started_at = COALESCE(started_at, ?1),
                 attempts = attempts + 1,
                 updated_at = ?1
             WHERE job_id = ?2 AND status = 'queued'",
            params![now_text, job_id],
        ),
    )?;
    if changed == 0 {
        return Ok(None);
    }
    let row: Option<(String, String, String, i64, i64)> = crate::storage::db::map_db(
        "claimed job read",
        conn.query_row(
            "SELECT kind, payload_json, status, progress_completed, progress_total
             FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((kind_text, payload_json, status_text, completed, total)) = row else {
        return Ok(None);
    };
    let Some(kind) = parse_kind(&kind_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "unsupported job kind"));
    };
    let payload: Value = serde_json::from_str(&payload_json)
        .map_err(|error| crate::storage::db::internal_error("job payload decode", error))?;
    let attempts: i64 = crate::storage::db::map_db(
        "job attempts read",
        conn.query_row(
            "SELECT attempts FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        ),
    )?;
    internal_event(
        conn,
        job_id,
        &status_text,
        completed.max(0) as u32,
        total.max(0) as u32,
        now_text,
    )?;
    record_job_history(
        conn,
        job_id,
        now_text,
        "started",
        &serde_json::json!({ "attempt": attempts.max(0) }),
    )?;
    Ok(Some(ClaimedJob {
        job_id: job_id.to_string(),
        kind,
        payload,
        total: total.max(0) as u32,
        attempts: attempts.max(0) as u32,
    }))
}

/// Stores an internal numeric value in a job's payload without changing its
/// public job view or progress metadata.
pub(crate) fn update_job_payload_u64(
    conn: &Connection,
    job_id: &str,
    key: &str,
    value: u64,
) -> Result<(), ApiError> {
    let payload_json: Option<String> = crate::storage::db::map_db(
        "job payload read",
        conn.query_row(
            "SELECT payload_json FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(payload_json) = payload_json else {
        return Ok(());
    };
    let mut payload: Value = serde_json::from_str(&payload_json)
        .map_err(|error| crate::storage::db::internal_error("job payload decode", error))?;
    let Some(object) = payload.as_object_mut() else {
        return Ok(());
    };
    object.insert(key.to_string(), Value::from(value));
    let encoded = serde_json::to_string(&payload)
        .map_err(|error| crate::storage::db::internal_error("job payload encode", error))?;
    crate::storage::db::map_db(
        "job payload update",
        conn.execute(
            "UPDATE jobs SET payload_json = ?1 WHERE job_id = ?2",
            params![encoded, job_id],
        ),
    )?;
    Ok(())
}

/// Records an interrupted attempt for retry, respecting the 3-attempt cap.
pub fn requeue_or_fail(
    conn: &Connection,
    job_id: &str,
    attempts: u32,
    error: &ApiError,
    now_text: &str,
) -> Result<JobStatus, ApiError> {
    if attempts < 3 {
        let (completed, total): (i64, i64) = crate::storage::db::map_db(
            "job progress read",
            conn.query_row(
                "SELECT progress_completed, progress_total FROM jobs WHERE job_id = ?1",
                params![job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ),
        )?;
        crate::storage::db::map_db(
            "job requeue",
            conn.execute(
                "UPDATE jobs SET status = 'queued', updated_at = ?1
                 WHERE job_id = ?2 AND status = 'running'",
                params![now_text, job_id],
            ),
        )?;
        internal_event(
            conn,
            job_id,
            "queued",
            completed.max(0) as u32,
            total.max(0) as u32,
            now_text,
        )?;
        record_job_history(
            conn,
            job_id,
            now_text,
            "retry",
            &serde_json::json!({
                "attempt": attempts,
                "error_code": error.code.as_str(),
                "reason": error.details.get("reason").cloned().unwrap_or(Value::Null),
            }),
        )?;
        Ok(JobStatus::Queued)
    } else {
        let reason = error.code.as_str();
        let job_error = job_failed_error(job_id, reason);
        finish_job(conn, job_id, None, Some(&job_error), now_text)?;
        Ok(JobStatus::Failed)
    }
}

pub(crate) fn get(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match get_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn get_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(values, &["job_id"], "get job params")?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let job_id_value = object.get("job_id").ok_or_else(|| {
        crate::process::params::invalid_params("missing field `job_id`")
            .with_detail("field", "job_id")
            .with_detail("reason", "missing_field")
    })?;
    let job_id = crate::process::params::require_string(job_id_value, "job_id", false)?;
    let _: GetJobParams = crate::process::params::deserialize(values)?;

    let conn = state.db.lock();
    let Some(mut view) = load_job_view(&conn, job_id)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    if !auth.is_admin() {
        let visible = match auth.session() {
            Some(session) => {
                let own = matches!(view.owner.kind, JobOwnerKind::Session)
                    && view.owner.session_id.as_deref() == Some(session.session_id.as_str());
                own || view.library_visible
            }
            None => false,
        };
        if !visible {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        filter_job_view_for_access(&conn, &scope, &mut view)?;
    }
    serde_json::to_value(&view)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

/// Filters job results and history details through the caller's read scope so
/// hidden assets never leak through task output (contract §8.58).
pub(crate) fn filter_job_view_for_access(
    conn: &rusqlite::Connection,
    scope: &crate::access::AccessScope,
    view: &mut JobView,
) -> Result<(), ApiError> {
    if scope.is_unrestricted() {
        return Ok(());
    }
    if let Some(result) = view.result.take() {
        let mut keep_result = true;
        let mut result = result;
        match &mut result {
            JobResult::ImportCommit(import) => {
                let before = import.items.len();
                let mut visible = Vec::with_capacity(before);
                for item in import.items.drain(..) {
                    let keep = match &item.asset_id {
                        Some(asset_id) => scope.can_read_asset_by_id(conn, asset_id)?,
                        None => true,
                    };
                    if keep {
                        visible.push(item);
                    }
                }
                import.items = visible;
                if import.items.len() != before {
                    import.success_count =
                        import.items.iter().filter(|item| item.ok).count() as u32;
                    import.failure_count =
                        import.items.iter().filter(|item| !item.ok).count() as u32;
                }
            }
            JobResult::AnalysisBatch(batch) => {
                let before = batch.items.len();
                let mut visible = Vec::with_capacity(before);
                for item in batch.items.drain(..) {
                    if scope.can_read_asset_by_id(conn, &item.asset_id)? {
                        visible.push(item);
                    }
                }
                batch.items = visible;
                if batch.items.len() != before {
                    batch.counts.total = batch.items.len() as u64;
                    batch.counts.succeeded = batch
                        .items
                        .iter()
                        .filter(|item| item.status == "succeeded")
                        .count() as u64;
                    batch.counts.failed = batch
                        .items
                        .iter()
                        .filter(|item| item.status == "failed" || item.status == "unknown")
                        .count() as u64;
                    batch.counts.waiting = batch
                        .items
                        .iter()
                        .filter(|item| {
                            matches!(item.status.as_str(), "queued" | "running" | "skipped")
                        })
                        .count() as u64;
                    batch.counts.reused = batch.counts.reused.min(batch.counts.total);
                    batch.items_truncated = true;
                }
            }
            JobResult::ExportAssets(export) => {
                let before = export.items.len();
                let mut visible = Vec::with_capacity(before);
                for item in export.items.drain(..) {
                    if scope.can_read_asset_by_id(conn, &item.asset_id)? {
                        visible.push(item);
                    }
                }
                export.items = visible;
                if export.items.len() != before {
                    export.success_count =
                        export.items.iter().filter(|item| item.ok).count() as u32;
                    export.failure_count =
                        export.items.iter().filter(|item| !item.ok).count() as u32;
                }
            }
            JobResult::SaveAs(save_as) => {
                if !scope.can_read_asset_by_id(conn, &save_as.asset_id)?
                    || !scope.can_read_asset_by_id(conn, &save_as.source_asset_id)?
                {
                    keep_result = false;
                }
            }
            JobResult::MediaIndex(index) => {
                if !scope.can_read_asset_by_id(conn, &index.asset_id)? {
                    keep_result = false;
                }
            }
        }
        if keep_result {
            view.result = Some(result);
        }
    }
    for entry in &mut view.history {
        let original = entry.detail.clone();
        match sanitize_job_detail(conn, scope, &original)? {
            Some(value) => entry.detail = value,
            None => entry.detail = Value::Null,
        }
    }
    Ok(())
}

fn sanitize_job_detail(
    conn: &rusqlite::Connection,
    scope: &crate::access::AccessScope,
    value: &Value,
) -> Result<Option<Value>, ApiError> {
    match value {
        Value::Array(items) => {
            let mut output = Vec::with_capacity(items.len());
            for item in items {
                if let Some(sanitized) = sanitize_job_detail(conn, scope, item)? {
                    output.push(sanitized);
                }
            }
            Ok(Some(Value::Array(output)))
        }
        Value::Object(map) => {
            for key in ["asset_id", "source_asset_id", "child_asset_id"] {
                if let Some(Value::String(asset_id)) = map.get(key)
                    && !scope.can_read_asset_by_id(conn, asset_id)?
                {
                    if key == "asset_id" && map.contains_key("index") {
                        return Ok(None);
                    }
                    let mut copy = map.clone();
                    copy.remove(key);
                    return sanitize_job_detail(conn, scope, &Value::Object(copy));
                }
            }
            if let Some(Value::Array(items)) = map.get("asset_ids") {
                let mut visible = Vec::with_capacity(items.len());
                for item in items {
                    if let Some(asset_id) = item.as_str()
                        && scope.can_read_asset_by_id(conn, asset_id)?
                    {
                        visible.push(Value::String(asset_id.to_string()));
                    }
                }
                let mut copy = map.clone();
                copy.insert("asset_ids".to_string(), Value::Array(visible));
                return sanitize_job_detail(conn, scope, &Value::Object(copy));
            }
            let mut copy = serde_json::Map::new();
            for (key, item) in map {
                if let Some(sanitized) = sanitize_job_detail(conn, scope, item)? {
                    copy.insert(key.clone(), sanitized);
                }
            }
            Ok(Some(Value::Object(copy)))
        }
        other => Ok(Some(other.clone())),
    }
}

const JOBS_CURSOR_VERSION: u32 = 1;
const JOBS_DEFAULT_LIMIT: u32 = 50;
const JOBS_MAX_LIMIT: u32 = 200;

pub(crate) fn list(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match list_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn jobs_invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn encode_jobs_cursor(library_id: &str, payload: &Value) -> String {
    let envelope = serde_json::json!({
        "d": payload,
        "c": crate::process::auth::sha256_hex(format!(
            "shiori-jobs-cursor-v1\n{library_id}\n{}",
            crate::storage::store::canonical_json(payload)
        )),
    });
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_jobs_cursor(
    library_id: &str,
    cursor: &str,
    status: Option<JobStatus>,
    kind: Option<JobKind>,
    limit: u32,
) -> Result<u64, ApiError> {
    let invalid_cursor = || jobs_invalid("invalid cursor", "cursor", "invalid_cursor");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor.as_bytes())
        .map_err(|_| invalid_cursor())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
    let payload = value.get("d").ok_or_else(invalid_cursor)?;
    let expected = crate::process::auth::sha256_hex(format!(
        "shiori-jobs-cursor-v1\n{library_id}\n{}",
        crate::storage::store::canonical_json(payload)
    ));
    if value.get("c").and_then(Value::as_str) != Some(expected.as_str()) {
        return Err(invalid_cursor());
    }
    if payload.get("v").and_then(Value::as_u64) != Some(JOBS_CURSOR_VERSION as u64) {
        return Err(invalid_cursor());
    }
    if payload.get("l").and_then(Value::as_u64) != Some(limit as u64) {
        return Err(invalid_cursor());
    }
    if payload.get("s").and_then(Value::as_str) != status.map(JobStatus::as_str) {
        return Err(invalid_cursor());
    }
    if payload.get("k").and_then(Value::as_str) != kind.map(kind_as_str_for_cursor) {
        return Err(invalid_cursor());
    }
    payload
        .get("o")
        .and_then(Value::as_u64)
        .ok_or_else(invalid_cursor)
}

fn kind_as_str_for_cursor(kind: JobKind) -> &'static str {
    kind.as_str()
}

fn list_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["status", "kind", "limit", "cursor"],
        "jobs.list params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    if let Some(value) = object.get("status") {
        let Some(text) = value.as_str() else {
            return Err(jobs_invalid(
                "status must be a string",
                "status",
                "invalid_type",
            ));
        };
        if parse_status(text).is_none() {
            return Err(jobs_invalid(
                "unsupported job status",
                "status",
                "invalid_value",
            ));
        }
    }
    if let Some(value) = object.get("kind") {
        let Some(text) = value.as_str() else {
            return Err(jobs_invalid(
                "kind must be a string",
                "kind",
                "invalid_type",
            ));
        };
        if parse_kind(text).is_none() {
            return Err(jobs_invalid(
                "unsupported job kind",
                "kind",
                "invalid_value",
            ));
        }
    }
    if let Some(value) = object.get("cursor")
        && value.as_str().is_none()
    {
        return Err(jobs_invalid(
            "cursor must be a string",
            "cursor",
            "invalid_type",
        ));
    }
    let parsed: JobsListParams = crate::process::params::deserialize(values)?;
    if parsed.kind == Some(JobKind::Unknown) {
        return Err(jobs_invalid(
            "unsupported job kind",
            "kind",
            "invalid_value",
        ));
    }
    let limit = match parsed.limit {
        None => JOBS_DEFAULT_LIMIT,
        Some(raw) if !(1..=JOBS_MAX_LIMIT).contains(&raw) => {
            return Err(jobs_invalid(
                format!("limit must be between 1 and {JOBS_MAX_LIMIT}"),
                "limit",
                "out_of_range",
            ));
        }
        Some(raw) => raw,
    };
    let _ = object;
    let offset = match parsed.cursor.as_deref() {
        Some(cursor) => decode_jobs_cursor(
            state.library_id(),
            cursor,
            parsed.status,
            parsed.kind,
            limit,
        )?,
        None => 0,
    };

    let mut sql = String::from(
        "SELECT job_id, kind, status, created_at, started_at, finished_at, attempts,
                progress_completed, progress_total, owner_kind, owner_session_id, library_visible
         FROM jobs WHERE 1 = 1",
    );
    let mut binds: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(status) = parsed.status {
        sql.push_str(" AND status = ?");
        binds.push(rusqlite::types::Value::Text(status.as_str().to_string()));
    }
    if let Some(kind) = parsed.kind {
        sql.push_str(" AND kind = ?");
        binds.push(rusqlite::types::Value::Text(kind.as_str().to_string()));
    }
    if !auth.is_admin() {
        match auth.session() {
            Some(session) => {
                sql.push_str(
                    " AND ((owner_kind = 'session' AND owner_session_id = ?) OR library_visible = 1)",
                );
                binds.push(rusqlite::types::Value::Text(session.session_id.clone()));
            }
            None => sql.push_str(" AND 0"),
        }
    }
    sql.push_str(" ORDER BY created_at DESC, job_id ASC LIMIT ? OFFSET ?");
    binds.push(rusqlite::types::Value::Integer(limit as i64 + 1));
    binds.push(rusqlite::types::Value::Integer(offset as i64));

    let conn = state.db.lock();
    let mut statement = crate::storage::db::map_db("jobs list prepare", conn.prepare(&sql))?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(binds), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, i64>(11)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("jobs list query", rows)?;
    drop(statement);
    drop(conn);

    let has_more = rows.len() > limit as usize;
    let mut jobs = Vec::new();
    for (
        job_id,
        kind_text,
        status_text,
        created_at,
        started_at,
        finished_at,
        attempts,
        progress_completed,
        progress_total,
        owner_kind_text,
        owner_session_id,
        library_visible,
    ) in rows.into_iter().take(limit as usize)
    {
        let Some(kind) = parse_kind(&kind_text) else {
            return Err(ApiError::new(ErrorCode::Internal, "unsupported job kind"));
        };
        let Some(status) = parse_status(&status_text) else {
            return Err(ApiError::new(ErrorCode::Internal, "invalid job status"));
        };
        let owner_kind = match owner_kind_text.as_str() {
            "session" => JobOwnerKind::Session,
            "admin" => JobOwnerKind::Admin,
            _ => return Err(ApiError::new(ErrorCode::Internal, "invalid job owner kind")),
        };
        jobs.push(JobSummary {
            job_id,
            kind,
            status,
            created_at,
            started_at,
            finished_at,
            attempts: attempts.max(0) as u32,
            progress: JobProgress {
                completed: progress_completed.max(0) as u32,
                total: progress_total.max(0) as u32,
            },
            owner: JobOwner {
                kind: owner_kind,
                session_id: owner_session_id,
            },
            library_visible: library_visible != 0,
        });
    }
    let next_cursor = if has_more {
        Some(encode_jobs_cursor(
            state.library_id(),
            &serde_json::json!({
                "v": JOBS_CURSOR_VERSION,
                "o": offset + jobs.len() as u64,
                "s": parsed.status.map(JobStatus::as_str),
                "k": parsed.kind.map(JobKind::as_str),
                "l": limit,
            }),
        ))
    } else {
        None
    };
    let result = JobsListResult {
        jobs,
        next_cursor,
        has_more,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

#[allow(clippy::type_complexity)]
pub fn load_job_view(conn: &Connection, job_id: &str) -> Result<Option<JobView>, ApiError> {
    let row: Option<(
        String,
        String,
        String,
        String,
        Option<String>,
        i64,
        i64,
        i64,
        Option<String>,
        Option<String>,
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = crate::storage::db::map_db(
        "job view read",
        conn.query_row(
            "SELECT job_id, kind, status, owner_kind, owner_session_id, library_visible,
                    progress_completed, progress_total, result_json, error_json,
                    attempts, created_at, started_at, finished_at,
                    cancel_requested_at, cancel_reason
             FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                    row.get(12)?,
                    row.get(13)?,
                    row.get(14)?,
                    row.get(15)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        job_id,
        kind_text,
        status_text,
        owner_kind_text,
        owner_session_id,
        library_visible,
        progress_completed,
        progress_total,
        result_json,
        error_json,
        attempts,
        created_at,
        started_at,
        finished_at,
        cancel_requested_at,
        cancel_reason,
    )) = row
    else {
        return Ok(None);
    };
    let Some(kind) = parse_kind(&kind_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "unsupported job kind"));
    };
    let Some(status) = parse_status(&status_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "invalid job status"));
    };
    let owner_kind = match owner_kind_text.as_str() {
        "session" => JobOwnerKind::Session,
        "admin" => JobOwnerKind::Admin,
        _ => return Err(ApiError::new(ErrorCode::Internal, "invalid job owner kind")),
    };
    let result = match result_json {
        Some(text) => Some(
            serde_json::from_str::<JobResult>(&text)
                .map_err(|error| crate::storage::db::internal_error("job result decode", error))?,
        ),
        None => None,
    };
    let error = match error_json {
        Some(text) => Some(
            serde_json::from_str::<ApiError>(&text)
                .map_err(|error| crate::storage::db::internal_error("job error decode", error))?,
        ),
        None => None,
    };
    let history = load_job_history(conn, &job_id)?;
    Ok(Some(JobView {
        job_id,
        kind,
        status,
        created_at,
        started_at,
        finished_at,
        attempts: attempts.max(0) as u32,
        progress: JobProgress {
            completed: progress_completed.max(0) as u32,
            total: progress_total.max(0) as u32,
        },
        result,
        error,
        owner: JobOwner {
            kind: owner_kind,
            session_id: owner_session_id,
        },
        library_visible: library_visible != 0,
        cancel_requested_at,
        cancel_reason,
        history,
    }))
}

/// Updates all pending job items linked to an analysis unit and refreshes
/// their jobs' progress in the caller's transaction.
pub fn mark_items_for_unit(
    conn: &Connection,
    unit_id: u64,
    item_status: &str,
    result: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let result_json = serde_json::to_string(result)
        .map_err(|error| crate::storage::db::internal_error("job item result encode", error))?;
    let mut statement = crate::storage::db::map_db(
        "job items by unit prepare",
        conn.prepare(
            "SELECT DISTINCT job_id FROM job_items
             WHERE unit_id = ?1 AND status = 'pending' ORDER BY job_id",
        ),
    )?;
    let job_ids = statement
        .query_map(params![unit_id as i64], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let job_ids = crate::storage::db::map_db("job items by unit", job_ids)?;
    drop(statement);
    for job_id in job_ids {
        crate::storage::db::map_db(
            "job item unit update",
            conn.execute(
                "UPDATE job_items
                 SET status = ?1, result_json = ?2, updated_at = ?3
                 WHERE unit_id = ?4 AND status = 'pending'",
                params![item_status, result_json, now_text, unit_id as i64],
            ),
        )?;
        refresh_job_progress(conn, &job_id, now_text)?;
    }
    Ok(())
}

pub fn pending_job_items(
    conn: &Connection,
    job_id: &str,
) -> Result<Vec<(u32, Value, Option<u64>)>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "pending job items prepare",
        conn.prepare(
            "SELECT item_index, payload_json, unit_id FROM job_items
             WHERE job_id = ?1 AND status = 'pending' ORDER BY item_index",
        ),
    )?;
    let rows = statement
        .query_map(params![job_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("pending job items", rows)?;
    let mut result = Vec::with_capacity(rows.len());
    for (index, payload_json, unit_id) in rows {
        let payload: Value = serde_json::from_str(&payload_json).map_err(|error| {
            crate::storage::db::internal_error("job item payload decode", error)
        })?;
        result.push((
            index.max(0) as u32,
            payload,
            unit_id.map(|v| v.max(0) as u64),
        ));
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// Cancellation support (contract §8.50)
// ---------------------------------------------------------------------------

/// Marks all pending job items failed with caller-provided results and
/// refreshes progress without emitting a separate job event; cancellation
/// callers record the single terminal event and history themselves.
pub fn fail_pending_items_quiet<F>(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
    mut build_result: F,
) -> Result<u32, ApiError>
where
    F: FnMut(u32, &Value) -> Result<Value, ApiError>,
{
    let pending = pending_job_items(conn, job_id)?;
    if pending.is_empty() {
        return Ok(0);
    }
    for (index, payload, _) in &pending {
        let value = build_result(*index, payload)?;
        let result_json = serde_json::to_string(&value)
            .map_err(|error| crate::storage::db::internal_error("job item result encode", error))?;
        crate::storage::db::map_db(
            "job item cancel fail",
            conn.execute(
                "UPDATE job_items
                 SET status = 'failed', result_json = ?1, updated_at = ?2
                 WHERE job_id = ?3 AND item_index = ?4 AND status = 'pending'",
                params![result_json, now_text, job_id, *index as i64],
            ),
        )?;
    }
    let completed: i64 = crate::storage::db::map_db(
        "job cancel progress read",
        conn.query_row(
            "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status != 'pending'",
            params![job_id],
            |row| row.get(0),
        ),
    )?;
    crate::storage::db::map_db(
        "job cancel progress update",
        conn.execute(
            "UPDATE jobs SET progress_completed = ?1, updated_at = ?2 WHERE job_id = ?3",
            params![completed.max(0), now_text, job_id],
        ),
    )?;
    Ok(pending.len() as u32)
}

pub fn job_cancelled_error(job_id: &str) -> ApiError {
    ApiError::new(ErrorCode::Internal, "job cancelled")
        .with_detail("reason", "job_cancelled")
        .with_detail("job_id", job_id)
}

pub fn is_cancel_requested_in_tx(conn: &Connection, job_id: &str) -> Result<bool, ApiError> {
    let requested: Option<Option<String>> = crate::storage::db::map_db(
        "job cancel state read",
        conn.query_row(
            "SELECT cancel_requested_at FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    Ok(requested.flatten().is_some())
}

pub fn is_cancel_requested(state: &CoreState, job_id: &str) -> bool {
    let conn = state.db.lock();
    is_cancel_requested_in_tx(&conn, job_id).unwrap_or(false)
}

pub fn check_cancelled(state: &CoreState, job_id: &str) -> Result<(), ApiError> {
    if is_cancel_requested(state, job_id) {
        Err(job_cancelled_error(job_id))
    } else {
        Ok(())
    }
}

/// Marks every queued analysis unit bound to `job_id` as skipped so the
/// scheduler never dispatches it after cancellation. Running calls are left
/// alone and settle normally.
pub fn cancel_queued_analysis_units(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<u64, ApiError> {
    let error_json = serde_json::to_string(&serde_json::json!({
        "reason": "job_cancelled",
        "message": "job cancelled",
    }))
    .map_err(|error| crate::storage::db::internal_error("analysis cancel error encode", error))?;
    let changed = crate::storage::db::map_db(
        "analysis units cancel",
        conn.execute(
            "UPDATE analysis_units
             SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                 finished_at = ?2, updated_at = ?2
             WHERE job_id = ?3 AND status = 'queued'",
            params![error_json, now_text, job_id],
        ),
    )?;
    Ok(changed as u64)
}

/// Transitions a non-terminal job to `cancelled`. Terminal jobs are left
/// untouched so published outputs are never discarded.
pub fn mark_job_cancelled(
    conn: &Connection,
    job_id: &str,
    result: Option<&Value>,
    now_text: &str,
) -> Result<bool, ApiError> {
    let row: Option<(String, i64, i64, Option<String>)> = crate::storage::db::map_db(
        "job cancel finalize read",
        conn.query_row(
            "SELECT status, progress_completed, progress_total, cancel_reason
             FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional(),
    )?;
    let Some((status_text, completed, total, cancel_reason)) = row else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    let Some(status) = parse_status(&status_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "invalid job status"));
    };
    if status.is_terminal() {
        return Ok(false);
    }
    let result_json = match result {
        Some(value) => Some(
            serde_json::to_string(value)
                .map_err(|error| crate::storage::db::internal_error("job result encode", error))?,
        ),
        None => None,
    };
    crate::storage::db::map_db(
        "job cancel finalize",
        conn.execute(
            "UPDATE jobs
             SET status = 'cancelled', result_json = COALESCE(?1, result_json),
                 error_json = NULL, finished_at = ?2, updated_at = ?2
             WHERE job_id = ?3
               AND status NOT IN ('succeeded', 'partial', 'failed', 'cancelled')",
            params![result_json, now_text, job_id],
        ),
    )?;
    internal_event(
        conn,
        job_id,
        "cancelled",
        completed.max(0) as u32,
        total.max(0) as u32,
        now_text,
    )?;
    let mut detail = serde_json::Map::new();
    if let Some(reason) = cancel_reason {
        detail.insert("reason".to_string(), Value::String(reason));
    }
    record_job_history(conn, job_id, now_text, "cancelled", &Value::Object(detail))?;
    Ok(true)
}

fn published_outputs_from_result(
    conn: &Connection,
    auth: &AuthContext,
    scope: &crate::access::AccessScope,
    job_id: &str,
    result: Option<&JobResult>,
) -> Result<Vec<PublishedJobOutput>, ApiError> {
    match result {
        Some(JobResult::ExportAssets(export)) => {
            if !export.aborted
                && crate::export::event_delivery_visible(conn, auth, scope, &export.delivery_id)?
            {
                Ok(vec![PublishedJobOutput {
                    kind: "delivery".to_string(),
                    id: export.delivery_id.clone(),
                    status: "delivered".to_string(),
                    summary: format!(
                        "target_path={}; outputs={}; manifest_sha256={}",
                        export.target_path, export.success_count, export.manifest_sha256
                    ),
                }])
            } else {
                Ok(Vec::new())
            }
        }
        Some(JobResult::SaveAs(save)) => {
            if scope.can_read_asset_by_id(conn, &save.asset_id)?
                && scope.can_read_asset_by_id(conn, &save.source_asset_id)?
            {
                Ok(vec![PublishedJobOutput {
                    kind: "asset".to_string(),
                    id: save.asset_id.clone(),
                    status: "created".to_string(),
                    summary: format!(
                        "version_id={}; source_asset_id={}; frames={}",
                        save.version_id, save.source_asset_id, save.frame_count
                    ),
                }])
            } else {
                Ok(Vec::new())
            }
        }
        Some(JobResult::ImportCommit(import)) => {
            let mut outputs = Vec::new();
            for item in &import.items {
                if !item.ok {
                    continue;
                }
                let Some(asset_id) = &item.asset_id else {
                    continue;
                };
                if scope.can_read_asset_by_id(conn, asset_id)? {
                    outputs.push(PublishedJobOutput {
                        kind: "asset".to_string(),
                        id: asset_id.clone(),
                        status: "imported".to_string(),
                        summary: format!("source={}; index={}", item.source, item.index),
                    });
                }
            }
            Ok(outputs)
        }
        Some(JobResult::AnalysisBatch(analysis)) => Ok(vec![PublishedJobOutput {
            kind: "analysis_results".to_string(),
            id: job_id.to_string(),
            status: "completed".to_string(),
            summary: format!(
                "task_kind={}; succeeded={}; failed={}; total={}",
                analysis.task_kind.as_str(),
                analysis.counts.succeeded,
                analysis.counts.failed,
                analysis.counts.total
            ),
        }]),
        Some(JobResult::MediaIndex(index)) => {
            if scope.can_read_asset_by_id(conn, &index.asset_id)? {
                Ok(vec![PublishedJobOutput {
                    kind: "media_index".to_string(),
                    id: index.asset_id.clone(),
                    status: index.status.clone(),
                    summary: format!(
                        "version_id={}; stages={}",
                        index.version_id,
                        index.stages.len()
                    ),
                }])
            } else {
                Ok(Vec::new())
            }
        }
        None => Ok(Vec::new()),
    }
}

pub(crate) fn cancel(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (cancel_inner(state, auth, values), false)
}

fn cancel_visibility_error() -> ApiError {
    ApiError::new(ErrorCode::OutOfScope, "job is not owned by this session")
        .with_detail("reason", "job_not_owned")
}

#[allow(clippy::type_complexity)]
fn cancel_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(values, &["job_id", "reason"], "jobs.cancel params")?;
    let parsed: CancelJobParams = crate::process::params::deserialize(values)?;
    if parsed.job_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("job_id must not be empty")
                .with_detail("field", "job_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    if let Some(reason) = &parsed.reason
        && reason.chars().count() > 512
    {
        return Err(crate::process::params::invalid_params(
            "reason must be at most 512 characters",
        )
        .with_detail("field", "reason")
        .with_detail("reason", "too_long"));
    }
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let row: Option<(
        String,
        String,
        String,
        Option<String>,
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = crate::storage::db::map_db(
        "job cancel lookup",
        conn.query_row(
            "SELECT kind, status, owner_kind, owner_session_id, library_visible,
                    result_json, cancel_requested_at, cancel_reason
             FROM jobs WHERE job_id = ?1",
            params![parsed.job_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        kind_text,
        status_text,
        owner_kind,
        owner_session_id,
        library_visible,
        result_json,
        existing_requested,
        existing_reason,
    )) = row
    else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    if !auth.is_admin() {
        let own = match auth.session() {
            Some(session) => {
                owner_kind == "session"
                    && owner_session_id.as_deref() == Some(session.session_id.as_str())
            }
            None => false,
        };
        if !own {
            if library_visible != 0 {
                return Err(cancel_visibility_error());
            }
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
    }
    let Some(kind) = parse_kind(&kind_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "unsupported job kind"));
    };
    let Some(previous_status) = parse_status(&status_text) else {
        return Err(ApiError::new(ErrorCode::Internal, "invalid job status"));
    };
    let parsed_result: Option<JobResult> = match result_json {
        Some(text) => Some(
            serde_json::from_str::<JobResult>(&text)
                .map_err(|error| crate::storage::db::internal_error("job result decode", error))?,
        ),
        None => None,
    };
    let scope = crate::access::AccessScope::load(&conn, auth)?;
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let (status, outcome, cancelled, reason_out, message) = match previous_status {
        JobStatus::Queued => {
            let changed = crate::storage::db::map_db(
                "job cancel queued",
                tx.execute(
                    "UPDATE jobs
                     SET status = 'cancelled', finished_at = ?1, updated_at = ?1,
                         cancel_reason = COALESCE(?2, cancel_reason)
                     WHERE job_id = ?3 AND status = 'queued'",
                    params![now_text, parsed.reason, parsed.job_id],
                ),
            )?;
            if changed > 0 {
                cancel_queued_analysis_units(&tx, &parsed.job_id, &now_text)?;
                if kind == JobKind::ExportAssets {
                    let cancel_error = job_failed_error(&parsed.job_id, "job_cancelled");
                    let error_json = serde_json::to_string(&cancel_error).map_err(|error| {
                        crate::storage::db::internal_error("job error encode", error)
                    })?;
                    crate::storage::db::map_db(
                        "job cancel delivery update",
                        tx.execute(
                            "UPDATE export_deliveries
                             SET status = 'failed', failed_at = ?1, error_json = ?2,
                                 manifest_schema = NULL, manifest_sha256 = NULL,
                                 manifest_size_bytes = NULL, manifest_json = NULL,
                                 output_count = 0, total_bytes = 0,
                                 started_at = COALESCE(started_at, ?1)
                             WHERE job_id = ?3 AND status IN ('queued', 'running')",
                            params![now_text, error_json, parsed.job_id],
                        ),
                    )?;
                    crate::storage::db::map_db(
                        "job cancel delivery items update",
                        tx.execute(
                            "UPDATE export_delivery_items
                             SET status = 'failed', output_count = 0, output_bytes = 0,
                                 error_json = ?1
                             WHERE delivery_id IN (
                                 SELECT delivery_id FROM export_deliveries WHERE job_id = ?2
                             )",
                            params![error_json, parsed.job_id],
                        ),
                    )?;
                }
                let queued_result: Option<Value> = match kind {
                    JobKind::ImportCommit => Some(crate::import::finalize_cancelled_import_job_tx(
                        &tx,
                        &parsed.job_id,
                        &now_text,
                    )?),
                    JobKind::SaveAs => crate::save_as::finalize_cancelled_save_as_job_tx(
                        &tx,
                        &parsed.job_id,
                        &now_text,
                    )?,
                    JobKind::AnalysisBatch => {
                        Some(crate::analysis::finalize_cancelled_analysis_job_tx(
                            &tx,
                            &parsed.job_id,
                            &now_text,
                        )?)
                    }
                    JobKind::ExportAssets => {
                        let cancel_error = job_failed_error(&parsed.job_id, "job_cancelled");
                        fail_pending_items_quiet(
                            &tx,
                            &parsed.job_id,
                            &now_text,
                            |_index, _payload| {
                                serde_json::to_value(&cancel_error).map_err(|error| {
                                    crate::storage::db::internal_error("job item encode", error)
                                })
                            },
                        )?;
                        None
                    }
                    JobKind::MediaIndex => None,
                    JobKind::Unknown => None,
                };
                if let Some(result_value) = &queued_result {
                    let result_json = serde_json::to_string(result_value).map_err(|error| {
                        crate::storage::db::internal_error("job result encode", error)
                    })?;
                    crate::storage::db::map_db(
                        "job cancel result update",
                        tx.execute(
                            "UPDATE jobs SET result_json = ?1 WHERE job_id = ?2",
                            params![result_json, parsed.job_id],
                        ),
                    )?;
                }
                let (completed, total): (i64, i64) = crate::storage::db::map_db(
                    "job cancel progress read",
                    tx.query_row(
                        "SELECT progress_completed, progress_total FROM jobs WHERE job_id = ?1",
                        params![parsed.job_id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    ),
                )?;
                internal_event(
                    &tx,
                    &parsed.job_id,
                    "cancelled",
                    completed.max(0) as u32,
                    total.max(0) as u32,
                    &now_text,
                )?;
                let mut detail = serde_json::Map::new();
                if let Some(reason) = &parsed.reason {
                    detail.insert("reason".to_string(), Value::String(reason.clone()));
                }
                detail.insert(
                    "previous_status".to_string(),
                    Value::String("queued".to_string()),
                );
                record_job_history(
                    &tx,
                    &parsed.job_id,
                    &now_text,
                    "cancelled",
                    &Value::Object(detail),
                )?;
            }
            (
                JobStatus::Cancelled,
                JobCancelOutcome::Cancelled,
                true,
                parsed.reason.clone(),
                "job cancelled".to_string(),
            )
        }
        JobStatus::Running => {
            if existing_requested.is_none() {
                crate::storage::db::map_db(
                    "job cancel request",
                    tx.execute(
                        "UPDATE jobs
                         SET cancel_requested_at = ?1, cancel_reason = ?2, updated_at = ?1
                         WHERE job_id = ?3 AND status = 'running'",
                        params![now_text, parsed.reason, parsed.job_id],
                    ),
                )?;
                cancel_queued_analysis_units(&tx, &parsed.job_id, &now_text)?;
                let pending_items: i64 = crate::storage::db::map_db(
                    "job cancel pending items",
                    tx.query_row(
                        "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status = 'pending'",
                        params![parsed.job_id],
                        |row| row.get(0),
                    ),
                )?;
                record_job_history(
                    &tx,
                    &parsed.job_id,
                    &now_text,
                    "cancel_requested",
                    &serde_json::json!({
                        "reason": parsed.reason,
                        "pending_items": pending_items.max(0),
                    }),
                )?;
            }
            (
                previous_status,
                JobCancelOutcome::CancelRequested,
                false,
                Some(
                    parsed
                        .reason
                        .clone()
                        .or(existing_reason)
                        .unwrap_or_default(),
                )
                .filter(|value| !value.is_empty()),
                "cancellation requested; in-flight work will settle and the job ends cancelled"
                    .to_string(),
            )
        }
        JobStatus::Cancelled => (
            previous_status,
            JobCancelOutcome::AlreadyCancelled,
            true,
            existing_reason,
            "job was already cancelled".to_string(),
        ),
        JobStatus::Succeeded | JobStatus::Partial | JobStatus::Failed => (
            previous_status,
            JobCancelOutcome::AlreadyTerminal,
            false,
            None,
            "job is already finished; published outputs are preserved".to_string(),
        ),
    };
    let published_outputs = if matches!(
        outcome,
        JobCancelOutcome::AlreadyTerminal | JobCancelOutcome::AlreadyCancelled
    ) {
        published_outputs_from_result(&tx, auth, &scope, &parsed.job_id, parsed_result.as_ref())?
    } else {
        Vec::new()
    };
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    let result = JobCancelResult {
        job_id: parsed.job_id,
        kind,
        previous_status,
        status,
        cancel_outcome: outcome,
        cancelled,
        reason: reason_out,
        published_outputs,
        message,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

// ---------------------------------------------------------------------------
// admin.jobs.diagnose (contract §8.44)
// ---------------------------------------------------------------------------

pub(crate) fn diagnose(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match diagnose_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn diagnose_invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn parse_rfc3339_epoch(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|value| value.timestamp())
}

fn non_terminal_age_seconds(
    status: &str,
    created_at: &str,
    started_at: Option<&str>,
    now: i64,
) -> u64 {
    let reference = if status == "running" {
        started_at.or(Some(created_at))
    } else {
        Some(created_at)
    };
    let epoch = reference.and_then(parse_rfc3339_epoch).unwrap_or(now);
    now.saturating_sub(epoch).max(0) as u64
}

fn terminal_age_seconds(created_at: &str, finished_at: Option<&str>) -> u64 {
    let created = parse_rfc3339_epoch(created_at);
    let finished = finished_at.and_then(parse_rfc3339_epoch);
    match (created, finished) {
        (Some(created), Some(finished)) => finished.saturating_sub(created).max(0) as u64,
        _ => 0,
    }
}

struct DiagnoseJobRow {
    job_id: String,
    kind: String,
    status: String,
    created_at: String,
    started_at: Option<String>,
    finished_at: Option<String>,
    attempts: i64,
    progress_completed: i64,
    progress_total: i64,
    pending_items: i64,
    error_json: Option<String>,
}

impl DiagnoseJobRow {
    fn into_item(self, stale_after_seconds: u64, now: i64) -> JobDiagnoseItem {
        let non_terminal = self.status == "queued" || self.status == "running";
        let age_seconds = if non_terminal {
            non_terminal_age_seconds(
                &self.status,
                &self.created_at,
                self.started_at.as_deref(),
                now,
            )
        } else {
            terminal_age_seconds(&self.created_at, self.finished_at.as_deref())
        };
        let stale = non_terminal && age_seconds >= stale_after_seconds;
        let error_reason = self
            .error_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|value| {
                value
                    .get("details")
                    .and_then(|details| details.get("reason"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        JobDiagnoseItem {
            job_id: self.job_id,
            kind: self.kind,
            status: self.status,
            created_at: self.created_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            age_seconds,
            stale,
            attempts: self.attempts.max(0) as u32,
            pending_items: self.pending_items.max(0) as u32,
            progress: JobProgress {
                completed: self.progress_completed.max(0) as u32,
                total: self.progress_total.max(0) as u32,
            },
            error_reason,
        }
    }
}

fn load_diagnose_rows(
    conn: &Connection,
    job_id: Option<&str>,
) -> Result<Vec<DiagnoseJobRow>, ApiError> {
    const BASE_SELECT: &str = "SELECT j.job_id, j.kind, j.status, j.created_at, j.started_at,
            j.finished_at, j.attempts, j.progress_completed, j.progress_total,
            (SELECT COUNT(*) FROM job_items i
             WHERE i.job_id = j.job_id AND i.status = 'pending') AS pending_items,
            j.error_json
        FROM jobs j";
    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<DiagnoseJobRow> {
        Ok(DiagnoseJobRow {
            job_id: row.get(0)?,
            kind: row.get(1)?,
            status: row.get(2)?,
            created_at: row.get(3)?,
            started_at: row.get(4)?,
            finished_at: row.get(5)?,
            attempts: row.get(6)?,
            progress_completed: row.get(7)?,
            progress_total: row.get(8)?,
            pending_items: row.get(9)?,
            error_json: row.get(10)?,
        })
    };
    if let Some(job_id) = job_id {
        let row = crate::storage::db::map_db(
            "diagnose job lookup",
            conn.query_row(
                &format!("{BASE_SELECT} WHERE j.job_id = ?1"),
                params![job_id],
                map_row,
            )
            .optional(),
        )?;
        return Ok(row.into_iter().collect());
    }
    let mut statement = crate::storage::db::map_db(
        "diagnose jobs prepare",
        conn.prepare(&format!(
            "{BASE_SELECT} WHERE j.status IN ('queued', 'running')
             ORDER BY j.created_at ASC, j.job_id ASC"
        )),
    )?;
    let rows = statement
        .query_map([], map_row)
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("diagnose jobs query", rows)
}

fn diagnose_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["job_id", "stale_after_seconds", "limit"],
        "diagnose jobs params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let job_id = match object.get("job_id") {
        None => None,
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(Value::String(_)) => {
            return Err(diagnose_invalid(
                "job_id must not be empty",
                "job_id",
                "invalid_value",
            ));
        }
        Some(_) => {
            return Err(diagnose_invalid(
                "job_id must be a string",
                "job_id",
                "invalid_type",
            ));
        }
    };
    let stale_after_seconds = match object.get("stale_after_seconds") {
        None => DEFAULT_DIAGNOSE_STALE_AFTER_SECONDS,
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(diagnose_invalid(
                    "stale_after_seconds must be an integer",
                    "stale_after_seconds",
                    "invalid_type",
                ));
            };
            if !(MIN_DIAGNOSE_STALE_AFTER_SECONDS..=MAX_DIAGNOSE_STALE_AFTER_SECONDS).contains(&raw)
            {
                return Err(diagnose_invalid(
                    format!(
                        "stale_after_seconds must be between {MIN_DIAGNOSE_STALE_AFTER_SECONDS} and {MAX_DIAGNOSE_STALE_AFTER_SECONDS}"
                    ),
                    "stale_after_seconds",
                    "out_of_range",
                )
                .with_detail("min", MIN_DIAGNOSE_STALE_AFTER_SECONDS)
                .with_detail("max", MAX_DIAGNOSE_STALE_AFTER_SECONDS));
            }
            raw
        }
    };
    let limit = match object.get("limit") {
        None => DEFAULT_DIAGNOSE_LIMIT,
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(diagnose_invalid(
                    "limit must be an integer",
                    "limit",
                    "invalid_type",
                ));
            };
            if raw == 0 || raw > MAX_DIAGNOSE_LIMIT as u64 {
                return Err(diagnose_invalid(
                    format!("limit must be between 1 and {MAX_DIAGNOSE_LIMIT}"),
                    "limit",
                    "out_of_range",
                )
                .with_detail("min", 1)
                .with_detail("max", MAX_DIAGNOSE_LIMIT));
            }
            raw as u32
        }
    };
    let _: DiagnoseJobsParams = crate::process::params::deserialize(values)?;

    let now = now_epoch();
    let registered_kinds = registered_kinds();
    let (server, queues, outbox, reconcile, jobs, jobs_truncated, findings) = {
        let conn = state.db.lock();
        let derived_paused = crate::storage::store::get_setting(&conn, "derived_paused")?
            .map(|value| value == "true")
            .unwrap_or(false);
        let index_paused = crate::storage::store::get_setting(&conn, "index_paused")?
            .map(|value| value == "true")
            .unwrap_or(false);
        let index_generation = crate::storage::store::get_setting(&conn, "index_generation")?
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        let reconcile_flag =
            crate::storage::store::get_setting(&conn, "search_documents_reconcile")?
                .map(|value| value == "true")
                .unwrap_or(false);
        let server = JobDiagnoseServer {
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            library_id: state.library.library_id().to_string(),
            library_schema_version: state.library.schema_version(),
            started_at: state.started_at.clone(),
            derived_paused,
            index_paused,
            index_generation,
        };
        let (pending_count, oldest_created): (i64, Option<String>) = crate::storage::db::map_db(
            "diagnose outbox summary",
            conn.query_row(
                "SELECT COUNT(*), MIN(created_at) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ),
        )?;
        let pending = pending_count.max(0) as u64;
        let oldest_age_seconds = oldest_created
            .as_deref()
            .and_then(parse_rfc3339_epoch)
            .map(|epoch| now.saturating_sub(epoch).max(0) as u64)
            .unwrap_or(0);
        let outbox = JobDiagnoseOutbox {
            pending,
            oldest_age_seconds,
        };
        let reconcile = JobDiagnoseReconcile {
            search_documents_reconcile: reconcile_flag,
        };

        let all_non_terminal = load_diagnose_rows(&conn, None)?;
        let mut queue_groups: BTreeMap<(String, String), (u32, u64)> = BTreeMap::new();
        let mut stuck_running = 0u32;
        let mut queued_no_runner = 0u32;
        let mut retrying = 0u32;
        for row in &all_non_terminal {
            let age = non_terminal_age_seconds(
                &row.status,
                &row.created_at,
                row.started_at.as_deref(),
                now,
            );
            let entry = queue_groups
                .entry((row.kind.clone(), row.status.clone()))
                .or_insert((0, 0));
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.max(age);
            if row.status == "running" && age >= stale_after_seconds {
                stuck_running = stuck_running.saturating_add(1);
            }
            if row.status == "queued" && !registered_kinds.contains(&row.kind) {
                queued_no_runner = queued_no_runner.saturating_add(1);
            }
            if row.attempts > 1 {
                retrying = retrying.saturating_add(1);
            }
        }
        let queues: Vec<JobDiagnoseQueue> = queue_groups
            .into_iter()
            .map(
                |((kind, status), (count, oldest_age_seconds))| JobDiagnoseQueue {
                    kind,
                    status,
                    count,
                    oldest_age_seconds,
                },
            )
            .collect();

        let (rows, jobs_truncated) = if let Some(job_id) = job_id.as_deref() {
            let rows = load_diagnose_rows(&conn, Some(job_id))?;
            if rows.is_empty() {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            (rows, false)
        } else {
            let truncated = all_non_terminal.len() > limit as usize;
            let rows = all_non_terminal
                .into_iter()
                .take(limit as usize)
                .collect::<Vec<_>>();
            (rows, truncated)
        };
        let jobs: Vec<JobDiagnoseItem> = rows
            .into_iter()
            .map(|row| row.into_item(stale_after_seconds, now))
            .collect();

        let mut findings = Vec::new();
        let mut push_finding = |code: &str, count: u32| {
            if count > 0 {
                findings.push(JobDiagnoseFinding {
                    code: code.to_string(),
                    count,
                });
            }
        };
        push_finding("derived_paused", if derived_paused { 1 } else { 0 });
        push_finding("index_paused", if index_paused { 1 } else { 0 });
        push_finding(
            "outbox_backlog",
            if pending > 0 && oldest_age_seconds >= stale_after_seconds {
                pending.min(u32::MAX as u64) as u32
            } else {
                0
            },
        );
        push_finding("queued_no_runner", queued_no_runner);
        push_finding("reconcile_pending", if reconcile_flag { 1 } else { 0 });
        push_finding("retrying", retrying);
        push_finding("stuck_running", stuck_running);
        findings.sort_by(|left, right| left.code.cmp(&right.code));
        (
            server,
            queues,
            outbox,
            reconcile,
            jobs,
            jobs_truncated,
            findings,
        )
    };
    let result = JobDiagnoseResult {
        server,
        queues,
        outbox,
        reconcile,
        registered_kinds,
        jobs_truncated,
        jobs,
        findings,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

/// Convenience for callers creating a job with a fresh UUID and timestamp.
pub fn new_job_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn now_text() -> String {
    now_rfc3339()
}
