//! `admin.approval.execute`: preview recomputation and one-shot action execution.

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ApprovalExecuteParams, ApprovalExecuteResult, ApprovalStatus, ErrorCode,
    IDEMPOTENCY_RETENTION_SECONDS,
};

use super::normalize::parse_field_string;
use super::request::session_status_text;
use super::retry::consume_approval_tx;
use super::rows::{ApprovalRow, expire_due, expire_due_tx, preview_digest, require_approval};
use super::simulate::{retention_purge_preview_items, simulate_trash_normalized};
use super::snapshot::metadata_preview_snapshot_for_normalized;
use super::{
    ACTION_ASSETS_TRASH, ACTION_MERGE_METADATA, ACTION_RETENTION_PURGE, ACTION_REVERT_METADATA,
    ACTION_SESSION_SET_TIER, ACTION_UPDATE_METADATA, conflict, invalid, is_executable_action,
};
use crate::process::auth::{parse_tier, tier_as_str, tier_rank};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Preview recomputation for execute
// ---------------------------------------------------------------------------
pub(crate) fn recompute_preview_snapshot(
    conn: &Connection,
    action: &str,
    normalized_params: &Value,
    now: i64,
) -> Result<Option<Value>, ApiError> {
    match action {
        ACTION_SESSION_SET_TIER => {
            let Some(session_id) = normalized_params.get("session_id").and_then(Value::as_str)
            else {
                return Ok(None);
            };
            let Some(requested_tier) = normalized_params.get("tier").and_then(Value::as_str) else {
                return Ok(None);
            };
            let Some(row) = crate::process::sessions::find_session_by_id(conn, session_id)? else {
                return Ok(None);
            };
            Ok(Some(json!({
                "session_id": session_id,
                "status": session_status_text(&row, now),
                "current_tier": tier_as_str(row.tier),
                "requested_tier": requested_tier,
            })))
        }
        ACTION_RETENTION_PURGE => {
            let Some(items_values) = normalized_params.get("items").and_then(Value::as_array)
            else {
                return Ok(None);
            };
            let mut items = Vec::new();
            for raw in items_values {
                let Some(object) = raw.as_object() else {
                    return Ok(None);
                };
                let Some(asset_id) = object.get("asset_id").and_then(Value::as_str) else {
                    return Ok(None);
                };
                let expected = object
                    .get("expected_version")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                items.push((asset_id.to_string(), expected));
            }
            let (preview_items, _) = retention_purge_preview_items(conn, &items, false)?;
            Ok(Some(json!({ "items": preview_items })))
        }
        ACTION_ASSETS_TRASH => {
            let simulation = simulate_trash_normalized(conn, normalized_params)?;
            Ok(Some(simulation.preview_snapshot))
        }
        ACTION_UPDATE_METADATA | ACTION_REVERT_METADATA | ACTION_MERGE_METADATA => {
            metadata_preview_snapshot_for_normalized(conn, action, normalized_params)
        }
        _ => Ok(None),
    }
}

fn action_not_executable() -> ApiError {
    invalid(
        "this approval action is executed by retrying the bound request",
        "action",
        "action_not_executable",
    )
}

fn record_execution_error_tx(
    conn: &Connection,
    approval_id: &str,
    error: &ApiError,
) -> Result<(), ApiError> {
    let error_json = serde_json::to_string(error)
        .map_err(|error| crate::storage::db::internal_error("approval error encode", error))?;
    crate::storage::db::map_db(
        "approval execution error update",
        conn.execute(
            "UPDATE approvals SET execution_error_json = ?1
             WHERE approval_id = ?2 AND status = 'approved'",
            params![error_json, approval_id],
        ),
    )?;
    Ok(())
}

fn recheck_session_execution(
    conn: &Connection,
    action: &str,
    params: &Value,
    now: i64,
) -> Result<(), ApiError> {
    match action {
        ACTION_SESSION_SET_TIER => {
            let Some(session_id) = params.get("session_id").and_then(Value::as_str) else {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "approval params are invalid",
                ));
            };
            let Some(tier_text) = params.get("tier").and_then(Value::as_str) else {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "approval params are invalid",
                ));
            };
            let Some(requested) = parse_tier(tier_text) else {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "approval params are invalid",
                ));
            };
            let Some(row) = crate::process::sessions::find_session_by_id(conn, session_id)? else {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "target session no longer exists",
                ));
            };
            match row.status_at(now) {
                shiori_api::SessionStatus::Active => {}
                shiori_api::SessionStatus::Revoked => {
                    return Err(ApiError::new(ErrorCode::Conflict, "session is revoked")
                        .with_detail("reason", "session_revoked"));
                }
                shiori_api::SessionStatus::Expired => {
                    return Err(ApiError::new(ErrorCode::Conflict, "session is expired")
                        .with_detail("reason", "session_expired"));
                }
            }
            if tier_rank(row.tier) >= tier_rank(requested) {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "session tier no longer matches approval",
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

struct ActionExecution {
    result: Value,
    retention_changed: bool,
}

#[allow(clippy::too_many_arguments)]
fn run_action_tx(
    conn: &Connection,
    auth: &AuthContext,
    row: &ApprovalRow,
    params: &Value,
    request_id: &str,
    now: i64,
    now_text: &str,
) -> Result<ActionExecution, ApiError> {
    match row.action.as_str() {
        ACTION_SESSION_SET_TIER => {
            let session_id = params
                .get("session_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    invalid(
                        "approval params are missing session_id",
                        "session_id",
                        "invalid_value",
                    )
                })?;
            let tier_text = params.get("tier").and_then(Value::as_str).ok_or_else(|| {
                invalid("approval params are missing tier", "tier", "invalid_value")
            })?;
            let tier = parse_tier(tier_text).ok_or_else(|| {
                invalid(
                    "approval params contain an invalid tier",
                    "tier",
                    "invalid_value",
                )
            })?;
            let result = crate::process::sessions::set_tier_in_tx(
                conn,
                session_id,
                tier,
                request_id,
                now,
                now_text,
                Some(&row.approval_id),
            )?;
            Ok(ActionExecution {
                result,
                retention_changed: false,
            })
        }
        ACTION_RETENTION_PURGE => {
            let raw_items = params
                .get("items")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    invalid(
                        "approval params are missing items",
                        "items",
                        "invalid_value",
                    )
                })?;
            let mut items = Vec::with_capacity(raw_items.len());
            for raw in raw_items {
                let item = raw.as_object().ok_or_else(|| {
                    invalid("approval item must be an object", "items", "invalid_type")
                })?;
                let asset_id = item
                    .get("asset_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        invalid(
                            "approval item is missing asset_id",
                            "asset_id",
                            "missing_field",
                        )
                    })?
                    .to_string();
                let expected_version = item
                    .get("expected_version")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                items.push((asset_id, expected_version));
            }
            let outcome = crate::assets::retention::apply_purge_tx(
                conn,
                auth,
                &items,
                false,
                request_id,
                now,
                now_text,
                Some(&row.approval_id),
            )?;
            Ok(ActionExecution {
                result: outcome.value,
                retention_changed: outcome.any_changed,
            })
        }
        _ => Err(action_not_executable()),
    }
}

