//! Human approval workflow: policy, request reuse/limits, decisions,
//! execution of admin actions, bound retries and lazy expiry (contract §8.41).

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, ApprovalDecision, ApprovalExecuteParams, ApprovalExecuteResult, ApprovalListParams,
    ApprovalListResult, ApprovalPolicy, ApprovalPolicySetParams, ApprovalRequester,
    ApprovalRequesterKind, ApprovalStatus, ApprovalSummary, ApprovalView, BatchStatus,
    CapabilityTier, ErrorCode, FieldPolicyMode, FieldSourceKind, IDEMPOTENCY_RETENTION_SECONDS,
    LifecycleState, MetadataUpdateMode,
};

use crate::assets::{self, AssetRow};
use crate::auth::{self as auth_mod, capability_error, parse_tier, tier_as_str, tier_rank};
use crate::canonical_json::canonical_json_string;
use crate::db;
use crate::dispatch::AuthContext;
use crate::field_policy;
use crate::metadata::{self, METADATA_FIELD_ORDER, ParsedPatch};
use crate::output_roots::{self, OutputRootRow};
use crate::params;
use crate::sessions::{self, SessionRow};
use crate::state::CoreState;
use crate::store::{self, AuditRecord};
use crate::time::{format_epoch, now_epoch, now_rfc3339};

const POLICY_SETTING: &str = "approval_policy";
const POLICY_UPDATED_SETTING: &str = "approval_policy_updated_at";
const DEFAULT_BULK_DELETE_THRESHOLD: u32 = 10;
const DEFAULT_APPROVAL_TTL_SECONDS: u64 = 3600;
const DEFAULT_RESTRICTED_FIELD_APPROVAL: bool = true;
const DEFAULT_MAX_PENDING_PER_SESSION: u32 = 20;
const MAX_REASON_CHARS: usize = 512;

pub(crate) const ACTION_SESSION_SET_TIER: &str = "session.set_tier";
pub(crate) const ACTION_SESSION_GRANT_OUTPUT_ROOT: &str = "session.grant_output_root";
pub(crate) const ACTION_SESSION_REVOKE_OUTPUT_ROOT: &str = "session.revoke_output_root";
pub(crate) const ACTION_OUTPUT_ROOT_ADD: &str = "output_root.add";
pub(crate) const ACTION_OUTPUT_ROOT_REMOVE: &str = "output_root.remove";
pub(crate) const ACTION_RETENTION_PURGE: &str = "admin.retention.purge";
pub(crate) const ACTION_ASSETS_TRASH: &str = "assets.trash";
pub(crate) const ACTION_UPDATE_METADATA: &str = "assets.update_metadata";
pub(crate) const ACTION_REVERT_METADATA: &str = "assets.revert_metadata";

const ALL_ACTIONS: &[&str] = &[
    ACTION_SESSION_SET_TIER,
    ACTION_SESSION_GRANT_OUTPUT_ROOT,
    ACTION_SESSION_REVOKE_OUTPUT_ROOT,
    ACTION_OUTPUT_ROOT_ADD,
    ACTION_OUTPUT_ROOT_REMOVE,
    ACTION_RETENTION_PURGE,
    ACTION_ASSETS_TRASH,
    ACTION_UPDATE_METADATA,
    ACTION_REVERT_METADATA,
];

const EXECUTABLE_ACTIONS: &[&str] = &[
    ACTION_SESSION_SET_TIER,
    ACTION_SESSION_GRANT_OUTPUT_ROOT,
    ACTION_SESSION_REVOKE_OUTPUT_ROOT,
    ACTION_OUTPUT_ROOT_ADD,
    ACTION_OUTPUT_ROOT_REMOVE,
    ACTION_RETENTION_PURGE,
];

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn conflict(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

fn is_executable_action(action: &str) -> bool {
    EXECUTABLE_ACTIONS.contains(&action)
}

fn is_session_action(action: &str) -> bool {
    matches!(
        action,
        ACTION_SESSION_SET_TIER
            | ACTION_SESSION_GRANT_OUTPUT_ROOT
            | ACTION_SESSION_REVOKE_OUTPUT_ROOT
    )
}

fn is_admin_only_action(action: &str) -> bool {
    matches!(
        action,
        ACTION_OUTPUT_ROOT_ADD | ACTION_OUTPUT_ROOT_REMOVE | ACTION_RETENTION_PURGE
    )
}

// ---------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------

pub(crate) fn load_policy(conn: &Connection) -> Result<ApprovalPolicy, ApiError> {
    let mut policy = ApprovalPolicy {
        bulk_delete_threshold: DEFAULT_BULK_DELETE_THRESHOLD,
        approval_ttl_seconds: DEFAULT_APPROVAL_TTL_SECONDS,
        restricted_field_approval: DEFAULT_RESTRICTED_FIELD_APPROVAL,
        max_pending_per_session: DEFAULT_MAX_PENDING_PER_SESSION,
        updated_at: None,
    };
    if let Some(raw) = store::get_setting(conn, POLICY_SETTING)? {
        let value: Value = serde_json::from_str(&raw)
            .map_err(|error| db::internal_error("approval policy decode", error))?;
        if let Some(value) = value.get("bulk_delete_threshold").and_then(Value::as_u64) {
            policy.bulk_delete_threshold = value.min(u32::MAX as u64) as u32;
        }
        if let Some(value) = value.get("approval_ttl_seconds").and_then(Value::as_u64) {
            policy.approval_ttl_seconds = value;
        }
        if let Some(value) = value
            .get("restricted_field_approval")
            .and_then(Value::as_bool)
        {
            policy.restricted_field_approval = value;
        }
        if let Some(value) = value.get("max_pending_per_session").and_then(Value::as_u64) {
            policy.max_pending_per_session = value.min(u32::MAX as u64) as u32;
        }
    }
    policy.updated_at = store::get_setting(conn, POLICY_UPDATED_SETTING)?;
    Ok(policy)
}

fn save_policy(conn: &Connection, policy: &ApprovalPolicy) -> Result<(), ApiError> {
    let value = json!({
        "bulk_delete_threshold": policy.bulk_delete_threshold,
        "approval_ttl_seconds": policy.approval_ttl_seconds,
        "restricted_field_approval": policy.restricted_field_approval,
        "max_pending_per_session": policy.max_pending_per_session,
    });
    let encoded = serde_json::to_string(&value)
        .map_err(|error| db::internal_error("approval policy encode", error))?;
    store::set_setting(conn, POLICY_SETTING, &encoded)
}

fn policy_view(policy: &ApprovalPolicy) -> Result<Value, ApiError> {
    serde_json::to_value(policy).map_err(|error| db::internal_error("result encode", error))
}

pub(crate) fn policy_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(values, &[], "approval policy get params")?;
        let _: shiori_api::EmptyParams = params::deserialize(values)?;
        let _ = expire_due(state)?;
        let conn = state.db.lock();
        let policy = load_policy(&conn)?;
        policy_view(&policy)
    })();
    (result, false)
}

