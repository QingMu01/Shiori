//! `admin.approval.list` / `admin.approval.get`.

use serde_json::{Value, json};
use shiori_api::{ApiError, ApprovalListParams, ApprovalListResult, ApprovalStatus};

use super::invalid;
use super::normalize::parse_field_string;
use super::rows::{
    APPROVAL_COLUMNS, ApprovalRow, expire_due, parse_approval_status, require_approval,
    row_from_row,
};
use crate::process::auth::{self as auth_mod};
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// Admin list / get
// ---------------------------------------------------------------------------
fn encode_approval_cursor(library_id: &str, payload: &Value) -> String {
    let envelope = json!({
        "d": payload,
        "c": auth_mod::sha256_hex(format!(
            "shiori-approvals-cursor-v1\n{library_id}\n{}",
            crate::storage::store::canonical_json(payload)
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
        crate::storage::store::canonical_json(payload)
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
        crate::process::params::check_known_keys(
            values,
            &["status", "action", "session_id", "limit", "cursor"],
            "approval list params",
        )?;
        let object = values
            .as_object()
            .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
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
        let parsed: ApprovalListParams = crate::process::params::deserialize(values)?;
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
            let mut statement =
                crate::storage::db::map_db("approval list prepare", conn.prepare(&sql))?;
            let mapped = statement
                .query_map(rusqlite::params_from_iter(binds), row_from_row)
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
            crate::storage::db::map_db("approval list query", mapped)?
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
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn admin_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &["approval_id"], "approval get params")?;
        let object = values
            .as_object()
            .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
        let approval_id = parse_field_string(object, "approval_id")?.to_string();
        let _ = expire_due(state)?;
        let conn = state.db.lock();
        let row = require_approval(&conn, &approval_id)?;
        serde_json::to_value(row.view()?)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}
