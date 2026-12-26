//! Approval policy (`admin.approval_policy.get|set`).

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ApprovalPolicy, ApprovalPolicySetParams, IDEMPOTENCY_RETENTION_SECONDS,
};

use super::rows::expire_due;
use super::{
    DEFAULT_APPROVAL_TTL_SECONDS, DEFAULT_BULK_DELETE_THRESHOLD, DEFAULT_MAX_PENDING_PER_SESSION,
    DEFAULT_RESTRICTED_FIELD_APPROVAL, POLICY_SETTING, POLICY_UPDATED_SETTING, invalid,
};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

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
    if let Some(raw) = crate::storage::store::get_setting(conn, POLICY_SETTING)? {
        let value: Value = serde_json::from_str(&raw)
            .map_err(|error| crate::storage::db::internal_error("approval policy decode", error))?;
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
    policy.updated_at = crate::storage::store::get_setting(conn, POLICY_UPDATED_SETTING)?;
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
        .map_err(|error| crate::storage::db::internal_error("approval policy encode", error))?;
    crate::storage::store::set_setting(conn, POLICY_SETTING, &encoded)
}

fn policy_view(policy: &ApprovalPolicy) -> Result<Value, ApiError> {
    serde_json::to_value(policy)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub(crate) fn policy_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &[], "approval policy get params")?;
        let _: shiori_api::EmptyParams = crate::process::params::deserialize(values)?;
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
    crate::process::params::check_known_keys(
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
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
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
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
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
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        }
        return Ok(value);
    }
    let mut next = updated;
    next.updated_at = Some(now_text.clone());
    save_policy(&tx, &next)?;
    crate::storage::store::set_setting(&tx, POLICY_UPDATED_SETTING, &now_text)?;
    let previous_value = serde_json::to_value(&previous)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    let new_value = serde_json::to_value(&next)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    crate::storage::store::insert_audit(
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
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let value = policy_view(&next)?;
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
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}