pub(crate) fn policy_set(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match policy_set_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn parse_policy_patch(values: &Value) -> Result<ApprovalPolicySetParams, ApiError> {
    params::check_known_keys(
        values,
        &[
            "bulk_delete_threshold",
            "approval_ttl_seconds",
            "restricted_field_approval",
            "max_pending_per_session",
        ],
        "approval policy set params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let parse_u32 = |field: &str, min: u32, max: u32| -> Result<Option<u32>, ApiError> {
        let Some(value) = object.get(field) else {
            return Ok(None);
        };
        let Some(number) = value.as_u64() else {
            return Err(invalid(
                format!("{field} must be an integer"),
                field,
                "invalid_type",
            ));
        };
        if !(min as u64..=max as u64).contains(&number) {
            return Err(invalid(
                format!("{field} must be between {min} and {max}"),
                field,
                "out_of_range",
            ));
        }
        Ok(Some(number as u32))
    };
    let bulk_delete_threshold = parse_u32("bulk_delete_threshold", 0, 1000)?;
    let approval_ttl_seconds = match object.get("approval_ttl_seconds") {
        None => None,
        Some(value) => {
            let Some(number) = value.as_u64() else {
                return Err(invalid(
                    "approval_ttl_seconds must be an integer",
                    "approval_ttl_seconds",
                    "invalid_type",
                ));
            };
            if !(60..=86400).contains(&number) {
                return Err(invalid(
                    "approval_ttl_seconds must be between 60 and 86400",
                    "approval_ttl_seconds",
                    "out_of_range",
                ));
            }
            Some(number)
        }
    };
    let restricted_field_approval = match object.get("restricted_field_approval") {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => {
            return Err(invalid(
                "restricted_field_approval must be a boolean",
                "restricted_field_approval",
                "invalid_type",
            ));
        }
    };
    let max_pending_per_session = parse_u32("max_pending_per_session", 1, 100)?;
    Ok(ApprovalPolicySetParams {
        bulk_delete_threshold,
        approval_ttl_seconds,
        restricted_field_approval,
        max_pending_per_session,
    })
}

fn policy_set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.approval.policy.set";
    let parsed = parse_policy_patch(values)?;
    let _ = expire_due(state)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let previous = load_policy(&tx)?;
    let updated = ApprovalPolicy {
        bulk_delete_threshold: parsed
            .bulk_delete_threshold
            .unwrap_or(previous.bulk_delete_threshold),
        approval_ttl_seconds: parsed
            .approval_ttl_seconds
            .unwrap_or(previous.approval_ttl_seconds),
        restricted_field_approval: parsed
            .restricted_field_approval
            .unwrap_or(previous.restricted_field_approval),
        max_pending_per_session: parsed
            .max_pending_per_session
            .unwrap_or(previous.max_pending_per_session),
        updated_at: previous.updated_at.clone(),
    };
    let unchanged = updated.bulk_delete_threshold == previous.bulk_delete_threshold
        && updated.approval_ttl_seconds == previous.approval_ttl_seconds
        && updated.restricted_field_approval == previous.restricted_field_approval
        && updated.max_pending_per_session == previous.max_pending_per_session;
    if unchanged {
        let value = policy_view(&previous)?;
        if let Some(key) = idempotency_key {
            store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &value,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
            db::map_db("transaction commit", tx.commit())?;
        }
        return Ok(value);
    }
    let mut next = updated;
    next.updated_at = Some(now_text.clone());
    save_policy(&tx, &next)?;
    store::set_setting(&tx, POLICY_UPDATED_SETTING, &now_text)?;
    let previous_value = serde_json::to_value(&previous)
        .map_err(|error| db::internal_error("result encode", error))?;
    let new_value =
        serde_json::to_value(&next).map_err(|error| db::internal_error("result encode", error))?;
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some("approval_policy"),
            "ok",
            None,
            json!({ "previous": previous_value, "new": new_value }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    let value = policy_view(&next)?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
    crate::fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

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
            .map_err(|error| db::internal_error("approval params decode", error))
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
                serde_json::from_str::<Value>(raw)
                    .map_err(|error| db::internal_error("approval decided_by decode", error))
            })
            .transpose()?;
        let execution_result = self
            .execution_result_json
            .as_deref()
            .map(|raw| {
                serde_json::from_str::<Value>(raw)
                    .map_err(|error| db::internal_error("approval result decode", error))
            })
            .transpose()?;
        let execution_error = self
            .execution_error_json
            .as_deref()
            .map(|raw| {
                serde_json::from_str::<ApiError>(raw)
                    .map_err(|error| db::internal_error("approval error decode", error))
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

const APPROVAL_COLUMNS: &str = "approval_id, action, requester_kind, requester_session_id, \
requester_principal_id, target_session_id, params_json, payload_digest, preview_digest, status, \
created_at, expires_at, expires_epoch, decided_at, decided_by_json, decision_reason, executed_at, \
execution_result_json, execution_error_json, revoked_at, revoked_reason";

fn parse_approval_status(text: &str) -> Option<ApprovalStatus> {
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

fn row_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalRow> {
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

fn load_approval(conn: &Connection, approval_id: &str) -> Result<Option<ApprovalRow>, ApiError> {
    let sql = format!("SELECT {APPROVAL_COLUMNS} FROM approvals WHERE approval_id = ?1");
    db::map_db(
        "approval lookup",
        conn.query_row(&sql, params![approval_id], row_from_row)
            .optional(),
    )
}

fn require_approval(conn: &Connection, approval_id: &str) -> Result<ApprovalRow, ApiError> {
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
        let mut statement = db::map_db(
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
        db::map_db("approval expire select", mapped)?
    };
    let mut expired = 0usize;
    for (approval_id, action, previous_status) in rows {
        let changed = db::map_db(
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
        store::insert_audit(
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
        .map_err(|error| db::internal_error("audit insert", error))?;
        store::insert_event(
            conn,
            "approval.expired",
            now_text,
            &json!({ "approval_id": approval_id, "action": action }),
        )
        .map_err(|error| db::internal_error("event insert", error))?;
        expired += 1;
    }
    Ok(expired)
}

pub(crate) fn expire_due(state: &CoreState) -> Result<usize, ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let count = expire_due_tx(&tx, now, &now_text)?;
    db::map_db("transaction commit", tx.commit())?;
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

fn requester_from_auth(auth: &AuthContext) -> ApprovalRequester {
    match auth {
        AuthContext::Admin => ApprovalRequester {
            kind: ApprovalRequesterKind::Admin,
            principal_id: sessions::ADMIN_PRINCIPAL_ID.to_string(),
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

fn requester_matches(auth: &AuthContext, row: &ApprovalRow) -> bool {
    match auth {
        AuthContext::Admin => row.requester_kind == ApprovalRequesterKind::Admin,
        AuthContext::Session(session) => {
            row.requester_session_id.as_deref() == Some(session.session_id.as_str())
                && row.requester_principal_id == session.principal.id
        }
    }
}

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
    let existing: Option<String> = db::map_db(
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
    let pending_count: i64 = db::map_db(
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
    db::map_db(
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
    store::insert_audit(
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
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_event(
        conn,
        "approval.requested",
        now_text,
        &json!({
            "approval_id": approval_id,
            "action": action,
            "expires_at": expires_at,
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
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
    crate::log::error(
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
        "status": sessions::status_as_str(row.status_at(now_epoch())),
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
                    crate::log::error(
                        "auto_approval_commit_failed",
                        &[("detail", Value::String(db_error.to_string()))],
                    );
                }
                attachment
            }
            Err(db_error) => {
                crate::log::error(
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

/// Output-root grant approval creation on `assets.export` rejection.
fn ensure_output_grant_approval_inner(
    conn: &mut Connection,
    auth: &AuthContext,
    session: &SessionRow,
    root: &OutputRootRow,
    request_id: &str,
) -> ApprovalAttachment {
    let normalized = json!({
        "session_id": session.session_id,
        "root_id": root.root_id,
    });
    let preview = json!({
        "session_id": session.session_id,
        "session_status": sessions::status_as_str(session.status_at(now_epoch())),
        "root_id": root.root_id,
        "root_path": root.path,
        "granted": false,
    });
    let now = now_epoch();
    let now_text = now_rfc3339();
    match conn.transaction() {
        Ok(tx) => {
            let attachment = try_create_or_reuse_tx(
                &tx,
                auth,
                ACTION_SESSION_GRANT_OUTPUT_ROOT,
                Some(session.session_id.as_str()),
                &normalized,
                &preview,
                request_id,
                now,
                &now_text,
            );
            if let Err(db_error) = tx.commit() {
                crate::log::error(
                    "auto_approval_commit_failed",
                    &[("detail", Value::String(db_error.to_string()))],
                );
            }
            attachment
        }
        Err(db_error) => {
            crate::log::error(
                "auto_approval_tx_failed",
                &[("detail", Value::String(db_error.to_string()))],
            );
            let mut attachment = ApprovalAttachment::unavailable(ACTION_SESSION_GRANT_OUTPUT_ROOT);
            attachment.max_pending = Some(DEFAULT_MAX_PENDING_PER_SESSION);
            attachment
        }
    }
}

pub(crate) fn ensure_output_grant_approval(
    state: &CoreState,
    auth: &AuthContext,
    session: &SessionRow,
    root: &OutputRootRow,
    request_id: &str,
) -> ApprovalAttachment {
    let mut conn = state.db.lock();
    ensure_output_grant_approval_inner(&mut conn, auth, session, root, request_id)
}

pub(crate) fn ensure_output_grant_approval_conn(
    conn: &mut Connection,
    auth: &AuthContext,
    session: &SessionRow,
    root: &OutputRootRow,
    request_id: &str,
) -> ApprovalAttachment {
    ensure_output_grant_approval_inner(conn, auth, session, root, request_id)
}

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
) -> Result<(), ApiError> {
    let result_json = serde_json::to_string(execution_result)
        .map_err(|error| db::internal_error("approval result encode", error))?;
    let changed = db::map_db(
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
    store::insert_event(
        conn,
        "approval.executed",
        executed_at,
        &json!({
            "approval_id": row.approval_id,
            "action": row.action,
            "executed_at": executed_at,
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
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

pub(crate) fn consume_bound_retry_tx(
    conn: &Connection,
    row: &ApprovalRow,
    value: &Value,
    status: BatchStatus,
    success_count: u32,
    failure_count: u32,
    now_text: &str,
) -> Result<(), ApiError> {
    let summary = result_execution_summary(value, status, success_count, failure_count);
    consume_approval_tx(conn, row, now_text, &summary)
}

// ---------------------------------------------------------------------------
// Field policy and preview snapshots
// ---------------------------------------------------------------------------

fn kind_as_str(kind: FieldSourceKind) -> &'static str {
    match kind {
        FieldSourceKind::Import => "import",
        FieldSourceKind::Ai => "ai",
        FieldSourceKind::Human => "human",
        FieldSourceKind::Admin => "admin",
        FieldSourceKind::System => "system",
    }
}

fn policy_mode_str(mode: FieldPolicyMode) -> &'static str {
    match mode {
        FieldPolicyMode::Open => "open",
        FieldPolicyMode::Restricted => "restricted",
    }
}

fn field_policies_snapshot(conn: &Connection, fields: &[String]) -> Result<Value, ApiError> {
    let mut ordered: Vec<String> = METADATA_FIELD_ORDER
        .iter()
        .filter(|field| fields.iter().any(|name| name == *field))
        .map(|field| (*field).to_string())
        .collect();
    if ordered.is_empty() {
        ordered = fields.to_vec();
    }
    let mut policies = Vec::with_capacity(ordered.len());
    for field in &ordered {
        let policy = field_policy::load_policy(conn, field)?;
        let allowed_kinds: Vec<&str> = policy
            .allowed_kinds
            .iter()
            .copied()
            .map(kind_as_str)
            .collect();
        policies.push(json!({
            "field": field,
            "mode": policy_mode_str(policy.mode),
            "allowed_kinds": allowed_kinds,
        }));
    }
    Ok(Value::Array(policies))
}

pub(crate) fn restricted_fields_for(
    conn: &Connection,
    fields: &[String],
    requester_kind: &str,
) -> Result<Vec<String>, ApiError> {
    let kind = match requester_kind {
        "ai" => Some(FieldSourceKind::Ai),
        "human" => Some(FieldSourceKind::Human),
        _ => None,
    };
    let Some(kind) = kind else {
        return Ok(Vec::new());
    };
    let mut restricted = Vec::new();
    for field in METADATA_FIELD_ORDER {
        if !fields.iter().any(|name| name == field) {
            continue;
        }
        let policy = field_policy::load_policy(conn, field)?;
        if policy.mode == FieldPolicyMode::Restricted && !policy.allowed_kinds.contains(&kind) {
            restricted.push((*field).to_string());
        }
    }
    Ok(restricted)
}

pub(crate) fn metadata_preview_snapshot(
    conn: &Connection,
    asset: &AssetRow,
    fields: &[String],
) -> Result<Value, ApiError> {
    let policies = field_policies_snapshot(conn, fields)?;
    Ok(json!({
        "asset_id": asset.asset_id,
        "current_version_id": asset.current_version_id,
        "metadata_revision": asset.metadata_revision,
        "lifecycle": assets::lifecycle_as_str(asset.lifecycle),
        "field_policies": policies,
    }))
}

pub(crate) fn metadata_preview_snapshot_for_normalized(
    conn: &Connection,
    action: &str,
    normalized_params: &Value,
) -> Result<Option<Value>, ApiError> {
    let Some(item) = normalized_params
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(Value::as_object)
    else {
        return Ok(None);
    };
    let Some(asset_id) = item.get("asset_id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(None);
    };
    if asset.lifecycle == LifecycleState::Purged {
        return Ok(None);
    }
    let fields = if action == ACTION_UPDATE_METADATA {
        let Some(patch) = item.get("patch") else {
            return Ok(None);
        };
        let parsed = match metadata::parse_patch(patch) {
            Ok(parsed) => parsed,
            Err(_) => return Ok(None),
        };
        parsed
            .touched_fields()
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    } else {
        match item.get("fields").and_then(Value::as_array) {
            Some(fields) => {
                let mut names = Vec::new();
                for field in fields {
                    if let Some(name) = field.as_str()
                        && metadata::METADATA_FIELD_ORDER.contains(&name)
                        && !names.contains(&name.to_string())
                    {
                        names.push(name.to_string());
                    }
                }
                metadata::METADATA_FIELD_ORDER
                    .iter()
                    .filter(|field| names.iter().any(|name| name == *field))
                    .map(|field| (*field).to_string())
                    .collect()
            }
            None => metadata::METADATA_FIELD_ORDER
                .iter()
                .map(|field| (*field).to_string())
                .collect(),
        }
    };
    Ok(Some(metadata_preview_snapshot(conn, &asset, &fields)?))
}

#[derive(Debug, Clone)]
pub(crate) struct BoundRetrySpec {
    pub action: &'static str,
    pub approval_id: String,
    pub normalized_params: Value,
}

/// Appends approval fields to a restricted-field item failure when policy
/// allows field approval, the request is not a dry run and no approval was
/// carried. Returns the error unchanged when no approval applies.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attach_restricted_approval_tx(
    conn: &Connection,
    auth: &AuthContext,
    action: &str,
    normalized_params: &Value,
    preview_snapshot: &Value,
    dry_run: bool,
    now_text: &str,
    request_id: &str,
    mut error: ApiError,
) -> Result<ApiError, ApiError> {
    if dry_run || auth.session().is_none() {
        return Ok(error);
    }
    let policy = load_policy(conn)?;
    if !policy.restricted_field_approval {
        return Ok(error);
    }
    let now = now_epoch();
    let attachment = try_create_or_reuse_tx(
        conn,
        auth,
        action,
        None,
        normalized_params,
        preview_snapshot,
        request_id,
        now,
        now_text,
    );
    attachment.augment_error(&mut error);
    Ok(error)
}

// ---------------------------------------------------------------------------
// Normalization helpers
// ---------------------------------------------------------------------------

pub(crate) fn normalized_update_item_value(
    asset_id: &str,
    expected_revision: u64,
    expected_version: Option<&str>,
    mode: MetadataUpdateMode,
    patch: &Value,
) -> Value {
    let mut object = Map::new();
    object.insert("asset_id".to_string(), Value::String(asset_id.to_string()));
    object.insert(
        "expected_metadata_revision".to_string(),
        Value::from(expected_revision),
    );
    if let Some(version) = expected_version {
        object.insert(
            "expected_version".to_string(),
            Value::String(version.to_string()),
        );
    }
    object.insert(
        "mode".to_string(),
        Value::String(
            match mode {
                MetadataUpdateMode::Merge => "merge",
                MetadataUpdateMode::FillMissing => "fill_missing",
            }
            .to_string(),
        ),
    );
    object.insert("patch".to_string(), patch.clone());
    Value::Object(object)
}

pub(crate) fn normalized_revert_item_value(
    asset_id: &str,
    expected_revision: u64,
    to_revision: u64,
    fields: Option<&[String]>,
) -> Value {
    let mut object = Map::new();
    object.insert("asset_id".to_string(), Value::String(asset_id.to_string()));
    object.insert(
        "expected_metadata_revision".to_string(),
        Value::from(expected_revision),
    );
    object.insert("to_revision".to_string(), Value::from(to_revision));
    if let Some(fields) = fields {
        object.insert(
            "fields".to_string(),
            Value::Array(
                fields
                    .iter()
                    .map(|field| Value::String(field.clone()))
                    .collect(),
            ),
        );
    }
    Value::Object(object)
}

pub(crate) fn normalized_update_command_params(values: &Value) -> Result<Value, ApiError> {
    let items = values
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut normalized_items = Vec::with_capacity(items.len());
    for raw in items {
        let Some(item) = raw.as_object() else {
            normalized_items.push(raw);
            continue;
        };
        let asset_id = item
            .get("asset_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expected_revision = item
            .get("expected_metadata_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let expected_version = item.get("expected_version").and_then(Value::as_str);
        let mode = match item.get("mode").and_then(Value::as_str) {
            Some("fill_missing") => MetadataUpdateMode::FillMissing,
            _ => MetadataUpdateMode::Merge,
        };
        let patch = item.get("patch").cloned().unwrap_or(Value::Null);
        normalized_items.push(normalized_update_item_value(
            asset_id,
            expected_revision,
            expected_version,
            mode,
            &patch,
        ));
    }
    Ok(json!({ "items": normalized_items }))
}

pub(crate) fn normalized_revert_command_params(values: &Value) -> Result<Value, ApiError> {
    let items = values
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut normalized_items = Vec::with_capacity(items.len());
    for raw in items {
        let Some(item) = raw.as_object() else {
            normalized_items.push(raw);
            continue;
        };
        let asset_id = item
            .get("asset_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expected_revision = item
            .get("expected_metadata_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let to_revision = item
            .get("to_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let fields = match item.get("fields") {
            None => None,
            Some(raw_fields) => match crate::metadata_commands::parse_field_names(raw_fields) {
                Ok(fields) => Some(fields),
                Err(_) => Some(
                    raw_fields
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                ),
            },
        };
        normalized_items.push(normalized_revert_item_value(
            asset_id,
            expected_revision,
            to_revision,
            fields.as_deref(),
        ));
    }
    Ok(json!({ "items": normalized_items }))
}

pub(crate) fn normalized_trash_command_params(values: &Value) -> Result<Value, ApiError> {
    let items = values
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut normalized_items = Vec::with_capacity(items.len());
    for raw in items {
        let Some(item) = raw.as_object() else {
            normalized_items.push(raw);
            continue;
        };
        let mut object = Map::new();
        if let Some(asset_id) = item.get("asset_id") {
            object.insert("asset_id".to_string(), asset_id.clone());
        }
        if let Some(expected_version) = item.get("expected_version") {
            object.insert("expected_version".to_string(), expected_version.clone());
        }
        normalized_items.push(Value::Object(object));
    }
    Ok(json!({ "items": normalized_items }))
}

fn parse_field_string<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, ApiError> {
    let Some(value) = object.get(field) else {
        return Err(invalid(
            format!("missing field `{field}`"),
            field,
            "missing_field",
        ));
    };
    let Some(text) = value.as_str() else {
        return Err(invalid(
            format!("{field} must be a string"),
            field,
            "invalid_type",
        ));
    };
    if text.is_empty() {
        return Err(invalid(
            format!("{field} must not be empty"),
            field,
            "invalid_value",
        ));
    }
    Ok(text)
}

fn parse_u64_field(object: &Map<String, Value>, field: &str) -> Result<u64, ApiError> {
    let Some(value) = object.get(field) else {
        return Err(invalid(
            format!("missing field `{field}`"),
            field,
            "missing_field",
        ));
    };
    value.as_u64().ok_or_else(|| {
        invalid(
            format!("{field} must be a non-negative integer"),
            field,
            "invalid_type",
        )
    })
}

pub(crate) struct NormalizedUpdateItem {
    pub normalized: Value,
    pub parsed_patch: ParsedPatch,
    pub asset_id: String,
    pub expected_revision: u64,
    pub expected_version: Option<String>,
}

pub(crate) fn normalize_update_item_strict(raw: &Value) -> Result<NormalizedUpdateItem, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid("item must be an object", "items", "invalid_type"));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_id" | "expected_metadata_revision" | "expected_version" | "mode" | "patch"
        ) {
            return Err(params::unknown_field(key, "assets.update_metadata item"));
        }
    }
    let asset_id = parse_field_string(object, "asset_id")?.to_string();
    let expected_revision = parse_u64_field(object, "expected_metadata_revision")?;
    let expected_version = match object.get("expected_version") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    invalid(
                        "expected_version must be a string",
                        "expected_version",
                        "invalid_type",
                    )
                })?
                .to_string(),
        ),
    };
    let mode = match object.get("mode") {
        None => MetadataUpdateMode::Merge,
        Some(Value::String(text)) if text == "merge" => MetadataUpdateMode::Merge,
        Some(Value::String(text)) if text == "fill_missing" => MetadataUpdateMode::FillMissing,
        Some(Value::String(_)) => {
            return Err(invalid(
                "mode must be merge or fill_missing",
                "mode",
                "invalid_value",
            ));
        }
        Some(_) => {
            return Err(invalid("mode must be a string", "mode", "invalid_type"));
        }
    };
    let Some(patch_raw) = object.get("patch") else {
        return Err(invalid("missing field `patch`", "patch", "missing_field"));
    };
    let parsed_patch = metadata::parse_patch(patch_raw)?;
    metadata::check_self_relations(&parsed_patch, &asset_id)?;
    let normalized = normalized_update_item_value(
        &asset_id,
        expected_revision,
        expected_version.as_deref(),
        mode,
        patch_raw,
    );
    Ok(NormalizedUpdateItem {
        normalized,
        parsed_patch,
        asset_id,
        expected_revision,
        expected_version,
    })
}

pub(crate) struct NormalizedRevertItem {
    pub normalized: Value,
    pub asset_id: String,
    pub expected_revision: u64,
    pub to_revision: u64,
    pub fields: Option<Vec<String>>,
}

pub(crate) fn normalize_revert_item_strict(raw: &Value) -> Result<NormalizedRevertItem, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid("item must be an object", "items", "invalid_type"));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_id" | "expected_metadata_revision" | "to_revision" | "fields"
        ) {
            return Err(params::unknown_field(key, "assets.revert_metadata item"));
        }
    }
    let asset_id = parse_field_string(object, "asset_id")?.to_string();
    let expected_revision = parse_u64_field(object, "expected_metadata_revision")?;
    let to_revision = parse_u64_field(object, "to_revision")?;
    let fields = match object.get("fields") {
        None => None,
        Some(raw_fields) => Some(crate::metadata_commands::parse_field_names(raw_fields)?),
    };
    let normalized =
        normalized_revert_item_value(&asset_id, expected_revision, to_revision, fields.as_deref());
    Ok(NormalizedRevertItem {
        normalized,
        asset_id,
        expected_revision,
        to_revision,
        fields,
    })
}

pub(crate) fn normalize_trash_item_strict(
    raw: &Value,
) -> Result<(String, Option<String>), ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid("item must be an object", "items", "invalid_type"));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "asset_id" | "expected_version") {
            return Err(params::unknown_field(key, "assets.trash item"));
        }
    }
    let asset_id = parse_field_string(object, "asset_id")?.to_string();
    let expected_version = match object.get("expected_version") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    invalid(
                        "expected_version must be a string",
                        "expected_version",
                        "invalid_type",
                    )
                })?
                .to_string(),
        ),
    };
    Ok((asset_id, expected_version))
}

fn parse_batch_items_values<'a>(
    object: &'a Map<String, Value>,
    context: &str,
) -> Result<&'a Vec<Value>, ApiError> {
    let Some(value) = object.get("items") else {
        return Err(invalid("missing field `items`", "items", "missing_field"));
    };
    let Some(items) = value.as_array() else {
        return Err(invalid("items must be an array", "items", "invalid_type"));
    };
    if items.is_empty() {
        return Err(invalid("items must not be empty", "items", "empty_batch"));
    }
    if items.len() > shiori_api::MAX_BATCH_ITEMS {
        return Err(invalid(
            format!("batch exceeds maximum item count in {context}"),
            "items",
            "batch_too_large",
        )
        .with_detail("max_items", shiori_api::MAX_BATCH_ITEMS));
    }
    Ok(items)
}

