//! Approval-bound retry resolution and one-time consumption.

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{ApiError, ApprovalStatus, BatchStatus};

use super::rows::{ApprovalRow, load_approval, payload_digest, preview_digest, requester_matches};
use super::{conflict, not_found};
use crate::process::dispatch::AuthContext;

// ---------------------------------------------------------------------------
// Retry resolution and consumption
// ---------------------------------------------------------------------------
fn retry_status_error(row: &ApprovalRow) -> Option<ApiError> {
    match row.status {
        ApprovalStatus::Pending => Some(
            conflict("approval_pending", "approval has not been decided")
                .with_detail("status", "pending"),
        ),
        ApprovalStatus::Expired => Some(
            conflict("approval_expired", "approval has expired").with_detail("status", "expired"),
        ),
        ApprovalStatus::Denied | ApprovalStatus::Revoked | ApprovalStatus::Consumed => Some(
            conflict("approval_not_approved", "approval is not approved")
                .with_detail("status", row.status.as_str()),
        ),
        ApprovalStatus::Approved => None,
    }
}

/// Resolves a bound approval for a retrying data/admin request. The caller
/// computes the current preview snapshot so state changes surface as
/// `approval_preview_mismatch`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_retry_tx(
    conn: &Connection,
    auth: &AuthContext,
    expected_action: &str,
    approval_id: &str,
    normalized_params: &Value,
    current_preview: Option<&Value>,
    now: i64,
    _now_text: &str,
) -> Result<ApprovalRow, ApiError> {
    let Some(row) = load_approval(conn, approval_id)? else {
        return Err(not_found());
    };
    if !requester_matches(auth, &row) {
        return Err(not_found());
    }
    if row.action != expected_action {
        return Err(conflict(
            "approval_payload_mismatch",
            "approval action does not match request",
        ));
    }
    let expected_payload = payload_digest(expected_action, normalized_params)?;
    if expected_payload != row.payload_digest {
        return Err(conflict(
            "approval_payload_mismatch",
            "approval parameters do not match request",
        ));
    }
    if let Some(error) = retry_status_error(&row) {
        return Err(error);
    }
    if row.expires_epoch <= now {
        return Err(
            conflict("approval_expired", "approval has expired").with_detail("status", "expired")
        );
    }
    let Some(current_preview) = current_preview else {
        return Err(conflict(
            "approval_preview_mismatch",
            "approval preview digest does not match current state",
        ));
    };
    let current_digest = preview_digest(expected_action, current_preview)?;
    if current_digest != row.preview_digest {
        return Err(conflict(
            "approval_preview_mismatch",
            "approval preview digest does not match current state",
        ));
    }
    Ok(row)
}

pub(crate) fn consume_approval_tx(
    conn: &Connection,
    row: &ApprovalRow,
    executed_at: &str,
    execution_result: &Value,
    actor: Option<&Value>,
) -> Result<(), ApiError> {
    let result_json = serde_json::to_string(execution_result)
        .map_err(|error| crate::storage::db::internal_error("approval result encode", error))?;
    let changed = crate::storage::db::map_db(
        "approval consume update",
        conn.execute(
            "UPDATE approvals
             SET status = 'consumed', executed_at = ?1, execution_result_json = ?2,
                 execution_error_json = NULL
             WHERE approval_id = ?3 AND status = 'approved'",
            params![executed_at, result_json, row.approval_id],
        ),
    )?;
    if changed == 0 {
        return Err(conflict(
            "approval_not_approved",
            "approval is not approved",
        ));
    }
    let mut event = json!({
        "approval_id": row.approval_id,
        "action": row.action,
        "executed_at": executed_at,
    });
    if let Some(actor) = actor {
        event["actor"] = actor.clone();
    }
    crate::storage::store::insert_event(conn, "approval.executed", executed_at, &event)
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    Ok(())
}

fn result_execution_summary(
    value: &Value,
    status: BatchStatus,
    success_count: u32,
    failure_count: u32,
) -> Value {
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| status.as_str().to_string());
    json!({
        "status": status,
        "success_count": success_count,
        "failure_count": failure_count,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn consume_bound_retry_tx(
    conn: &Connection,
    row: &ApprovalRow,
    value: &Value,
    status: BatchStatus,
    success_count: u32,
    failure_count: u32,
    now_text: &str,
    actor: Option<&Value>,
) -> Result<(), ApiError> {
    let summary = result_execution_summary(value, status, success_count, failure_count);
    consume_approval_tx(conn, row, now_text, &summary, actor)
}
