//! Tenant ownership of a library (`admin.tenant.*`, contract §8.66).
//!
//! Each tenant owns dedicated libraries, Cores, runtime directories and
//! backups; the Core only records the owning tenant id so the Hub can verify
//! that a Core serves the tenant that registered it.

use serde_json::Value;
use shiori_api::{
    ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, TenantEnsureParams, TenantEnsureResult,
    TenantGetResult, TenantSetParams, TenantSetResult, TenantStatsResult,
};

use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub const TENANT_ID_SETTING: &str = "tenant_id";

pub fn validate_tenant_id(raw: &str) -> Result<String, ApiError> {
    let valid = !raw.is_empty()
        && raw.chars().count() <= shiori_api::MAX_TENANT_ID_CHARS
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if !valid {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "tenant_id must be 1-64 characters of A-Za-z0-9._-",
        )
        .with_detail("field", "tenant_id")
        .with_detail("reason", "invalid_tenant_id"));
    }
    Ok(raw.to_string())
}

pub fn read_tenant_id(conn: &rusqlite::Connection) -> Result<Option<String>, ApiError> {
    crate::storage::store::get_setting(conn, TENANT_ID_SETTING)
}

pub(crate) fn get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = get_inner(state, values);
    (result, false)
}

fn get_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(values, &[], "tenant get params")?;
    let conn = state.db.lock();
    let tenant_id = read_tenant_id(&conn)?;
    drop(conn);
    let result = TenantGetResult { tenant_id };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("encode", error))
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
    const METHOD: &str = "admin.tenant.set";
    crate::process::params::check_known_keys(values, &["tenant_id"], "tenant set params")?;
    let parsed: TenantSetParams = crate::process::params::deserialize(values)?;
    let tenant_id = validate_tenant_id(&parsed.tenant_id)?;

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
    let previous = read_tenant_id(&tx)?;
    let changed = previous.as_deref() != Some(tenant_id.as_str());
    if changed {
        crate::storage::store::set_setting(&tx, TENANT_ID_SETTING, &tenant_id)?;
        crate::storage::store::insert_event(
            &tx,
            "tenant.changed",
            &now_text,
            &serde_json::json!({
                "tenant_id": tenant_id,
                "previous": previous,
            }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
        let resource = format!("tenant:{tenant_id}");
        crate::storage::store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some(&resource),
                "ok",
                None,
                serde_json::json!({
                    "tenant_id": tenant_id,
                    "previous": previous,
                    "changed": true,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    }
    let result = TenantSetResult { tenant_id, changed };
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

pub(crate) fn ensure(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match ensure_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn ensure_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.tenant.ensure";
    crate::process::params::check_known_keys(values, &["tenant_id"], "tenant ensure params")?;
    let parsed: TenantEnsureParams = crate::process::params::deserialize(values)?;
    let tenant_id = validate_tenant_id(&parsed.tenant_id)?;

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
    let existing = read_tenant_id(&tx)?;
    let result = match existing.as_deref() {
        Some(current) if current == tenant_id.as_str() => TenantEnsureResult {
            tenant_id: tenant_id.clone(),
            changed: false,
        },
        Some(current) => {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                format!("library is already bound to tenant `{current}`, not `{tenant_id}`"),
            )
            .with_detail("reason", "tenant_mismatch")
            .with_detail("existing", current.to_string())
            .with_detail("requested", tenant_id));
        }
        None => {
            crate::storage::store::set_setting(&tx, TENANT_ID_SETTING, &tenant_id)?;
            crate::storage::store::insert_event(
                &tx,
                "tenant.changed",
                &now_text,
                &serde_json::json!({
                    "tenant_id": tenant_id,
                    "previous": existing,
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            let resource = format!("tenant:{tenant_id}");
            crate::storage::store::insert_audit(
                &tx,
                &auth.audit_record(
                    &now_text,
                    request_id,
                    METHOD,
                    Some(&resource),
                    "ok",
                    None,
                    serde_json::json!({
                        "tenant_id": tenant_id,
                        "previous": existing,
                        "changed": true,
                    }),
                ),
            )
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
            TenantEnsureResult {
                tenant_id: tenant_id.clone(),
                changed: true,
            }
        }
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

pub(crate) fn stats(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = stats_inner(state, values);
    (result, false)
}

fn stats_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(values, &[], "tenant stats params")?;
    let conn = state.db.lock();
    let tenant_id = read_tenant_id(&conn)?;
    let count = |table: &str| -> Result<u64, ApiError> {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        let value: i64 = crate::storage::db::map_db(
            "tenant stats count",
            conn.query_row(&sql, [], |row| row.get(0)),
        )?;
        Ok(value.max(0) as u64)
    };
    let result = TenantStatsResult {
        library_id: state.library.library_id().to_string(),
        tenant_id,
        library_path: state.library.root().to_string_lossy().into_owned(),
        runtime_dir: state.runtime_dir.to_string_lossy().into_owned(),
        assets: count("assets")?,
        jobs: count("jobs")?,
        audit_events: count("audit_events")?,
        events: count("events")?,
    };
    drop(conn);
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("encode", error))
}