pub(crate) fn normalized_purge_params(items: &[(String, Option<String>)]) -> Value {
    let values: Vec<Value> = items
        .iter()
        .map(|(asset_id, expected_version)| {
            let mut object = Map::new();
            object.insert("asset_id".to_string(), Value::String(asset_id.clone()));
            if let Some(version) = expected_version {
                object.insert(
                    "expected_version".to_string(),
                    Value::String(version.clone()),
                );
            }
            Value::Object(object)
        })
        .collect();
    json!({ "items": values })
}

pub(crate) fn normalized_trash_items(items: &[(String, Option<String>)]) -> Value {
    normalized_purge_params(items)
}

// ---------------------------------------------------------------------------
// Trash simulation used by approval preview and threshold checks
// ---------------------------------------------------------------------------

pub(crate) struct TrashSimulation {
    pub planned_changes: u32,
    pub preview_snapshot: Value,
}

/// Simulates `assets.trash` over the request order without writing: duplicate
/// entries, stale expected versions and failed preconditions do not count.
pub(crate) fn simulate_trash(
    conn: &Connection,
    items: &[(String, Option<String>, bool)],
) -> Result<TrashSimulation, ApiError> {
    let mut states: BTreeMap<String, Option<(LifecycleState, Option<String>)>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for (asset_id, _, _) in items {
        if !states.contains_key(asset_id) {
            order.push(asset_id.clone());
            let loaded = assets::load_asset(conn, asset_id)?
                .map(|asset| (asset.lifecycle, asset.current_version_id));
            states.insert(asset_id.clone(), loaded);
        }
    }
    let initial_states = states.clone();
    let mut planned_changes = 0u32;
    for (asset_id, expected_version, placement_ok) in items {
        if !placement_ok {
            continue;
        }
        let Some(entry) = states.get_mut(asset_id) else {
            continue;
        };
        let Some((lifecycle, current_version_id)) = entry else {
            continue;
        };
        if *lifecycle == LifecycleState::Purged {
            continue;
        }
        if let Some(expected) = expected_version
            && expected.as_str() != current_version_id.as_deref().unwrap_or("")
        {
            continue;
        }
        if *lifecycle == LifecycleState::Active {
            *lifecycle = LifecycleState::Trashed;
            planned_changes += 1;
        }
    }
    let preview_items: Vec<Value> = order
        .iter()
        .filter_map(|asset_id| {
            let state = initial_states.get(asset_id)?;
            let (lifecycle, current_version_id) = match state {
                Some((lifecycle, version)) => (*lifecycle, version.clone()),
                None => {
                    return Some(json!({
                        "asset_id": asset_id,
                        "state": "missing",
                    }));
                }
            };
            let state_text = match lifecycle {
                LifecycleState::Active => "active",
                LifecycleState::Trashed => "trashed",
                LifecycleState::Purged => "purged",
            };
            let mut object = Map::new();
            object.insert("asset_id".to_string(), Value::String(asset_id.clone()));
            object.insert("state".to_string(), Value::String(state_text.to_string()));
            if let Some(version) = current_version_id {
                object.insert("current_version_id".to_string(), Value::String(version));
            }
            Some(Value::Object(object))
        })
        .collect();
    Ok(TrashSimulation {
        planned_changes,
        preview_snapshot: json!({
            "planned_changes": planned_changes,
            "items": preview_items,
        }),
    })
}

