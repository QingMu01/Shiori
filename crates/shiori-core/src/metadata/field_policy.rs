//! Library-level field policies (`admin.field_policy.*`, contract §8.27) and
//! the data-channel check that keeps restricted fields out of reach of
//! `assets.update_metadata` / `assets.revert_metadata`.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, FieldPolicy, FieldPolicyListResult, FieldPolicyMode, FieldPolicySetParams,
    FieldSourceKind, GetFieldPolicyParams, IDEMPOTENCY_RETENTION_SECONDS,
};

use crate::metadata::METADATA_FIELD_ORDER;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

/// Fields carrying a policy, in the fixed order returned by `list`.
pub const FIELD_POLICY_FIELDS: &[&str] = METADATA_FIELD_ORDER;

const DEFAULT_POLICY_UPDATED_AT: &str = "2026-12-19T00:00:00Z";

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRow {
    pub mode: FieldPolicyMode,
    pub allowed_kinds: Vec<FieldSourceKind>,
    pub updated_at: String,
}

impl PolicyRow {
    fn open() -> Self {
        Self {
            mode: FieldPolicyMode::Open,
            allowed_kinds: Vec::new(),
            updated_at: DEFAULT_POLICY_UPDATED_AT.to_string(),
        }
    }
}

fn kind_as_str(kind: FieldSourceKind) -> &'static str {
    match kind {
        FieldSourceKind::Import => "import",
        FieldSourceKind::Ai => "ai",
        FieldSourceKind::Human => "human",
        FieldSourceKind::Admin => "admin",
        FieldSourceKind::System => "system",
    }
}

fn decode_row(
    mode_text: String,
    kinds_json: String,
    updated_at: String,
) -> Result<PolicyRow, ApiError> {
    let mode = match mode_text.as_str() {
        "open" => FieldPolicyMode::Open,
        "restricted" => FieldPolicyMode::Restricted,
        _ => {
            return Err(crate::storage::db::internal_error(
                "field policy mode decode",
                &mode_text,
            ));
        }
    };
    let allowed_kinds: Vec<FieldSourceKind> = serde_json::from_str(&kinds_json)
        .map_err(|error| crate::storage::db::internal_error("field policy kinds decode", error))?;
    Ok(PolicyRow {
        mode,
        allowed_kinds,
        updated_at,
    })
}

pub fn load_policy(conn: &Connection, field: &str) -> Result<PolicyRow, ApiError> {
    let row: Option<(String, String, String)> = crate::storage::db::map_db(
        "field policy lookup",
        conn.query_row(
            "SELECT mode, allowed_kinds_json, updated_at FROM field_policies WHERE field = ?1",
            params![field],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional(),
    )?;
    match row {
        Some((mode_text, kinds_json, updated_at)) => decode_row(mode_text, kinds_json, updated_at),
        None => Ok(PolicyRow::open()),
    }
}

fn validate_field_name(field: &str) -> Result<(), ApiError> {
    if FIELD_POLICY_FIELDS.contains(&field) {
        Ok(())
    } else {
        Err(invalid(
            format!("unknown field policy `{field}`"),
            "field",
            "unknown_field",
        ))
    }
}

fn parse_set(values: &Value) -> Result<FieldPolicySetParams, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &["field", "mode", "allowed_kinds"],
        "field policy set params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let field_value = object
        .get("field")
        .ok_or_else(|| invalid("missing field `field`", "field", "missing_field"))?;
    let field = crate::process::params::require_string(field_value, "field", false)?.to_string();
    validate_field_name(&field)?;
    let mode_value = object
        .get("mode")
        .ok_or_else(|| invalid("missing field `mode`", "mode", "missing_field"))?;
    let Some(mode_text) = mode_value.as_str() else {
        return Err(invalid("mode must be a string", "mode", "invalid_type"));
    };
    let mode = match mode_text {
        "open" => FieldPolicyMode::Open,
        "restricted" => FieldPolicyMode::Restricted,
        _ => {
            return Err(invalid(
                "mode must be open or restricted",
                "mode",
                "invalid_value",
            ));
        }
    };
    let mut normalized: Vec<FieldSourceKind> = Vec::new();
    match object.get("allowed_kinds") {
        None => {}
        Some(Value::Array(items)) => {
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(invalid(
                        "allowed_kinds must be an array of strings",
                        "allowed_kinds",
                        "invalid_type",
                    ));
                };
                let kind = match text {
                    "ai" => FieldSourceKind::Ai,
                    "human" => FieldSourceKind::Human,
                    other => {
                        return Err(invalid(
                            "allowed_kinds only accepts ai and human",
                            "allowed_kinds",
                            "invalid_value",
                        )
                        .with_detail("value", other.to_string()));
                    }
                };
                if !normalized.contains(&kind) {
                    normalized.push(kind);
                }
            }
        }
        Some(_) => {
            return Err(invalid(
                "allowed_kinds must be an array of strings",
                "allowed_kinds",
                "invalid_type",
            ));
        }
    }
    if mode == FieldPolicyMode::Open && !normalized.is_empty() {
        return Err(invalid(
            "allowed_kinds must be empty for open fields",
            "allowed_kinds",
            "not_allowed",
        ));
    }
    Ok(FieldPolicySetParams {
        field,
        mode,
        allowed_kinds: Some(normalized),
    })
}

