//! Approval rows, lazy expiry, payload / preview digests and requester matching.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ApprovalRequester, ApprovalRequesterKind, ApprovalStatus, ApprovalSummary,
    ApprovalView,
};

use super::not_found;
use crate::process::auth::{self as auth_mod};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::canonical_json::canonical_json_string;
use crate::storage::store::AuditRecord;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Persistence rows, expiry, digests
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub(crate) struct ApprovalRow {
    pub approval_id: String,
    pub action: String,
    pub requester_kind: ApprovalRequesterKind,
    pub requester_session_id: Option<String>,
    pub requester_principal_id: String,
    pub target_session_id: Option<String>,
    pub params_json: String,
    pub payload_digest: String,
    pub preview_digest: String,
    pub status: ApprovalStatus,
    pub created_at: String,
    pub expires_at: String,
    pub expires_epoch: i64,
    pub decided_at: Option<String>,
    pub decided_by_json: Option<String>,
    pub decision_reason: Option<String>,
    pub executed_at: Option<String>,
    pub execution_result_json: Option<String>,
    pub execution_error_json: Option<String>,
    pub revoked_at: Option<String>,
    pub revoked_reason: Option<String>,
}

impl ApprovalRow {
    pub fn params_value(&self) -> Result<Value, ApiError> {
        serde_json::from_str(&self.params_json)
            .map_err(|error| crate::storage::db::internal_error("approval params decode", error))
    }

    fn requester(&self) -> Result<ApprovalRequester, ApiError> {
        Ok(ApprovalRequester {
            kind: self.requester_kind,
            principal_id: self.requester_principal_id.clone(),
            session_id: self.requester_session_id.clone(),
        })
    }

    pub fn view(&self) -> Result<ApprovalView, ApiError> {
        let params = self.params_value()?;
        let decided_by = self
            .decided_by_json
            .as_deref()
            .map(|raw| {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    crate::storage::db::internal_error("approval decided_by decode", error)
                })
            })
            .transpose()?;
        let execution_result = self
            .execution_result_json
            .as_deref()
            .map(|raw| {
                serde_json::from_str::<Value>(raw).map_err(|error| {
                    crate::storage::db::internal_error("approval result decode", error)
                })
            })
            .transpose()?;
        let execution_error = self
            .execution_error_json
            .as_deref()
            .map(|raw| {
                serde_json::from_str::<ApiError>(raw).map_err(|error| {
                    crate::storage::db::internal_error("approval error decode", error)
                })
            })
            .transpose()?;
        Ok(ApprovalView {
            approval_id: self.approval_id.clone(),
            action: self.action.clone(),
            status: self.status,
            requester: self.requester()?,
            target_session_id: self.target_session_id.clone(),
            params,
            payload_digest: self.payload_digest.clone(),
            preview_digest: self.preview_digest.clone(),
            created_at: self.created_at.clone(),
            expires_at: self.expires_at.clone(),
            decided_at: self.decided_at.clone(),
            decided_by,
            decision_reason: self.decision_reason.clone(),
            executed_at: self.executed_at.clone(),
            execution_result,
            execution_error,
            revoked_at: self.revoked_at.clone(),
            revoked_reason: self.revoked_reason.clone(),
        })
    }

    pub fn summary(&self) -> Result<ApprovalSummary, ApiError> {
        Ok(ApprovalSummary::from(&self.view()?))
    }
}

pub(super) const APPROVAL_COLUMNS: &str = "approval_id, action, requester_kind, requester_session_id, \
requester_principal_id, target_session_id, params_json, payload_digest, preview_digest, status, \
created_at, expires_at, expires_epoch, decided_at, decided_by_json, decision_reason, executed_at, \
execution_result_json, execution_error_json, revoked_at, revoked_reason";

pub(super) fn parse_approval_status(text: &str) -> Option<ApprovalStatus> {
    match text {
        "pending" => Some(ApprovalStatus::Pending),
        "approved" => Some(ApprovalStatus::Approved),
        "denied" => Some(ApprovalStatus::Denied),
        "expired" => Some(ApprovalStatus::Expired),
        "revoked" => Some(ApprovalStatus::Revoked),
        "consumed" => Some(ApprovalStatus::Consumed),
        _ => None,
    }
}

fn parse_requester_kind(text: &str) -> Option<ApprovalRequesterKind> {
    match text {
        "ai" => Some(ApprovalRequesterKind::Ai),
        "human" => Some(ApprovalRequesterKind::Human),
        "admin" => Some(ApprovalRequesterKind::Admin),
        _ => None,
    }
}