pub(crate) fn simulate_trash_normalized(
    conn: &Connection,
    normalized_params: &Value,
) -> Result<TrashSimulation, ApiError> {
    let mut items = Vec::new();
    for raw in normalized_params
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let Some(object) = raw.as_object() else {
            continue;
        };
        let Some(asset_id) = object.get("asset_id").and_then(Value::as_str) else {
            continue;
        };
        let expected = object
            .get("expected_version")
            .and_then(Value::as_str)
            .map(str::to_string);
        items.push((asset_id.to_string(), expected, true));
    }
    simulate_trash(conn, &items)
}

// ---------------------------------------------------------------------------
// Retention purge preview
// ---------------------------------------------------------------------------

pub(crate) fn retention_purge_preview_items(
    conn: &Connection,
    items: &[(String, Option<String>)],
    strict: bool,
) -> Result<(Vec<Value>, Option<ApiError>), ApiError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut order: Vec<(String, Option<String>)> = Vec::new();
    for (asset_id, expected_version) in items {
        match assets::load_asset(conn, asset_id)? {
            None => {
                if strict {
                    return Ok((Vec::new(), Some(not_found())));
                }
            }
            Some(asset) => {
                if asset.lifecycle == LifecycleState::Purged && strict {
                    return Ok((
                        Vec::new(),
                        Some(not_found().with_detail("reason", "asset_purged")),
                    ));
                }
                if strict
                    && let Some(expected) = expected_version
                    && expected.as_str() != asset.current_version_id.as_deref().unwrap_or("")
                {
                    let error = assets::stale_version_error(
                        conn,
                        &asset.asset_id,
                        asset.current_version_id.as_deref().unwrap_or(""),
                    );
                    return Ok((Vec::new(), Some(error)));
                }
            }
        }
        if seen.insert(asset_id.clone()) {
            order.push((asset_id.clone(), expected_version.clone()));
        }
    }
    let mut preview = Vec::with_capacity(order.len());
    for (asset_id, _) in order {
        let Some(asset) = assets::load_asset(conn, &asset_id)? else {
            preview.push(json!({ "asset_id": asset_id, "lifecycle": "missing" }));
            continue;
        };
        let lifecycle = if asset.lifecycle == LifecycleState::Purged {
            "purged"
        } else {
            assets::lifecycle_as_str(asset.lifecycle)
        };
        let mut object = Map::new();
        object.insert("asset_id".to_string(), Value::String(asset_id));
        object.insert(
            "lifecycle".to_string(),
            Value::String(lifecycle.to_string()),
        );
        if let Some(version) = asset.current_version_id {
            object.insert("current_version_id".to_string(), Value::String(version));
        }
        preview.push(Value::Object(object));
    }
    Ok((preview, None))
}

// ---------------------------------------------------------------------------
// Action request validation for approval.request
// ---------------------------------------------------------------------------

struct ValidatedAction {
    normalized_params: Value,
    preview_snapshot: Value,
    target_session_id: Option<String>,
}

fn active_session(conn: &Connection, session_id: &str, now: i64) -> Result<SessionRow, ApiError> {
    let row = sessions::find_session_by_id(conn, session_id)?.ok_or_else(not_found)?;
    match row.status_at(now) {
        shiori_api::SessionStatus::Active => Ok(row),
        shiori_api::SessionStatus::Revoked => {
            Err(ApiError::new(ErrorCode::Conflict, "session is revoked")
                .with_detail("reason", "session_revoked"))
        }
        shiori_api::SessionStatus::Expired => {
            Err(ApiError::new(ErrorCode::Conflict, "session is expired")
                .with_detail("reason", "session_expired"))
        }
    }
}

/// Status string used in previews for session-bearing actions.
fn session_status_text(row: &SessionRow, now: i64) -> &'static str {
    sessions::status_as_str(row.status_at(now))
}

