//! `admin.approval.decide` / `admin.approval.revoke`.

use rusqlite::params;
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, ApprovalDecision, ApprovalStatus, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS,
};

use super::create::{ApprovalAttachment, try_create_or_reuse_tx};
use super::execute::recompute_preview_snapshot;
use super::normalize::parse_field_string;
use super::policy::load_policy;
use super::rows::{expire_due, expire_due_tx, require_approval};
use super::{MAX_REASON_CHARS, invalid};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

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
        "principal_id": crate::process::sessions::ADMIN_PRINCIPAL_ID,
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
    crate::process::params::check_known_keys(
        values,
        &["approval_id", "decision", "reason"],
        "approval decide params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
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
    let hash = crate::storage::store::params_hash(values);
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
        let row = require_approval(&tx, &approval_id)?;
        if row.status == ApprovalStatus::Expired {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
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
                    crate::storage::db::map_db("transaction commit", tx.commit())?;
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
        .map_err(|error| crate::storage::db::internal_error("actor encode", error))?;
    crate::storage::db::map_db(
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
                "decision": decision.as_str(),
                "status": next_status.as_str(),
                "reason": reason,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "approval.decided",
        &now_text,
        &json!({
            "approval_id": approval_id,
            "action": row.action,
            "decision": decision.as_str(),
            "status": next_status.as_str(),
            "decided_at": now_text,
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    let updated = require_approval(&tx, &approval_id)?;
    let value = serde_json::to_value(updated.view()?)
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
    let _ = &mut tx;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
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
    crate::process::params::check_known_keys(
        values,
        &["approval_id", "reason"],
        "approval revoke params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let approval_id = parse_field_string(object, "approval_id")?.to_string();
    let reason = parse_reason(object)?;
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
    let row = require_approval(&tx, &approval_id)?;
    match row.status {
        ApprovalStatus::Pending | ApprovalStatus::Approved => {
            if row.expires_epoch <= now {
                let _ = expire_due_tx(&tx, now, &now_text)?;
                crate::storage::db::map_db("transaction commit", tx.commit())?;
                return Err(ApiError::new(ErrorCode::Conflict, "approval has expired")
                    .with_detail("reason", "approval_expired")
                    .with_detail("status", "expired"));
            }
            crate::storage::db::map_db(
                "approval revoke update",
                tx.execute(
                    "UPDATE approvals
                     SET status = 'revoked', revoked_at = ?1, revoked_reason = ?2
                     WHERE approval_id = ?3 AND status = ?4",
                    params![now_text, reason, approval_id, row.status.as_str()],
                ),
            )?;
            let resource = format!("approval:{approval_id}");
            crate::storage::store::insert_audit(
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
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
            crate::storage::store::insert_event(
                &tx,
                "approval.revoked",
                &now_text,
                &json!({
                    "approval_id": approval_id,
                    "action": row.action,
                    "revoked_at": now_text,
                    "actor": auth.event_actor(),
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            let updated = require_approval(&tx, &approval_id)?;
            let value = serde_json::to_value(updated.view()?)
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
            crate::process::fault::trigger("response.after_commit_before_send");
            Ok(value)
        }
        ApprovalStatus::Revoked => {
            let value = serde_json::to_value(row.view()?)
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
                crate::storage::db::map_db("transaction commit", tx.commit())?;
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
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    error
        .details
        .insert("failures".to_string(), Value::Array(patched_failures));
    Ok(())
}