pub(super) fn row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalRow> {
    let kind_text: String = row.get(2)?;
    let requester_kind = parse_requester_kind(&kind_text).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(format!(
                "invalid approval requester kind {kind_text}"
            ))),
        )
    })?;
    let status_text: String = row.get(9)?;
    let status = parse_approval_status(&status_text).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            9,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(format!(
                "invalid approval status {status_text}"
            ))),
        )
    })?;
    Ok(ApprovalRow {
        approval_id: row.get(0)?,
        action: row.get(1)?,
        requester_kind,
        requester_session_id: row.get(3)?,
        requester_principal_id: row.get(4)?,
        target_session_id: row.get(5)?,
        params_json: row.get(6)?,
        payload_digest: row.get(7)?,
        preview_digest: row.get(8)?,
        status,
        created_at: row.get(10)?,
        expires_at: row.get(11)?,
        expires_epoch: row.get(12)?,
        decided_at: row.get(13)?,
        decided_by_json: row.get(14)?,
        decision_reason: row.get(15)?,
        executed_at: row.get(16)?,
        execution_result_json: row.get(17)?,
        execution_error_json: row.get(18)?,
        revoked_at: row.get(19)?,
        revoked_reason: row.get(20)?,
    })
}

pub(super) fn load_approval(
    conn: &Connection,
    approval_id: &str,
) -> Result<Option<ApprovalRow>, ApiError> {
    let sql = format!("SELECT {APPROVAL_COLUMNS} FROM approvals WHERE approval_id = ?1");
    crate::storage::db::map_db(
        "approval lookup",
        conn.query_row(&sql, params![approval_id], row_from_row)
            .optional(),
    )
}

pub(super) fn require_approval(
    conn: &Connection,
    approval_id: &str,
) -> Result<ApprovalRow, ApiError> {
    load_approval(conn, approval_id)?.ok_or_else(not_found)
}

fn system_audit<'a>(
    at: &'a str,
    command: &'a str,
    resource: Option<&'a str>,
    detail: Value,
) -> AuditRecord<'a> {
    AuditRecord {
        at,
        principal_kind: Some("system"),
        principal_id: Some("core-approval"),
        session_id: None,
        adapter: None,
        request_id: None,
        command,
        resource,
        result: "ok",
        error_code: None,
        detail,
    }
}

/// Lazily persists expiry for due `pending`/`approved` approvals.
pub(crate) fn expire_due_tx(
    conn: &Connection,
    now: i64,
    now_text: &str,
) -> Result<usize, ApiError> {
    let rows: Vec<(String, String, String)> = {
        let mut statement = crate::storage::db::map_db(
            "approval expire select prepare",
            conn.prepare(
                "SELECT approval_id, action, status FROM approvals
                 WHERE status IN ('pending', 'approved') AND expires_epoch <= ?1
                 ORDER BY approval_id ASC",
            ),
        )?;
        let mapped = statement
            .query_map(params![now], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("approval expire select", mapped)?
    };
    let mut expired = 0usize;
    for (approval_id, action, previous_status) in rows {
        let changed = crate::storage::db::map_db(
            "approval expire update",
            conn.execute(
                "UPDATE approvals SET status = 'expired'
                 WHERE approval_id = ?1 AND status = ?2",
                params![approval_id, previous_status],
            ),
        )?;
        if changed == 0 {
            continue;
        }
        let resource = format!("approval:{approval_id}");
        crate::storage::store::insert_audit(
            conn,
            &system_audit(
                now_text,
                "approval.expire",
                Some(&resource),
                json!({
                    "approval_id": approval_id,
                    "previous_status": previous_status,
                    "status": "expired",
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        crate::storage::store::insert_event(
            conn,
            "approval.expired",
            now_text,
            &json!({ "approval_id": approval_id, "action": action }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        expired += 1;
    }
    Ok(expired)
}

pub(crate) fn expire_due(state: &CoreState) -> Result<usize, ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let count = expire_due_tx(&tx, now, &now_text)?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(count)
}

pub(crate) fn payload_digest(action: &str, normalized_params: &Value) -> Result<String, ApiError> {
    let canonical = canonical_json_string(normalized_params)?;
    Ok(auth_mod::sha256_hex(format!(
        "shiori-approval-payload-v1\n{action}\n{canonical}"
    )))
}

pub(crate) fn preview_digest(action: &str, preview_snapshot: &Value) -> Result<String, ApiError> {
    let canonical = canonical_json_string(preview_snapshot)?;
    Ok(auth_mod::sha256_hex(format!(
        "shiori-approval-preview-v1\n{action}\n{canonical}"
    )))
}

pub(super) fn requester_from_auth(auth: &AuthContext) -> ApprovalRequester {
    match auth {
        AuthContext::Admin => ApprovalRequester {
            kind: ApprovalRequesterKind::Admin,
            principal_id: crate::process::sessions::ADMIN_PRINCIPAL_ID.to_string(),
            session_id: None,
        },
        AuthContext::Session(row) => ApprovalRequester {
            kind: match row.principal.kind {
                shiori_api::PrincipalKind::Ai => ApprovalRequesterKind::Ai,
                shiori_api::PrincipalKind::Human => ApprovalRequesterKind::Human,
            },
            principal_id: row.principal.id.clone(),
            session_id: Some(row.session_id.clone()),
        },
    }
}

pub(super) fn requester_matches(auth: &AuthContext, row: &ApprovalRow) -> bool {
    match auth {
        AuthContext::Admin => row.requester_kind == ApprovalRequesterKind::Admin,
        AuthContext::Session(session) => {
            row.requester_session_id.as_deref() == Some(session.session_id.as_str())
                && row.requester_principal_id == session.principal.id
        }
    }
}