fn validate_action_params(
    _state: &CoreState,
    conn: &Connection,
    auth: &AuthContext,
    action: &str,
    action_params: &Value,
    now: i64,
    prevalidated_output_root: Option<(String, Option<String>)>,
) -> Result<ValidatedAction, ApiError> {
    let Some(object) = action_params.as_object() else {
        return Err(invalid(
            "action params must be an object",
            "params",
            "invalid_type",
        ));
    };
    match action {
        ACTION_SESSION_SET_TIER => {
            params::check_known_keys(
                action_params,
                &["session_id", "tier"],
                "session.set_tier action params",
            )?;
            let session_id = parse_field_string(object, "session_id")?.to_string();
            let tier_text = parse_field_string(object, "tier")?;
            let Some(requested) = parse_tier(tier_text) else {
                return Err(invalid(
                    "tier must be read_only, metadata_write or full_content_write",
                    "tier",
                    "invalid_value",
                ));
            };
            if let AuthContext::Session(session) = auth
                && session.session_id != session_id
            {
                return Err(ApiError::new(
                    ErrorCode::OutOfScope,
                    "data session can only request its own tier change",
                )
                .with_detail("reason", "target_session_mismatch"));
            }
            let row = active_session(conn, &session_id, now)?;
            if tier_rank(requested) <= tier_rank(row.tier) {
                return Err(invalid(
                    "requested tier must be higher than the current tier",
                    "tier",
                    "approval_not_required",
                ));
            }
            let normalized = json!({
                "session_id": session_id,
                "tier": tier_as_str(requested),
            });
            let preview = json!({
                "session_id": session_id,
                "status": session_status_text(&row, now),
                "current_tier": tier_as_str(row.tier),
                "requested_tier": tier_as_str(requested),
            });
            Ok(ValidatedAction {
                normalized_params: normalized,
                preview_snapshot: preview,
                target_session_id: Some(session_id),
            })
        }
        ACTION_SESSION_GRANT_OUTPUT_ROOT | ACTION_SESSION_REVOKE_OUTPUT_ROOT => {
            let grant = action == ACTION_SESSION_GRANT_OUTPUT_ROOT;
            params::check_known_keys(
                action_params,
                &["session_id", "root_id"],
                "session output root action params",
            )?;
            if grant
                && let AuthContext::Session(session) = auth
                && !auth_mod::tier_allows(session.tier, CapabilityTier::FullContentWrite)
            {
                let mut error = capability_error(
                    CapabilityTier::FullContentWrite,
                    session.tier,
                    "approval.request",
                );
                error
                    .details
                    .insert("action".to_string(), Value::String(action.to_string()));
                return Err(error);
            }
            let session_id = parse_field_string(object, "session_id")?.to_string();
            let root_id = parse_field_string(object, "root_id")?.to_string();
            if let AuthContext::Session(session) = auth
                && session.session_id != session_id
            {
                return Err(ApiError::new(
                    ErrorCode::OutOfScope,
                    "data session can only request its own output scope change",
                )
                .with_detail("reason", "target_session_mismatch"));
            }
            let session_row = active_session(conn, &session_id, now)?;
            let root = output_roots::find_root(conn, &root_id)?.ok_or_else(not_found)?;
            let granted = output_roots::is_granted(conn, &session_id, &root_id)?;
            if grant && granted {
                return Err(invalid(
                    "output root is already granted to this session",
                    "root_id",
                    "approval_not_required",
                ));
            }
            if !grant && !granted {
                return Err(invalid(
                    "output root is not granted to this session",
                    "root_id",
                    "approval_not_required",
                ));
            }
            let normalized = json!({ "session_id": session_id, "root_id": root_id });
            let preview = json!({
                "session_id": session_id,
                "session_status": session_status_text(&session_row, now),
                "root_id": root_id,
                "root_path": root.path,
                "granted": granted,
            });
            Ok(ValidatedAction {
                normalized_params: normalized,
                preview_snapshot: preview,
                target_session_id: Some(session_id),
            })
        }
        ACTION_OUTPUT_ROOT_ADD => {
            let Some((canonical, label)) = prevalidated_output_root else {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "output root was not validated",
                ));
            };
            let existing: Option<String> = db::map_db(
                "output root duplicate check",
                conn.query_row(
                    "SELECT root_id FROM output_roots WHERE path = ?1",
                    params![canonical],
                    |row| row.get(0),
                )
                .optional(),
            )?;
            if let Some(existing_id) = existing {
                return Err(
                    ApiError::new(ErrorCode::Conflict, "output root already exists")
                        .with_detail("reason", "output_root_exists")
                        .with_detail("root_id", existing_id),
                );
            }
            let mut normalized = Map::new();
            normalized.insert("path".to_string(), Value::String(canonical.clone()));
            let mut preview = Map::new();
            preview.insert("canonical_path".to_string(), Value::String(canonical));
            if let Some(label) = &label {
                normalized.insert("label".to_string(), Value::String(label.clone()));
                preview.insert("label".to_string(), Value::String(label.clone()));
            }
            preview.insert("exists".to_string(), Value::Bool(true));
            preview.insert("writable".to_string(), Value::Bool(true));
            preview.insert("overlaps_library".to_string(), Value::Bool(false));
            Ok(ValidatedAction {
                normalized_params: Value::Object(normalized),
                preview_snapshot: Value::Object(preview),
                target_session_id: None,
            })
        }
        ACTION_OUTPUT_ROOT_REMOVE => {
            params::check_known_keys(
                action_params,
                &["root_id"],
                "output_root.remove action params",
            )?;
            let root_id = parse_field_string(object, "root_id")?.to_string();
            let root = output_roots::find_root(conn, &root_id)?.ok_or_else(not_found)?;
            Ok(ValidatedAction {
                normalized_params: json!({ "root_id": root_id }),
                preview_snapshot: json!({
                    "root_id": root_id,
                    "path": root.path,
                    "exists": true,
                }),
                target_session_id: None,
            })
        }
        ACTION_RETENTION_PURGE => {
            params::check_known_keys(action_params, &["items"], "retention purge action params")?;
            let raw_items = parse_batch_items_values(object, "retention purge action params")?;
            let mut items = Vec::with_capacity(raw_items.len());
            for raw in raw_items {
                let Some(item) = raw.as_object() else {
                    return Err(invalid("item must be an object", "items", "invalid_type"));
                };
                for key in item.keys() {
                    if !matches!(key.as_str(), "asset_id" | "expected_version") {
                        return Err(params::unknown_field(key, "retention purge item"));
                    }
                }
                let asset_id = parse_field_string(item, "asset_id")?.to_string();
                let expected_version = match item.get("expected_version") {
                    None => None,
                    Some(value) => Some(
                        value
                            .as_str()
                            .filter(|text| !text.is_empty())
                            .ok_or_else(|| {
                                invalid(
                                    "expected_version must be a string",
                                    "expected_version",
                                    "invalid_type",
                                )
                            })?
                            .to_string(),
                    ),
                };
                items.push((asset_id, expected_version));
            }
            let (preview_items, error) = retention_purge_preview_items(conn, &items, true)?;
            if let Some(error) = error {
                return Err(error);
            }
            let normalized = normalized_purge_params(&items);
            let preview = json!({ "items": preview_items });
            Ok(ValidatedAction {
                normalized_params: normalized,
                preview_snapshot: preview,
                target_session_id: None,
            })
        }
        ACTION_ASSETS_TRASH => {
            params::check_known_keys(action_params, &["items"], "assets.trash action params")?;
            let raw_items = parse_batch_items_values(object, "assets.trash action params")?;
            let mut items = Vec::new();
            for raw in raw_items {
                let (asset_id, expected) = normalize_trash_item_strict(raw)?;
                items.push((asset_id, expected));
            }
            let policy = load_policy(conn)?;
            let simulation = simulate_trash_normalized(conn, &normalized_trash_items(&items))?;
            if simulation.planned_changes <= policy.bulk_delete_threshold {
                return Err(invalid(
                    "planned trash changes do not exceed the bulk delete threshold",
                    "items",
                    "approval_not_required",
                ));
            }
            Ok(ValidatedAction {
                normalized_params: normalized_trash_items(&items),
                preview_snapshot: simulation.preview_snapshot,
                target_session_id: None,
            })
        }
        ACTION_UPDATE_METADATA => {
            params::check_known_keys(
                action_params,
                &["items"],
                "assets.update_metadata action params",
            )?;
            let raw_items =
                parse_batch_items_values(object, "assets.update_metadata action params")?;
            if raw_items.len() != 1 {
                return Err(invalid(
                    "approval action requires exactly one metadata item",
                    "items",
                    "single_item_required",
                ));
            }
            let item = normalize_update_item_strict(&raw_items[0])?;
            let Some(asset) = assets::load_asset(conn, &item.asset_id)? else {
                return Err(not_found());
            };
            if asset.lifecycle == LifecycleState::Purged {
                return Err(not_found());
            }
            if asset.lifecycle == LifecycleState::Trashed {
                return Err(assets::asset_not_active_error());
            }
            if asset.metadata_revision != item.expected_revision {
                return Err(assets::stale_revision_error(conn, &asset)?);
            }
            if let Some(expected) = &item.expected_version
                && expected.as_str() != asset.current_version_id.as_deref().unwrap_or("")
            {
                return Err(assets::stale_version_error(
                    conn,
                    &asset.asset_id,
                    asset.current_version_id.as_deref().unwrap_or(""),
                ));
            }
            let touched: Vec<String> = item
                .parsed_patch
                .touched_fields()
                .into_iter()
                .map(str::to_string)
                .collect();
            let requester = requester_from_auth(auth);
            let restricted = restricted_fields_for(conn, &touched, requester.kind.as_str())?;
            if restricted.is_empty() {
                return Err(invalid(
                    "request does not touch a field restricted for this requester",
                    "items",
                    "approval_not_required",
                ));
            }
            let preview = metadata_preview_snapshot(conn, &asset, &touched)?;
            Ok(ValidatedAction {
                normalized_params: json!({ "items": [item.normalized] }),
                preview_snapshot: preview,
                target_session_id: None,
            })
        }
        ACTION_REVERT_METADATA => {
            params::check_known_keys(
                action_params,
                &["items"],
                "assets.revert_metadata action params",
            )?;
            let raw_items =
                parse_batch_items_values(object, "assets.revert_metadata action params")?;
            if raw_items.len() != 1 {
                return Err(invalid(
                    "approval action requires exactly one metadata item",
                    "items",
                    "single_item_required",
                ));
            }
            let item = normalize_revert_item_strict(&raw_items[0])?;
            let Some(asset) = assets::load_asset(conn, &item.asset_id)? else {
                return Err(not_found());
            };
            if asset.lifecycle == LifecycleState::Purged {
                return Err(not_found());
            }
            if asset.lifecycle == LifecycleState::Trashed {
                return Err(assets::asset_not_active_error());
            }
            if asset.metadata_revision != item.expected_revision {
                return Err(assets::stale_revision_error(conn, &asset)?);
            }
            if item.to_revision < 1 || item.to_revision >= asset.metadata_revision {
                return Err(invalid(
                    "to_revision must be between 1 and the current revision minus one",
                    "to_revision",
                    "invalid_to_revision",
                ));
            }
            let fields: Vec<String> = match &item.fields {
                Some(fields) => fields.clone(),
                None => metadata::METADATA_FIELD_ORDER
                    .iter()
                    .map(|field| (*field).to_string())
                    .collect(),
            };
            let requester = requester_from_auth(auth);
            let restricted = restricted_fields_for(conn, &fields, requester.kind.as_str())?;
            if restricted.is_empty() {
                return Err(invalid(
                    "request does not touch a field restricted for this requester",
                    "items",
                    "approval_not_required",
                ));
            }
            let preview = metadata_preview_snapshot(conn, &asset, &fields)?;
            Ok(ValidatedAction {
                normalized_params: json!({ "items": [item.normalized] }),
                preview_snapshot: preview,
                target_session_id: None,
            })
        }
        _ => Err(invalid(
            "unsupported approval action",
            "action",
            "invalid_value",
        )),
    }
}

pub(crate) fn output_root_add_params(values: &Value) -> Result<(String, Option<String>), ApiError> {
    params::check_known_keys(values, &["path", "label"], "output root add params")?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let raw_path = parse_field_string_allow_empty(object, "path")?;
    let label = match object.get("label") {
        None => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 128 {
                return Err(invalid(
                    "label must be 1 to 128 characters after trimming",
                    "label",
                    "invalid_value",
                ));
            }
            Some(trimmed.to_string())
        }
        Some(_) => {
            return Err(invalid("label must be a string", "label", "invalid_type"));
        }
    };
    Ok((raw_path.to_string(), label))
}

fn parse_field_string_allow_empty<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, ApiError> {
    let Some(value) = object.get(field) else {
        return Err(invalid(
            format!("missing field `{field}`"),
            field,
            "missing_field",
        ));
    };
    let Some(text) = value.as_str() else {
        return Err(invalid(
            format!("{field} must be a string"),
            field,
            "invalid_type",
        ));
    };
    Ok(text)
}