pub(crate) fn execute(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match execute_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn execute_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.approval.execute";
    crate::process::params::check_known_keys(values, &["approval_id"], "approval execute params")?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let approval_id = parse_field_string(object, "approval_id")?.to_string();
    let _parsed: ApprovalExecuteParams = crate::process::params::deserialize(values)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    // Same-key replay precedes filesystem validation (contract §6.1).
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }
    let _ = expire_due(state)?;
    let mut conn = state.db.lock();
    let mut tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let row = require_approval(&tx, &approval_id)?;
    if matches!(
        row.status,
        ApprovalStatus::Pending | ApprovalStatus::Approved
    ) && row.expires_epoch <= now
    {
        let _ = expire_due_tx(&tx, now, &now_text)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Err(ApiError::new(ErrorCode::Conflict, "approval has expired")
            .with_detail("reason", "approval_expired")
            .with_detail("status", "expired"));
    }
    match row.status {
        ApprovalStatus::Approved => {}
        ApprovalStatus::Pending => {
            return Err(
                ApiError::new(ErrorCode::Conflict, "approval is pending approval")
                    .with_detail("reason", "approval_pending")
                    .with_detail("status", "pending"),
            );
        }
        ApprovalStatus::Expired => {
            return Err(ApiError::new(ErrorCode::Conflict, "approval has expired")
                .with_detail("reason", "approval_expired")
                .with_detail("status", "expired"));
        }
        ApprovalStatus::Denied | ApprovalStatus::Revoked | ApprovalStatus::Consumed => {
            return Err(
                ApiError::new(ErrorCode::Conflict, "approval is not approved")
                    .with_detail("reason", "approval_not_approved")
                    .with_detail("status", row.status.as_str()),
            );
        }
    }
    if !is_executable_action(&row.action) {
        return Err(action_not_executable());
    }
    let params = row.params_value()?;
    let current_snapshot = recompute_preview_snapshot(&tx, &row.action, &params, now)?;
    let Some(current_snapshot) = current_snapshot else {
        let error = conflict(
            "approval_preview_mismatch",
            "approval preview digest does not match current state",
        );
        record_execution_error_tx(&tx, &approval_id, &error)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Err(error);
    };
    let digest = preview_digest(&row.action, &current_snapshot)?;
    if digest != row.preview_digest {
        let error = conflict(
            "approval_preview_mismatch",
            "approval preview digest does not match current state",
        );
        record_execution_error_tx(&tx, &approval_id, &error)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Err(error);
    }
    if let Err(error) = recheck_session_execution(&tx, &row.action, &params, now) {
        let mismatch = matches!(
            error.details.get("reason").and_then(Value::as_str),
            Some("approval_preview_mismatch")
        );
        if mismatch {
            record_execution_error_tx(&tx, &approval_id, &error)?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        }
        return Err(error);
    }
    let action_result = {
        let mut savepoint = crate::storage::db::map_db("savepoint begin", tx.savepoint())?;
        match run_action_tx(&savepoint, auth, &row, &params, request_id, now, &now_text) {
            Ok(execution) => {
                crate::storage::db::map_db("savepoint commit", savepoint.commit())?;
                Ok(execution)
            }
            Err(error) => {
                let _ = savepoint.rollback();
                Err(error)
            }
        }
    };
    let execution = match action_result {
        Ok(execution) => execution,
        Err(error) => {
            record_execution_error_tx(&tx, &approval_id, &error)?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Err(error);
        }
    };
    let executed_actor = auth.event_actor();
    consume_approval_tx(
        &tx,
        &row,
        &now_text,
        &execution.result,
        Some(&executed_actor),
    )?;
    let result = ApprovalExecuteResult {
        approval_id: approval_id.clone(),
        action: row.action.clone(),
        status: ApprovalStatus::Consumed,
        executed_at: now_text.clone(),
        result: execution.result,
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
    if execution.retention_changed {
        crate::storage::store::bump_index_generation(&tx)?;
    }
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if execution.retention_changed
        && let Err(error) = crate::library::maintenance::automatic_gc(state, 0)
    {
        crate::process::log::error(
            "retention_purge_gc_failed",
            &[("detail", Value::String(error.to_string()))],
        );
    }
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}
