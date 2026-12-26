//! `approval.request`: create-or-reuse with bound attachments.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{ApiError, ApprovalPolicy, CapabilityTier};

use super::policy::load_policy;
use super::rows::{
    ApprovalRow, expire_due_tx, load_approval, payload_digest, preview_digest, requester_from_auth,
    require_approval,
};
use super::{ACTION_SESSION_SET_TIER, DEFAULT_MAX_PENDING_PER_SESSION};
use crate::process::auth::{capability_error, tier_as_str};
use crate::process::dispatch::AuthContext;
use crate::process::sessions::SessionRow;
use crate::process::state::CoreState;
use crate::storage::canonical_json::canonical_json_string;
use crate::storage::time::{format_epoch, now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Create / reuse and attachments
// ---------------------------------------------------------------------------
#[derive(Debug)]
pub(crate) enum CreateOutcome {
    Created(ApprovalRow),
    Reused(ApprovalRow),
    PendingLimit,
}

#[derive(Debug, Clone)]
pub(crate) struct ApprovalAttachment {
    pub action: String,
    pub approval_id: Option<String>,
    pub expires_at: Option<String>,
    pub max_pending: Option<u32>,
}

impl ApprovalAttachment {
    pub fn unavailable(action: &str) -> Self {
        Self {
            action: action.to_string(),
            approval_id: None,
            expires_at: None,
            max_pending: None,
        }
    }

    /// Adds approval fields to an existing rejection error without disturbing
    /// its original code, reason or action-specific details.
    pub fn augment_error(&self, error: &mut ApiError) {
        error
            .details
            .insert("approval_required".to_string(), Value::Bool(true));
        error.details.insert(
            "approval_action".to_string(),
            Value::String(self.action.clone()),
        );
        if let Some(id) = &self.approval_id {
            error
                .details
                .insert("approval_id".to_string(), Value::String(id.clone()));
        }
        if let Some(expires_at) = &self.expires_at {
            error
                .details
                .insert("expires_at".to_string(), Value::String(expires_at.clone()));
        }
        if self.max_pending.is_some() && self.approval_id.is_none() {
            error.details.insert(
                "approval_unavailable".to_string(),
                Value::String("max_pending".to_string()),
            );
        }
    }
}

fn attachment_from_outcome(
    action: &str,
    outcome: &CreateOutcome,
    policy: &ApprovalPolicy,
) -> ApprovalAttachment {
    match outcome {
        CreateOutcome::Created(row) | CreateOutcome::Reused(row) => ApprovalAttachment {
            action: action.to_string(),
            approval_id: Some(row.approval_id.clone()),
            expires_at: Some(row.expires_at.clone()),
            max_pending: None,
        },
        CreateOutcome::PendingLimit => ApprovalAttachment {
            action: action.to_string(),
            approval_id: None,
            expires_at: None,
            max_pending: Some(policy.max_pending_per_session),
        },
    }
}

/// Creates a new pending approval or reuses an existing matching pending one
/// inside the caller's transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_or_reuse_tx(
    conn: &Connection,
    auth: &AuthContext,
    action: &str,
    target_session_id: Option<&str>,
    normalized_params: &Value,
    preview_snapshot: &Value,
    request_id: &str,
    now: i64,
    now_text: &str,
) -> Result<CreateOutcome, ApiError> {
    let _ = expire_due_tx(conn, now, now_text)?;
    let policy = load_policy(conn)?;
    let requester = requester_from_auth(auth);
    let payload_digest = payload_digest(action, normalized_params)?;
    let preview_digest = preview_digest(action, preview_snapshot)?;
    let requester_session_id = requester.session_id.as_deref();
    let existing: Option<String> = crate::storage::db::map_db(
        "approval pending reuse lookup",
        conn.query_row(
            "SELECT approval_id FROM approvals
             WHERE status = 'pending' AND expires_epoch > ?1
               AND requester_kind = ?2
               AND requester_session_id IS ?3
               AND requester_principal_id = ?4
               AND action = ?5
               AND target_session_id IS ?6
               AND payload_digest = ?7
             ORDER BY created_at ASC, approval_id ASC
             LIMIT 1",
            params![
                now,
                requester.kind.as_str(),
                requester_session_id,
                requester.principal_id,
                action,
                target_session_id,
                payload_digest,
            ],
            |row| row.get::<_, String>(0),
        )
        .optional(),
    )?;
    if let Some(existing_id) = existing
        && let Some(row) = load_approval(conn, &existing_id)?
    {
        return Ok(CreateOutcome::Reused(row));
    }
    let pending_count: i64 = crate::storage::db::map_db(
        "approval pending count",
        conn.query_row(
            "SELECT COUNT(*) FROM approvals
             WHERE status = 'pending' AND expires_epoch > ?1
               AND requester_kind = ?2
               AND requester_session_id IS ?3
               AND requester_principal_id = ?4",
            params![
                now,
                requester.kind.as_str(),
                requester_session_id,
                requester.principal_id,
            ],
            |row| row.get(0),
        ),
    )?;
    if pending_count.max(0) as u64 >= policy.max_pending_per_session as u64 {
        return Ok(CreateOutcome::PendingLimit);
    }
    let approval_id = uuid::Uuid::new_v4().to_string();
    let expires_epoch = now.saturating_add(policy.approval_ttl_seconds as i64);
    let expires_at = format_epoch(expires_epoch);
    let params_json = canonical_json_string(normalized_params)?;
    crate::storage::db::map_db(
        "approval insert",
        conn.execute(
            "INSERT INTO approvals(
                approval_id, action, requester_kind, requester_session_id,
                requester_principal_id, target_session_id, params_json,
                payload_digest, preview_digest, status, created_at, expires_at,
                expires_epoch
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10, ?11, ?12)",
            params![
                approval_id,
                action,
                requester.kind.as_str(),
                requester_session_id,
                requester.principal_id,
                target_session_id,
                params_json,
                payload_digest,
                preview_digest,
                now_text,
                expires_at,
                expires_epoch,
            ],
        ),
    )?;
    let resource = format!("approval:{approval_id}");
    crate::storage::store::insert_audit(
        conn,
        &auth.audit_record(
            now_text,
            request_id,
            "approval.request",
            Some(&resource),
            "ok",
            None,
            json!({
                "action": action,
                "payload_digest": payload_digest,
                "preview_digest": preview_digest,
                "expires_at": expires_at,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        conn,
        "approval.requested",
        now_text,
        &json!({
            "approval_id": approval_id,
            "action": action,
            "expires_at": expires_at,
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    let row = require_approval(conn, &approval_id)?;
    Ok(CreateOutcome::Created(row))
}

/// Best-effort auto approval creation used on rejection paths: unavailable
/// limits and database failures degrade to `approval_unavailable=max_pending`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_create_or_reuse_tx(
    conn: &Connection,
    auth: &AuthContext,
    action: &str,
    target_session_id: Option<&str>,
    normalized_params: &Value,
    preview_snapshot: &Value,
    request_id: &str,
    now: i64,
    now_text: &str,
) -> ApprovalAttachment {
    let policy = match load_policy(conn) {
        Ok(policy) => policy,
        Err(error) => {
            log_auto_approval_failure(action, &error);
            let mut attachment = ApprovalAttachment::unavailable(action);
            attachment.max_pending = Some(DEFAULT_MAX_PENDING_PER_SESSION);
            return attachment;
        }
    };
    match create_or_reuse_tx(
        conn,
        auth,
        action,
        target_session_id,
        normalized_params,
        preview_snapshot,
        request_id,
        now,
        now_text,
    ) {
        Ok(outcome) => attachment_from_outcome(action, &outcome, &policy),
        Err(error) => {
            log_auto_approval_failure(action, &error);
            let mut attachment = ApprovalAttachment::unavailable(action);
            attachment.max_pending = Some(policy.max_pending_per_session);
            attachment
        }
    }
}

fn log_auto_approval_failure(action: &str, error: &ApiError) {
    crate::process::log::error(
        "auto_approval_failed",
        &[
            ("action", Value::String(action.to_string())),
            ("error_code", Value::String(error.code.as_str().to_string())),
            ("detail", Value::String(error.to_string())),
        ],
    );
}

/// Capability rejection helper used by dispatch for data sessions.
pub(crate) fn capability_approval_error(
    state: &CoreState,
    auth: &AuthContext,
    row: &SessionRow,
    required_tier: CapabilityTier,
    method: &str,
    request_id: &str,
) -> ApiError {
    let mut error = capability_error(required_tier, row.tier, method);
    let normalized = json!({
        "session_id": row.session_id,
        "tier": tier_as_str(required_tier),
    });
    let preview = json!({
        "session_id": row.session_id,
        "status": crate::process::sessions::status_as_str(row.status_at(now_epoch())),
        "current_tier": tier_as_str(row.tier),
        "requested_tier": tier_as_str(required_tier),
    });
    let attachment = {
        let now = now_epoch();
        let now_text = now_rfc3339();
        match state.db.lock().transaction() {
            Ok(tx) => {
                let attachment = try_create_or_reuse_tx(
                    &tx,
                    auth,
                    ACTION_SESSION_SET_TIER,
                    Some(row.session_id.as_str()),
                    &normalized,
                    &preview,
                    request_id,
                    now,
                    &now_text,
                );
                if let Err(db_error) = tx.commit() {
                    crate::process::log::error(
                        "auto_approval_commit_failed",
                        &[("detail", Value::String(db_error.to_string()))],
                    );
                }
                attachment
            }
            Err(db_error) => {
                crate::process::log::error(
                    "auto_approval_tx_failed",
                    &[("detail", Value::String(db_error.to_string()))],
                );
                let mut attachment = ApprovalAttachment::unavailable(ACTION_SESSION_SET_TIER);
                attachment.max_pending = Some(DEFAULT_MAX_PENDING_PER_SESSION);
                attachment
            }
        }
    };
    error.details.insert(
        "reason".to_string(),
        Value::String("approval_required".to_string()),
    );
    attachment.augment_error(&mut error);
    error
}