fn check_action_identity(
    auth: &AuthContext,
    action: &str,
    target_session_id: Option<&str>,
    session_action_id: Option<&str>,
) -> Result<(), ApiError> {
    if is_admin_only_action(action) && !auth.is_admin() {
        return Err(ApiError::new(
            ErrorCode::CapabilityRequired,
            "action requires the admin channel",
        )
        .with_detail("required_channel", "admin")
        .with_detail("action", action)
        .with_detail("method", "approval.request"));
    }
    if let Some(target) = target_session_id {
        if is_session_action(action) {
            match session_action_id {
                Some(session_id) if target == session_id => {}
                _ => {
                    return Err(invalid(
                        "target_session_id must equal params.session_id for session actions",
                        "target_session_id",
                        "invalid_value",
                    ));
                }
            }
        } else {
            return Err(invalid(
                "target_session_id is only allowed for session actions",
                "target_session_id",
                "field_not_allowed",
            ));
        }
    }
    if is_admin_only_action(action) {
        return Ok(());
    }
    if auth.is_admin()
        && matches!(
            action,
            ACTION_ASSETS_TRASH | ACTION_UPDATE_METADATA | ACTION_REVERT_METADATA
        )
    {
        return Err(invalid(
            "administrators can execute this action directly without approval",
            "action",
            "approval_not_required",
        ));
    }
    if let AuthContext::Session(session) = auth {
        let required = match action {
            ACTION_SESSION_GRANT_OUTPUT_ROOT | ACTION_ASSETS_TRASH => {
                Some(CapabilityTier::FullContentWrite)
            }
            ACTION_UPDATE_METADATA | ACTION_REVERT_METADATA => Some(CapabilityTier::MetadataWrite),
            _ => None,
        };
        if let Some(required) = required
            && !auth_mod::tier_allows(session.tier, required)
        {
            let mut error = capability_error(required, session.tier, "approval.request");
            error
                .details
                .insert("action".to_string(), Value::String(action.to_string()));
            return Err(error);
        }
    }
    Ok(())
}

fn session_action_id(action_params: &Value) -> Option<&str> {
    action_params
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

pub(crate) fn request(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match request_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn request_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "approval.request";
    params::check_known_keys(
        values,
        &["action", "params", "target_session_id"],
        "approval request params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let action = parse_field_string(object, "action")?.to_string();
    if !ALL_ACTIONS.contains(&action.as_str()) {
        return Err(invalid(
            format!("unsupported approval action `{action}`"),
            "action",
            "invalid_value",
        ));
    }
    let action_params = object
        .get("params")
        .cloned()
        .ok_or_else(|| invalid("missing field `params`", "params", "missing_field"))?;
    if !action_params.is_object() {
        return Err(invalid(
            "params must be an object",
            "params",
            "invalid_type",
        ));
    }
    let target_session_id = match object.get("target_session_id") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    invalid(
                        "target_session_id must be a string",
                        "target_session_id",
                        "invalid_type",
                    )
                })?
                .to_string(),
        ),
    };
    let target_ref = target_session_id.as_deref();
    check_action_identity(auth, &action, target_ref, session_action_id(&action_params))?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    // Same-key replay must precede filesystem validation (contract §6.1).
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        db::map_db("transaction commit", tx.commit())?;
    }

    let _ = expire_due(state)?;

    let prevalidated_output_root = if action == ACTION_OUTPUT_ROOT_ADD {
        let (raw_path, label) = output_root_add_params(&action_params)?;
        let canonical = output_roots::validate_output_root(
            std::path::Path::new(&raw_path),
            state.library.root(),
            &state.runtime_dir,
        )?;
        Some((canonical.to_string_lossy().into_owned(), label))
    } else {
        None
    };

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let validated = validate_action_params(
        state,
        &tx,
        auth,
        &action,
        &action_params,
        now,
        prevalidated_output_root,
    )?;
    let outcome = create_or_reuse_tx(
        &tx,
        auth,
        &action,
        validated.target_session_id.as_deref(),
        &validated.normalized_params,
        &validated.preview_snapshot,
        request_id,
        now,
        &now_text,
    )?;
    let row = match outcome {
        CreateOutcome::Created(row) | CreateOutcome::Reused(row) => row,
        CreateOutcome::PendingLimit => {
            let policy = load_policy(&tx)?;
            return Err(
                ApiError::new(ErrorCode::Conflict, "too many pending approvals")
                    .with_detail("reason", "approval_pending_limit")
                    .with_detail("max_pending", policy.max_pending_per_session),
            );
        }
    };
    let value = serde_json::to_value(row.view()?)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
    crate::fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

// ---------------------------------------------------------------------------
// Admin list / get
// ---------------------------------------------------------------------------

fn encode_approval_cursor(library_id: &str, payload: &Value) -> String {
    let envelope = json!({
        "d": payload,
        "c": auth_mod::sha256_hex(format!(
            "shiori-approvals-cursor-v1\n{library_id}\n{}",
            store::canonical_json(payload)
        )),
    });
    let bytes = serde_json::to_vec(&envelope).unwrap_or_default();
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes)
}

fn decode_approval_cursor(
    library_id: &str,
    cursor: &str,
    status: Option<ApprovalStatus>,
    action: Option<&str>,
    session_id: Option<&str>,
    limit: u32,
) -> Result<u64, ApiError> {
    let invalid_cursor = || invalid("invalid cursor", "cursor", "invalid_cursor");
    let bytes = base64::Engine::decode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        cursor.as_bytes(),
    )
    .map_err(|_| invalid_cursor())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
    let payload = value.get("d").ok_or_else(invalid_cursor)?;
    let expected = auth_mod::sha256_hex(format!(
        "shiori-approvals-cursor-v1\n{library_id}\n{}",
        store::canonical_json(payload)
    ));
    if value.get("c").and_then(Value::as_str) != Some(expected.as_str()) {
        return Err(invalid_cursor());
    }
    if payload.get("v").and_then(Value::as_u64) != Some(1) {
        return Err(invalid_cursor());
    }
    if payload.get("l").and_then(Value::as_u64) != Some(limit as u64) {
        return Err(invalid_cursor());
    }
    if payload.get("s").and_then(Value::as_str) != status.map(ApprovalStatus::as_str) {
        return Err(invalid_cursor());
    }
    if payload.get("a").and_then(Value::as_str) != action {
        return Err(invalid_cursor());
    }
    if payload.get("u").and_then(Value::as_str) != session_id {
        return Err(invalid_cursor());
    }
    payload
        .get("o")
        .and_then(Value::as_u64)
        .ok_or_else(invalid_cursor)
}

pub(crate) fn admin_list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(
            values,
            &["status", "action", "session_id", "limit", "cursor"],
            "approval list params",
        )?;
        let object = values
            .as_object()
            .ok_or_else(|| params::invalid_params("params must be an object"))?;
        if let Some(value) = object.get("status")
            && value.as_str().and_then(parse_approval_status).is_none()
            && value.is_string()
        {
            return Err(invalid(
                "unsupported approval status",
                "status",
                "invalid_value",
            ));
        }
        if let Some(value) = object.get("status")
            && !value.is_string()
        {
            return Err(invalid("status must be a string", "status", "invalid_type"));
        }
        for field in ["action", "session_id"] {
            if let Some(value) = object.get(field) {
                if !value.is_string() {
                    return Err(invalid(
                        format!("{field} must be a string"),
                        field,
                        "invalid_type",
                    ));
                }
                if value.as_str().is_some_and(str::is_empty) {
                    return Err(invalid(
                        format!("{field} must not be empty"),
                        field,
                        "invalid_value",
                    ));
                }
            }
        }
        if let Some(value) = object.get("cursor")
            && !value.is_string()
        {
            return Err(invalid("cursor must be a string", "cursor", "invalid_type"));
        }
        let parsed: ApprovalListParams = params::deserialize(values)?;
        let limit = match parsed.limit {
            None => 50,
            Some(raw) if !(1..=200).contains(&raw) => {
                return Err(invalid(
                    "limit must be between 1 and 200",
                    "limit",
                    "out_of_range",
                ));
            }
            Some(raw) => raw,
        };
        let offset = match parsed.cursor.as_deref() {
            Some(cursor) => decode_approval_cursor(
                state.library_id(),
                cursor,
                parsed.status,
                parsed.action.as_deref(),
                parsed.session_id.as_deref(),
                limit,
            )?,
            None => 0,
        };
        let _ = expire_due(state)?;
        let rows = {
            let conn = state.db.lock();
            let mut sql = format!("SELECT {APPROVAL_COLUMNS} FROM approvals WHERE 1 = 1");
            let mut binds: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(status) = parsed.status {
                sql.push_str(" AND status = ?");
                binds.push(rusqlite::types::Value::Text(status.as_str().to_string()));
            }
            if let Some(action) = &parsed.action {
                sql.push_str(" AND action = ?");
                binds.push(rusqlite::types::Value::Text(action.clone()));
            }
            if let Some(session_id) = &parsed.session_id {
                sql.push_str(" AND (requester_session_id = ? OR target_session_id = ?)");
                binds.push(rusqlite::types::Value::Text(session_id.clone()));
                binds.push(rusqlite::types::Value::Text(session_id.clone()));
            }
            sql.push_str(" ORDER BY created_at DESC, approval_id ASC LIMIT ? OFFSET ?");
            binds.push(rusqlite::types::Value::Integer(limit as i64 + 1));
            binds.push(rusqlite::types::Value::Integer(offset as i64));
            let mut statement = db::map_db("approval list prepare", conn.prepare(&sql))?;
            let mapped = statement
                .query_map(rusqlite::params_from_iter(binds), row_from_row)
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
            db::map_db("approval list query", mapped)?
        };
        let has_more = rows.len() > limit as usize;
        let approvals = rows
            .iter()
            .take(limit as usize)
            .map(ApprovalRow::summary)
            .collect::<Result<Vec<_>, ApiError>>()?;
        let next_cursor = if has_more {
            Some(encode_approval_cursor(
                state.library_id(),
                &json!({
                    "v": 1,
                    "o": offset + approvals.len() as u64,
                    "s": parsed.status.map(ApprovalStatus::as_str),
                    "a": parsed.action,
                    "u": parsed.session_id,
                    "l": limit,
                }),
            ))
        } else {
            None
        };
        let result = ApprovalListResult {
            approvals,
            next_cursor,
            has_more,
        };
        serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn admin_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(values, &["approval_id"], "approval get params")?;
        let object = values
            .as_object()
            .ok_or_else(|| params::invalid_params("params must be an object"))?;
        let approval_id = parse_field_string(object, "approval_id")?.to_string();
        let _ = expire_due(state)?;
        let conn = state.db.lock();
        let row = require_approval(&conn, &approval_id)?;
        serde_json::to_value(row.view()?)
            .map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

