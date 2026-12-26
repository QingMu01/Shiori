//! `assets.import.commit`: draft ownership checks and job creation.

use std::fs;

use rusqlite::OptionalExtension;
use rusqlite::params;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, ImportCommitParams, ImportCommitResult,
    JobKind, JobOwnerKind, JobStatus,
};

use super::draft::{DraftPlan, draft_visible_to};
use super::params::{draft_expired_error, not_found};
use crate::jobs::{JobItemInput, NewJob};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// assets.import.commit
// ---------------------------------------------------------------------------
pub(crate) fn commit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match commit_inner(state, auth, values, idempotency_key, request_id) {
        Ok((value, audit_written)) => (Ok(value), audit_written),
        Err(error) => (Err(error), false),
    }
}

#[allow(clippy::type_complexity)]
fn commit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<(Value, bool), ApiError> {
    const METHOD: &str = "assets.import.commit";
    let parsed: ImportCommitParams = crate::process::params::deserialize(values)?;
    if parsed.draft_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("draft_id must not be empty")
                .with_detail("field", "draft_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok((replayed, false));
    }
    let row: Option<(
        String,
        Option<String>,
        String,
        String,
        Option<String>,
        String,
        String,
        i64,
        String,
        String,
        Option<String>,
        String,
        String,
        Option<String>,
    )> = crate::storage::db::map_db(
        "import draft lookup",
        tx.query_row(
            "SELECT owner_kind, owner_session_id, principal_kind, principal_id, adapter,
                    root_id, plan_json, expires_epoch, expires_at, status, committed_job_id,
                    created_at, source_kind, upload_id
             FROM import_drafts WHERE draft_id = ?1",
            params![parsed.draft_id],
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
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        owner_kind,
        owner_session_id,
        _principal_kind,
        _principal_id,
        _adapter,
        _root_id,
        plan_json,
        expires_epoch,
        expires_at,
        status,
        committed_job_id,
        _created_at,
        source_kind,
        upload_id,
    )) = row
    else {
        return Err(not_found());
    };
    if !draft_visible_to(auth, &owner_kind, owner_session_id.as_deref()) {
        return Err(not_found());
    }
    if status == "committed" || committed_job_id.is_some() {
        return Err(
            ApiError::new(ErrorCode::Conflict, "draft was already committed")
                .with_detail("reason", "draft_already_committed")
                .with_detail("job_id", committed_job_id.unwrap_or_default()),
        );
    }
    if expires_epoch <= now || expires_at <= now_text {
        return Err(draft_expired_error());
    }
    let plan: DraftPlan = serde_json::from_str(&plan_json)
        .map_err(|error| crate::storage::db::internal_error("draft plan decode", error))?;
    if plan.items.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "draft has no successful items to commit",
        )
        .with_detail("reason", "draft_empty"));
    }
    let upload_to_consume = if source_kind == "upload" {
        let Some(upload_id) = upload_id.clone() else {
            return Err(
                ApiError::new(ErrorCode::Conflict, "upload session is unavailable")
                    .with_detail("reason", "upload_unavailable"),
            );
        };
        if crate::import::upload::resolve_for_use(
            &tx,
            state.library.root(),
            &upload_id,
            auth,
            now,
            &now_text,
        )
        .is_err()
        {
            return Err(
                ApiError::new(ErrorCode::Conflict, "upload session is unavailable")
                    .with_detail("reason", "upload_unavailable"),
            );
        }
        Some(upload_id)
    } else {
        None
    };
    let job_id = crate::jobs::new_job_id();
    let owner_kind_enum = if owner_kind == "admin" {
        JobOwnerKind::Admin
    } else {
        JobOwnerKind::Session
    };
    let library_visible = owner_kind_enum == JobOwnerKind::Admin;
    let total_items = plan.items.len() + plan.precheck_failures.len();
    let mut item_inputs: Vec<JobItemInput> = plan
        .items
        .iter()
        .map(|record| JobItemInput {
            index: record.index,
            payload: json!({ "source": record.source }),
        })
        .chain(plan.precheck_failures.iter().map(|failure| JobItemInput {
            index: failure.index,
            payload: json!({ "source": failure.source, "precheck_failed": true }),
        }))
        .collect();
    item_inputs.sort_by_key(|item| item.index);
    crate::jobs::insert_job(
        &tx,
        &NewJob {
            job_id: job_id.clone(),
            kind: JobKind::ImportCommit,
            owner_kind: owner_kind_enum,
            owner_session_id: if owner_kind_enum == JobOwnerKind::Session {
                owner_session_id.clone()
            } else {
                None
            },
            library_visible,
            total: total_items as u32,
            payload: json!({ "draft_id": parsed.draft_id }),
            created_at: now_text.clone(),
        },
        &item_inputs,
    )?;
    let preview_paths: Vec<String> = {
        let mut statement = crate::storage::db::map_db(
            "draft preview list prepare",
            tx.prepare("SELECT relative_path FROM draft_previews WHERE draft_id = ?1"),
        )?;
        let rows = statement
            .query_map(params![parsed.draft_id], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("draft preview list", rows)?
    };
    crate::storage::db::map_db(
        "draft preview delete",
        tx.execute(
            "DELETE FROM draft_previews WHERE draft_id = ?1",
            params![parsed.draft_id],
        ),
    )?;
    crate::storage::db::map_db(
        "draft commit update",
        tx.execute(
            "UPDATE import_drafts
             SET status = 'committed', committed_job_id = ?1, committed_at = ?2
             WHERE draft_id = ?3 AND status = 'open'",
            params![job_id, now_text, parsed.draft_id],
        ),
    )?;
    if let Some(upload_id) = &upload_to_consume {
        crate::import::upload::consume_in_tx(&tx, upload_id, Some(&job_id), &now_text)?;
    }
    let resource = format!("draft:{}", parsed.draft_id);
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "draft_id": parsed.draft_id,
                "job_id": job_id,
                "total_items": total_items,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let result = ImportCommitResult {
        job_id: job_id.clone(),
        draft_id: parsed.draft_id.clone(),
        status: JobStatus::Queued,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    let library_root = state.library.root().to_path_buf();
    for relative_path in preview_paths {
        let _ = fs::remove_file(library_root.join(relative_path));
    }
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok((value, true))
}