fn view(field: &str, row: &PolicyRow) -> FieldPolicy {
    FieldPolicy {
        field: field.to_string(),
        mode: row.mode,
        allowed_kinds: row.allowed_kinds.clone(),
        updated_at: row.updated_at.clone(),
    }
}

pub(crate) fn list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &[], "field policy list params")?;
        let _: shiori_api::EmptyParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let mut policies = Vec::with_capacity(FIELD_POLICY_FIELDS.len());
        for field in FIELD_POLICY_FIELDS {
            policies.push(view(field, &load_policy(&conn, field)?));
        }
        let result = FieldPolicyListResult { policies };
        serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &["field"], "field policy get params")?;
        let parsed: GetFieldPolicyParams = crate::process::params::deserialize(values)?;
        validate_field_name(&parsed.field)?;
        let conn = state.db.lock();
        let policy = view(&parsed.field, &load_policy(&conn, &parsed.field)?);
        serde_json::to_value(&policy)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn set(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match set_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.field_policy.set";
    let parsed = parse_set(values)?;
    let allowed_kinds = parsed.allowed_kinds.unwrap_or_default();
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
    let existing = load_policy(&tx, &parsed.field)?;
    let unchanged = existing.mode == parsed.mode && existing.allowed_kinds == allowed_kinds;
    let policy = if unchanged {
        view(&parsed.field, &existing)
    } else {
        let mode_text = match parsed.mode {
            FieldPolicyMode::Open => "open",
            FieldPolicyMode::Restricted => "restricted",
        };
        let kinds_json = serde_json::to_string(
            &allowed_kinds
                .iter()
                .map(|kind| kind_as_str(*kind))
                .collect::<Vec<&str>>(),
        )
        .map_err(|error| crate::storage::db::internal_error("field policy kinds encode", error))?;
        crate::storage::db::map_db(
            "field policy upsert",
            tx.execute(
                "INSERT INTO field_policies(field, mode, allowed_kinds_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(field) DO UPDATE SET
                    mode = excluded.mode,
                    allowed_kinds_json = excluded.allowed_kinds_json,
                    updated_at = excluded.updated_at",
                params![parsed.field, mode_text, kinds_json, now_text],
            ),
        )?;
        let stored = load_policy(&tx, &parsed.field)?;
        let resource = format!("field_policy:{}", parsed.field);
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
                    "field": parsed.field,
                    "previous_mode": existing.mode,
                    "previous_allowed_kinds": existing.allowed_kinds,
                    "mode": stored.mode,
                    "allowed_kinds": stored.allowed_kinds,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        view(&parsed.field, &stored)
    };
    let value = serde_json::to_value(&policy)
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
    if !unchanged {
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if !unchanged {
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

/// Same as [`check_field_policy`] for several fields at once: the error names
/// the first restricted field and lists all of them under `fields`.
pub(crate) fn check_field_policies(
    conn: &Connection,
    fields: &[String],
    auth: &AuthContext,
) -> Result<(), ApiError> {
    let Some(session) = auth.session() else {
        return Ok(());
    };
    let kind = match session.principal.kind {
        shiori_api::PrincipalKind::Ai => FieldSourceKind::Ai,
        shiori_api::PrincipalKind::Human => FieldSourceKind::Human,
    };
    let mut restricted: Vec<(&String, PolicyRow)> = Vec::new();
    for field in fields {
        let policy = load_policy(conn, field)?;
        if policy.mode == FieldPolicyMode::Restricted && !policy.allowed_kinds.contains(&kind) {
            restricted.push((field, policy));
        }
    }
    let Some((first, first_policy)) = restricted.first() else {
        return Ok(());
    };
    let allowed: Vec<&str> = first_policy
        .allowed_kinds
        .iter()
        .map(|kind| kind_as_str(*kind))
        .collect();
    let mut error = ApiError::new(ErrorCode::OutOfScope, "field is restricted by policy")
        .with_detail("field", first.as_str())
        .with_detail("reason", "field_restricted")
        .with_detail("allowed_kinds", allowed);
    if restricted.len() > 1 {
        error = error.with_detail(
            "fields",
            restricted
                .iter()
                .map(|(field, _)| field.as_str())
                .collect::<Vec<&str>>(),
        );
    }
    Err(error)
}