// ---------------------------------------------------------------------------
// Decide / revoke
// ---------------------------------------------------------------------------

fn parse_reason(object: &Map<String, Value>) -> Result<Option<String>, ApiError> {
    match object.get("reason") {
        None => Ok(None),
        Some(Value::String(text)) => {
            if text.chars().count() > MAX_REASON_CHARS {
                return Err(invalid(
                    "reason must be at most 512 characters",
                    "reason",
                    "too_long",
                ));
            }
            Ok(Some(text.clone()))
        }
        Some(_) => Err(invalid("reason must be a string", "reason", "invalid_type")),
    }
}

fn admin_actor_json() -> Value {
    json!({
        "kind": "human",
        "principal_id": sessions::ADMIN_PRINCIPAL_ID,
    })
}

pub(crate) fn decide(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match decide_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn decide_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.approval.decide";
    params::check_known_keys(
        values,
        &["approval_id", "decision", "reason"],
        "approval decide params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let approval_id = parse_field_string(object, "approval_id")?.to_string();
    let decision_text = parse_field_string(object, "decision")?;
    let decision = match decision_text {
        "approve" => ApprovalDecision::Approve,
        "deny" => ApprovalDecision::Deny,
        _ => {
            return Err(invalid(
                "decision must be approve or deny",
                "decision",
                "invalid_value",
            ));
        }
    };
    let reason = parse_reason(object)?;
    let _ = expire_due(state)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let mut tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let row = require_approval(&tx, &approval_id)?;
    if matches!(
        row.status,
        ApprovalStatus::Pending | ApprovalStatus::Approved
    ) && row.expires_epoch <= now
    {
        let _ = expire_due_tx(&tx, now, &now_text)?;
        let row = require_approval(&tx, &approval_id)?;
        if row.status == ApprovalStatus::Expired {
            db::map_db("transaction commit", tx.commit())?;
            return Err(ApiError::new(ErrorCode::Conflict, "approval has expired")
                .with_detail("reason", "approval_expired")
                .with_detail("status", "expired"));
        }
        return Err(ApiError::new(ErrorCode::Conflict, "approval has expired")
            .with_detail("reason", "approval_expired"));
    }
    match row.status {
        ApprovalStatus::Pending => {}
        ApprovalStatus::Approved | ApprovalStatus::Denied => {
            let same = (row.status == ApprovalStatus::Approved
                && decision == ApprovalDecision::Approve)
                || (row.status == ApprovalStatus::Denied && decision == ApprovalDecision::Deny);
            if same {
                let value = serde_json::to_value(row.view()?)
                    .map_err(|error| db::internal_error("result encode", error))?;
                if let Some(key) = idempotency_key {
                    store::record_idempotency(
                        &tx,
                        &principal,
                        METHOD,
                        key,
                        &hash,
                        &value,
                        &now_text,
                        now + IDEMPOTENCY_RETENTION_SECONDS as i64,
                    )?;
                    db::map_db("transaction commit", tx.commit())?;
                }
                return Ok(value);
            }
            return Err(
                ApiError::new(ErrorCode::Conflict, "approval was already decided")
                    .with_detail("reason", "approval_already_decided")
                    .with_detail("status", row.status.as_str()),
            );
        }
        ApprovalStatus::Expired => {
            return Err(ApiError::new(ErrorCode::Conflict, "approval has expired")
                .with_detail("reason", "approval_expired")
                .with_detail("status", "expired"));
        }
        ApprovalStatus::Revoked | ApprovalStatus::Consumed => {
            return Err(
                ApiError::new(ErrorCode::Conflict, "approval is not approved")
                    .with_detail("reason", "approval_not_approved")
                    .with_detail("status", row.status.as_str()),
            );
        }
    }
    let next_status = match decision {
        ApprovalDecision::Approve => ApprovalStatus::Approved,
        ApprovalDecision::Deny => ApprovalStatus::Denied,
    };
    let decided_by_json = serde_json::to_string(&admin_actor_json())
        .map_err(|error| db::internal_error("actor encode", error))?;
    db::map_db(
        "approval decide update",
        tx.execute(
            "UPDATE approvals
             SET status = ?1, decided_at = ?2, decided_by_json = ?3, decision_reason = ?4
             WHERE approval_id = ?5 AND status = 'pending'",
            params![
                next_status.as_str(),
                now_text,
                decided_by_json,
                reason,
                approval_id,
            ],
        ),
    )?;
    let resource = format!("approval:{approval_id}");
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "decision": decision.as_str(),
                "status": next_status.as_str(),
                "reason": reason,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_event(
        &tx,
        "approval.decided",
        &now_text,
        &json!({
            "approval_id": approval_id,
            "action": row.action,
            "decision": decision.as_str(),
            "status": next_status.as_str(),
            "decided_at": now_text,
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    let updated = require_approval(&tx, &approval_id)?;
    let value = serde_json::to_value(updated.view()?)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
    crate::fault::trigger("tx.after_authority_writes_before_commit");
    let _ = &mut tx;
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

pub(crate) fn revoke(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match revoke_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn revoke_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.approval.revoke";
    params::check_known_keys(values, &["approval_id", "reason"], "approval revoke params")?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let approval_id = parse_field_string(object, "approval_id")?.to_string();
    let reason = parse_reason(object)?;
    let _ = expire_due(state)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let row = require_approval(&tx, &approval_id)?;
    match row.status {
        ApprovalStatus::Pending | ApprovalStatus::Approved => {
            if row.expires_epoch <= now {
                let _ = expire_due_tx(&tx, now, &now_text)?;
                db::map_db("transaction commit", tx.commit())?;
                return Err(ApiError::new(ErrorCode::Conflict, "approval has expired")
                    .with_detail("reason", "approval_expired")
                    .with_detail("status", "expired"));
            }
            db::map_db(
                "approval revoke update",
                tx.execute(
                    "UPDATE approvals
                     SET status = 'revoked', revoked_at = ?1, revoked_reason = ?2
                     WHERE approval_id = ?3 AND status = ?4",
                    params![now_text, reason, approval_id, row.status.as_str()],
                ),
            )?;
            let resource = format!("approval:{approval_id}");
            store::insert_audit(
                &tx,
                &auth.audit_record(
                    &now_text,
                    request_id,
                    METHOD,
                    Some(&resource),
                    "ok",
                    None,
                    json!({ "reason": reason }),
                ),
            )
            .map_err(|error| db::internal_error("audit insert", error))?;
            store::insert_event(
                &tx,
                "approval.revoked",
                &now_text,
                &json!({
                    "approval_id": approval_id,
                    "action": row.action,
                    "revoked_at": now_text,
                }),
            )
            .map_err(|error| db::internal_error("event insert", error))?;
            let updated = require_approval(&tx, &approval_id)?;
            let value = serde_json::to_value(updated.view()?)
                .map_err(|error| db::internal_error("result encode", error))?;
            if let Some(key) = idempotency_key {
                store::record_idempotency(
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
            crate::fault::trigger("tx.after_authority_writes_before_commit");
            db::map_db("transaction commit", tx.commit())?;
            drop(conn);
            crate::fault::trigger("response.after_commit_before_send");
            Ok(value)
        }
        ApprovalStatus::Revoked => {
            let value = serde_json::to_value(row.view()?)
                .map_err(|error| db::internal_error("result encode", error))?;
            if let Some(key) = idempotency_key {
                store::record_idempotency(
                    &tx,
                    &principal,
                    METHOD,
                    key,
                    &hash,
                    &value,
                    &now_text,
                    now + IDEMPOTENCY_RETENTION_SECONDS as i64,
                )?;
                db::map_db("transaction commit", tx.commit())?;
            }
            Ok(value)
        }
        ApprovalStatus::Expired => Err(ApiError::new(ErrorCode::Conflict, "approval has expired")
            .with_detail("reason", "approval_expired")
            .with_detail("status", "expired")),
        ApprovalStatus::Denied | ApprovalStatus::Consumed => Err(ApiError::new(
            ErrorCode::Conflict,
            "approval is not approved",
        )
        .with_detail("reason", "approval_not_approved")
        .with_detail("status", row.status.as_str())),
    }
}

/// After an atomic metadata batch aborts, creates the restricted-field
/// approvals that were deferred inside the rolled-back transaction and
/// attaches their fields to the failure entries.
pub(crate) fn patch_atomic_restricted_failures(
    state: &CoreState,
    auth: &AuthContext,
    action: &str,
    normalized_items: &[Value],
    request_id: &str,
    error: &mut ApiError,
) -> Result<(), ApiError> {
    if error.details.get("reason").and_then(Value::as_str) != Some("atomic_batch_aborted") {
        return Ok(());
    }
    let Some(failures) = error
        .details
        .get("failures")
        .and_then(Value::as_array)
        .cloned()
    else {
        return Ok(());
    };
    if auth.session().is_none() {
        return Ok(());
    }
    let policy = {
        let conn = state.db.lock();
        load_policy(&conn)?
    };
    if !policy.restricted_field_approval {
        return Ok(());
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut patched_failures = Vec::with_capacity(failures.len());
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    for failure in failures {
        let mut failure = failure;
        let needs_approval = failure
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            == Some("out_of_scope")
            && failure
                .get("error")
                .and_then(|error| error.get("details"))
                .and_then(|details| details.get("reason"))
                .and_then(Value::as_str)
                == Some("field_restricted")
            && failure
                .get("error")
                .and_then(|error| error.get("details"))
                .and_then(|details| details.get("approval_required"))
                .is_none();
        if needs_approval
            && let Some(index) = failure
                .get("item_index")
                .and_then(Value::as_u64)
                .map(|index| index as usize)
            && let Some(normalized_item) = normalized_items.get(index)
        {
            let normalized_params = json!({ "items": [normalized_item.clone()] });
            let preview = recompute_preview_snapshot(&tx, action, &normalized_params, now)?;
            let attachment = match preview {
                Some(preview) => try_create_or_reuse_tx(
                    &tx,
                    auth,
                    action,
                    None,
                    &normalized_params,
                    &preview,
                    request_id,
                    now,
                    &now_text,
                ),
                None => ApprovalAttachment::unavailable(action),
            };
            if let Some(object) = failure.as_object_mut()
                && let Some(error_value) = object.get_mut("error")
                && let Ok(mut item_error) = serde_json::from_value::<ApiError>(error_value.clone())
            {
                attachment.augment_error(&mut item_error);
                if let Ok(updated) = serde_json::to_value(&item_error) {
                    *error_value = updated;
                }
            }
        }
        patched_failures.push(failure);
    }
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    error
        .details
        .insert("failures".to_string(), Value::Array(patched_failures));
    Ok(())
}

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
            let Some(row) = sessions::find_session_by_id(conn, session_id)? else {
                return Ok(None);
            };
            Ok(Some(json!({
                "session_id": session_id,
                "status": session_status_text(&row, now),
                "current_tier": tier_as_str(row.tier),
                "requested_tier": requested_tier,
            })))
        }
        ACTION_SESSION_GRANT_OUTPUT_ROOT | ACTION_SESSION_REVOKE_OUTPUT_ROOT => {
            let Some(session_id) = normalized_params.get("session_id").and_then(Value::as_str)
            else {
                return Ok(None);
            };
            let Some(root_id) = normalized_params.get("root_id").and_then(Value::as_str) else {
                return Ok(None);
            };
            let Some(row) = sessions::find_session_by_id(conn, session_id)? else {
                return Ok(None);
            };
            let Some(root) = output_roots::find_root(conn, root_id)? else {
                return Ok(None);
            };
            let granted = output_roots::is_granted(conn, session_id, root_id)?;
            Ok(Some(json!({
                "session_id": session_id,
                "session_status": session_status_text(&row, now),
                "root_id": root_id,
                "root_path": root.path,
                "granted": granted,
            })))
        }
        ACTION_OUTPUT_ROOT_REMOVE => {
            let Some(root_id) = normalized_params.get("root_id").and_then(Value::as_str) else {
                return Ok(None);
            };
            let Some(root) = output_roots::find_root(conn, root_id)? else {
                return Ok(None);
            };
            Ok(Some(json!({
                "root_id": root_id,
                "path": root.path,
                "exists": true,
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
        ACTION_UPDATE_METADATA | ACTION_REVERT_METADATA => {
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
        .map_err(|error| db::internal_error("approval error encode", error))?;
    db::map_db(
        "approval execution error update",
        conn.execute(
            "UPDATE approvals SET execution_error_json = ?1
             WHERE approval_id = ?2 AND status = 'approved'",
            params![error_json, approval_id],
        ),
    )?;
    Ok(())
}

type OutputRootAddValidation = Result<(String, Option<String>), ApiError>;

fn precheck_output_root_add(
    state: &CoreState,
    approval_id: &str,
) -> Result<Option<OutputRootAddValidation>, ApiError> {
    let row = {
        let conn = state.db.lock();
        load_approval(&conn, approval_id)?
    };
    let Some(row) = row else {
        return Ok(None);
    };
    if row.action != ACTION_OUTPUT_ROOT_ADD
        || row.status != ApprovalStatus::Approved
        || row.expires_epoch <= now_epoch()
    {
        return Ok(None);
    }
    let params = row.params_value()?;
    let Some(path) = params.get("path").and_then(Value::as_str) else {
        return Ok(Some(Err(invalid(
            "approval params are missing path",
            "path",
            "invalid_value",
        ))));
    };
    let label = params
        .get("label")
        .and_then(Value::as_str)
        .map(str::to_string);
    let validated = output_roots::validate_output_root(
        std::path::Path::new(path),
        state.library.root(),
        &state.runtime_dir,
    )
    .map(|canonical| (canonical.to_string_lossy().into_owned(), label));
    Ok(Some(validated))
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
            let Some(row) = sessions::find_session_by_id(conn, session_id)? else {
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
        ACTION_SESSION_GRANT_OUTPUT_ROOT | ACTION_SESSION_REVOKE_OUTPUT_ROOT => {
            let Some(session_id) = params.get("session_id").and_then(Value::as_str) else {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "approval params are invalid",
                ));
            };
            let Some(root_id) = params.get("root_id").and_then(Value::as_str) else {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "approval params are invalid",
                ));
            };
            let Some(row) = sessions::find_session_by_id(conn, session_id)? else {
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
            if output_roots::find_root(conn, root_id)?.is_none() {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "output root no longer exists",
                ));
            }
            let granted = output_roots::is_granted(conn, session_id, root_id)?;
            let expected = action == ACTION_SESSION_REVOKE_OUTPUT_ROOT;
            if granted != expected {
                return Err(conflict(
                    "approval_preview_mismatch",
                    "output root grant state changed",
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
    output_root_add: Option<&(String, Option<String>)>,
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
            let result = sessions::set_tier_in_tx(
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
        ACTION_SESSION_GRANT_OUTPUT_ROOT | ACTION_SESSION_REVOKE_OUTPUT_ROOT => {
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
            let root_id = params
                .get("root_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    invalid(
                        "approval params are missing root_id",
                        "root_id",
                        "invalid_value",
                    )
                })?;
            let grant = row.action == ACTION_SESSION_GRANT_OUTPUT_ROOT;
            let result = output_roots::grant_or_revoke_in_tx(
                conn,
                auth,
                session_id,
                root_id,
                grant,
                request_id,
                now_text,
                Some(&row.approval_id),
            )?;
            Ok(ActionExecution {
                result,
                retention_changed: false,
            })
        }
        ACTION_OUTPUT_ROOT_ADD => {
            let (canonical, label) = output_root_add.ok_or_else(|| {
                ApiError::new(ErrorCode::Internal, "output root validation unavailable")
            })?;
            let result = output_roots::add_in_tx(
                conn,
                auth,
                canonical,
                label.as_deref(),
                request_id,
                now_text,
                Some(&row.approval_id),
            )?;
            Ok(ActionExecution {
                result,
                retention_changed: false,
            })
        }
        ACTION_OUTPUT_ROOT_REMOVE => {
            let root_id = params
                .get("root_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    invalid(
                        "approval params are missing root_id",
                        "root_id",
                        "invalid_value",
                    )
                })?;
            let result = output_roots::remove_in_tx(
                conn,
                auth,
                root_id,
                request_id,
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
            let outcome = crate::retention::apply_purge_tx(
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
    params::check_known_keys(values, &["approval_id"], "approval execute params")?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let approval_id = parse_field_string(object, "approval_id")?.to_string();
    let _parsed: ApprovalExecuteParams = params::deserialize(values)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    // Same-key replay precedes filesystem validation (contract §6.1).
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        db::map_db("transaction commit", tx.commit())?;
    }
    let _ = expire_due(state)?;
    let output_root_add_precheck = precheck_output_root_add(state, &approval_id)?;
    let output_root_add_result = output_root_add_precheck
        .as_ref()
        .map(|result| match result {
            Ok(value) => Ok(value.clone()),
            Err(error) => Err(error.clone()),
        });

    let mut conn = state.db.lock();
    let mut tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let row = require_approval(&tx, &approval_id)?;
    if matches!(
        row.status,
        ApprovalStatus::Pending | ApprovalStatus::Approved
    ) && row.expires_epoch <= now
    {
        let _ = expire_due_tx(&tx, now, &now_text)?;
        db::map_db("transaction commit", tx.commit())?;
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
    let mut validated_output_root: Option<(String, Option<String>)> = None;
    if row.action == ACTION_OUTPUT_ROOT_ADD {
        match &output_root_add_result {
            Some(Ok(value)) => validated_output_root = Some(value.clone()),
            Some(Err(error)) => {
                record_execution_error_tx(&tx, &approval_id, error)?;
                db::map_db("transaction commit", tx.commit())?;
                return Err(error.clone());
            }
            None => {
                let error = ApiError::new(
                    ErrorCode::Internal,
                    "output root validation was not performed",
                );
                record_execution_error_tx(&tx, &approval_id, &error)?;
                db::map_db("transaction commit", tx.commit())?;
                return Err(error);
            }
        }
        let (canonical, _) = validated_output_root.as_ref().expect("validated");
        let snapshot = {
            let mut object = Map::new();
            object.insert(
                "canonical_path".to_string(),
                Value::String(canonical.clone()),
            );
            if let Some(label) = params.get("label").and_then(Value::as_str) {
                object.insert("label".to_string(), Value::String(label.to_string()));
            }
            object.insert("exists".to_string(), Value::Bool(true));
            object.insert("writable".to_string(), Value::Bool(true));
            object.insert("overlaps_library".to_string(), Value::Bool(false));
            Value::Object(object)
        };
        let digest = preview_digest(&row.action, &snapshot)?;
        if digest != row.preview_digest {
            let error = conflict(
                "approval_preview_mismatch",
                "approval preview digest does not match current state",
            );
            record_execution_error_tx(&tx, &approval_id, &error)?;
            db::map_db("transaction commit", tx.commit())?;
            return Err(error);
        }
    } else {
        let current_snapshot = recompute_preview_snapshot(&tx, &row.action, &params, now)?;
        let Some(current_snapshot) = current_snapshot else {
            let error = conflict(
                "approval_preview_mismatch",
                "approval preview digest does not match current state",
            );
            record_execution_error_tx(&tx, &approval_id, &error)?;
            db::map_db("transaction commit", tx.commit())?;
            return Err(error);
        };
        let digest = preview_digest(&row.action, &current_snapshot)?;
        if digest != row.preview_digest {
            let error = conflict(
                "approval_preview_mismatch",
                "approval preview digest does not match current state",
            );
            record_execution_error_tx(&tx, &approval_id, &error)?;
            db::map_db("transaction commit", tx.commit())?;
            return Err(error);
        }
    }
    if let Err(error) = recheck_session_execution(&tx, &row.action, &params, now) {
        let mismatch = matches!(
            error.details.get("reason").and_then(Value::as_str),
            Some("approval_preview_mismatch")
        );
        if mismatch {
            record_execution_error_tx(&tx, &approval_id, &error)?;
            db::map_db("transaction commit", tx.commit())?;
        }
        return Err(error);
    }
    let action_result = {
        let mut savepoint = db::map_db("savepoint begin", tx.savepoint())?;
        match run_action_tx(
            &savepoint,
            auth,
            &row,
            &params,
            validated_output_root.as_ref(),
            request_id,
            now,
            &now_text,
        ) {
            Ok(execution) => {
                db::map_db("savepoint commit", savepoint.commit())?;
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
            db::map_db("transaction commit", tx.commit())?;
            return Err(error);
        }
    };
    consume_approval_tx(&tx, &row, &now_text, &execution.result)?;
    let result = ApprovalExecuteResult {
        approval_id: approval_id.clone(),
        action: row.action.clone(),
        status: ApprovalStatus::Consumed,
        executed_at: now_text.clone(),
        result: execution.result,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
        store::bump_index_generation(&tx)?;
    }
    crate::fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if execution.retention_changed
        && let Err(error) = crate::maintenance::automatic_gc(state, 0)
    {
        crate::log::error(
            "retention_purge_gc_failed",
            &[("detail", Value::String(error.to_string()))],
        );
    }
    crate::fault::trigger("response.after_commit_before_send");
    Ok(value)
}
