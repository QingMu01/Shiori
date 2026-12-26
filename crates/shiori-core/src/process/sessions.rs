//! Session persistence and the `admin.session.*` management methods.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value};
use shiori_api::{
    ApiError, CapabilityTier, DEFAULT_SESSION_TTL_SECONDS, ErrorCode,
    IDEMPOTENCY_RETENTION_SECONDS, IssueSessionParams, IssueSessionResult, MAX_SESSION_TTL_SECONDS,
    MIN_SESSION_TTL_SECONDS, OpenSessionParams, PrincipalKind, PrincipalRef, RefreshSessionParams,
    RevokeSessionParams, RevokeSessionResult, SessionInfo, SessionListParams, SessionListResult,
    SessionQuota, SessionResult, SessionScope, SessionStatus, SetTierParams,
};

use crate::process::auth::{generate_random_hex, parse_tier, sha256_hex, tier_as_str};
use crate::process::state::CoreState;
use crate::storage::store::AuditRecord;
use crate::storage::time::{format_epoch, now_epoch, now_rfc3339};

pub const ADMIN_PRINCIPAL_ID: &str = "local-admin";
const ADMIN_IDEMPOTENCY_PRINCIPAL: &str = "admin:local-admin";
/// Stored `expires_epoch` sentinel for sessions that never expire.
pub const NEVER_EXPIRES_EPOCH: i64 = i64::MAX;
pub const NEVER_EXPIRES_AT: &str = "9999-12-31T23:59:59Z";
const LAST_USED_THROTTLE_SECONDS: i64 = 60;

pub struct SessionRow {
    pub session_id: String,
    pub token_sha256: String,
    pub principal: PrincipalRef,
    pub adapter: String,
    pub client_name: Option<String>,
    pub tier: CapabilityTier,
    pub scope_library_id: String,
    pub created_at: String,
    pub expires_at: String,
    pub expires_epoch: i64,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
    pub quota: SessionQuota,
}

impl SessionRow {
    pub fn never_expires(&self) -> bool {
        self.expires_epoch == NEVER_EXPIRES_EPOCH
    }

    pub fn is_expired_at(&self, now: i64) -> bool {
        !self.never_expires() && self.expires_epoch <= now
    }

    pub fn status_at(&self, now: i64) -> SessionStatus {
        if self.revoked_at.is_some() {
            SessionStatus::Revoked
        } else if self.is_expired_at(now) {
            SessionStatus::Expired
        } else {
            SessionStatus::Active
        }
    }

    pub fn info_at(&self, now: i64) -> SessionInfo {
        SessionInfo {
            session_id: self.session_id.clone(),
            principal: self.principal.clone(),
            adapter: self.adapter.clone(),
            client_name: self.client_name.clone(),
            tier: self.tier,
            scope: SessionScope {
                library_id: self.scope_library_id.clone(),
            },
            status: self.status_at(now),
            created_at: self.created_at.clone(),
            expires_at: if self.never_expires() {
                NEVER_EXPIRES_AT.to_string()
            } else {
                self.expires_at.clone()
            },
            never_expires: self.never_expires(),
            last_used_at: self.last_used_at.clone(),
            revoked_at: self.revoked_at.clone(),
            quota: self.quota.clone(),
        }
    }
}

const SESSION_COLUMNS: &str = "session_id, token_sha256, principal_kind, principal_id, \
principal_display_name, adapter, client_name, tier, scope_library_id, created_at, \
expires_at, expires_epoch, last_used_at, revoked_at, quota_json";

pub fn session_from_row(row: &Row<'_>) -> rusqlite::Result<SessionRow> {
    let kind_text: String = row.get(2)?;
    let principal_kind = match kind_text.as_str() {
        "ai" => PrincipalKind::Ai,
        "human" => PrincipalKind::Human,
        other => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other(format!(
                    "invalid principal_kind {other}"
                ))),
            ));
        }
    };
    let tier_text: String = row.get(7)?;
    let tier = parse_tier(&tier_text).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            7,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(format!("invalid tier {tier_text}"))),
        )
    })?;
    let quota_json: String = row.get(14)?;
    let quota: SessionQuota = serde_json::from_str(&quota_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(14, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(SessionRow {
        session_id: row.get(0)?,
        token_sha256: row.get(1)?,
        principal: PrincipalRef {
            kind: principal_kind,
            id: row.get(3)?,
            display_name: row.get(4)?,
        },
        adapter: row.get(5)?,
        client_name: row.get(6)?,
        tier,
        scope_library_id: row.get(8)?,
        created_at: row.get(9)?,
        expires_at: row.get(10)?,
        expires_epoch: row.get(11)?,
        last_used_at: row.get(12)?,
        revoked_at: row.get(13)?,
        quota,
    })
}

pub fn find_session_by_id(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<SessionRow>, ApiError> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE session_id = ?1");
    crate::storage::db::map_db(
        "session lookup",
        conn.query_row(&sql, params![session_id], session_from_row)
            .optional(),
    )
}

pub fn find_session_by_token_hash(
    conn: &Connection,
    token_sha256: &str,
) -> Result<Option<SessionRow>, ApiError> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE token_sha256 = ?1");
    crate::storage::db::map_db(
        "session token lookup",
        conn.query_row(&sql, params![token_sha256], session_from_row)
            .optional(),
    )
}

/// Builds `session.capabilities` for the current authenticated context. Never
/// includes session tokens, secrets or quota internals beyond the session view.
pub(crate) fn capabilities(
    state: &CoreState,
    auth: &crate::process::dispatch::AuthContext,
) -> Result<Value, ApiError> {
    let now = now_epoch();
    let (is_admin, principal, effective_tier, session) = match auth {
        crate::process::dispatch::AuthContext::Admin => (true, admin_principal_ref(), None, None),
        crate::process::dispatch::AuthContext::Session(row) => (
            false,
            row.principal.clone(),
            Some(row.tier),
            Some(row.info_at(now)),
        ),
    };
    let mut allowed_methods: Vec<String> = crate::process::auth::ALL_METHOD_NAMES
        .iter()
        .filter(|method| {
            let Some(spec) = crate::process::auth::method_spec(method) else {
                return false;
            };
            if is_admin {
                true
            } else {
                !spec.admin_only
                    && effective_tier.is_some_and(|tier| {
                        crate::process::auth::tier_allows(tier, spec.required_tier)
                    })
            }
        })
        .map(|method| (*method).to_string())
        .collect();
    allowed_methods.sort();
    let job_scope = if is_admin {
        shiori_api::JobScopeInfo {
            view: shiori_api::JobViewScope::All,
            cancel: shiori_api::JobCancelScope::All,
        }
    } else {
        shiori_api::JobScopeInfo {
            view: shiori_api::JobViewScope::OwnOrLibraryVisible,
            cancel: shiori_api::JobCancelScope::Own,
        }
    };
    let candidate_sets = shiori_api::CandidateSetLimits {
        max_sets: shiori_api::MAX_CANDIDATE_SETS_PER_OWNER,
        min_capacity: shiori_api::MIN_CANDIDATE_CAPACITY,
        max_capacity: shiori_api::MAX_CANDIDATE_CAPACITY,
        default_capacity: shiori_api::DEFAULT_CANDIDATE_CAPACITY,
        min_ttl_seconds: shiori_api::MIN_CANDIDATE_TTL_SECONDS,
        max_ttl_seconds: shiori_api::MAX_CANDIDATE_TTL_SECONDS,
        default_ttl_seconds: shiori_api::DEFAULT_CANDIDATE_TTL_SECONDS,
    };
    let result = shiori_api::SessionCapabilities {
        is_admin,
        principal,
        effective_tier,
        session,
        library_id: state.library_id().to_string(),
        allowed_methods,
        job_scope,
        candidate_sets,
        supported_asset_classes: vec![
            shiori_api::AssetClass::StaticImage,
            shiori_api::AssetClass::FrameSequence,
            shiori_api::AssetClass::Document,
            shiori_api::AssetClass::TimedMedia,
            shiori_api::AssetClass::Model,
            shiori_api::AssetClass::Bundle,
            shiori_api::AssetClass::Opaque,
        ],
        supported_preview_kinds: vec![
            shiori_api::PreviewKind::Frame,
            shiori_api::PreviewKind::ContactSheet,
            shiori_api::PreviewKind::Filmstrip,
            shiori_api::PreviewKind::SlotOverlay,
        ],
        max_request_bytes: shiori_api::MAX_REQUEST_BYTES as u64,
        max_response_bytes: shiori_api::MAX_RESPONSE_BYTES as u64,
        max_content_read_bytes: shiori_api::MAX_CONTENT_READ_BYTES,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("encode", error))
}

pub fn admin_principal_ref() -> PrincipalRef {
    PrincipalRef {
        kind: PrincipalKind::Human,
        id: ADMIN_PRINCIPAL_ID.to_string(),
        display_name: None,
    }
}

/// Returns the requested finite TTL in seconds, or `None` for an unlimited
/// session (`ttl_seconds = 0`).
fn validate_ttl(ttl: Option<u64>) -> Result<Option<u64>, ApiError> {
    let value = ttl.unwrap_or(DEFAULT_SESSION_TTL_SECONDS);
    if value == 0 {
        return Ok(None);
    }
    if !(MIN_SESSION_TTL_SECONDS..=MAX_SESSION_TTL_SECONDS).contains(&value) {
        return Err(crate::process::params::invalid_params(
            "ttl_seconds must be 0 (unlimited) or between 60 and 2592000",
        )
        .with_detail("field", "ttl_seconds")
        .with_detail("reason", "out_of_range")
        .with_detail("min", MIN_SESSION_TTL_SECONDS)
        .with_detail("max", MAX_SESSION_TTL_SECONDS));
    }
    Ok(Some(value))
}

fn expiry_for(now: i64, ttl_seconds: Option<u64>) -> (i64, String) {
    match ttl_seconds {
        Some(seconds) => {
            let epoch = now.saturating_add(seconds as i64);
            (epoch, format_epoch(epoch))
        }
        None => (NEVER_EXPIRES_EPOCH, NEVER_EXPIRES_AT.to_string()),
    }
}

fn validate_session_id_value(params: &Map<String, Value>) -> Result<String, ApiError> {
    let Some(value) = params.get("session_id") else {
        return Err(
            crate::process::params::invalid_params("missing field `session_id`")
                .with_detail("field", "session_id")
                .with_detail("reason", "missing_field"),
        );
    };
    let text = crate::process::params::require_string(value, "session_id", false)?;
    let parsed = uuid::Uuid::parse_str(text).map_err(|_| {
        crate::process::params::invalid_params("session_id must be a lowercase UUID")
            .with_detail("field", "session_id")
            .with_detail("reason", "invalid_value")
    })?;
    if parsed.to_string() != text {
        return Err(
            crate::process::params::invalid_params("session_id must be a lowercase UUID")
                .with_detail("field", "session_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    Ok(text.to_string())
}

#[allow(clippy::too_many_arguments)]
fn audit_record<'a>(
    at: &'a str,
    request_id: &'a str,
    session_id: Option<&'a str>,
    command: &'a str,
    resource: Option<&'a str>,
    result: &'a str,
    error_code: Option<&'a str>,
    detail: Value,
) -> AuditRecord<'a> {
    AuditRecord {
        at,
        principal_kind: Some("human"),
        principal_id: Some(ADMIN_PRINCIPAL_ID),
        session_id,
        adapter: None,
        request_id: Some(request_id),
        command,
        resource,
        result,
        error_code,
        detail,
    }
}

fn fetch_required_session(conn: &Connection, session_id: &str) -> Result<SessionRow, ApiError> {
    find_session_by_id(conn, session_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))
}

fn check_replay_or_continue(
    conn: &Connection,
    idempotency_key: Option<&str>,
    method: &str,
    params: &Value,
    now: i64,
) -> Result<Option<Value>, ApiError> {
    let Some(key) = idempotency_key else {
        return Ok(None);
    };
    let hash = crate::storage::store::params_hash(params);
    crate::storage::store::check_idempotency(
        conn,
        ADMIN_IDEMPOTENCY_PRINCIPAL,
        method,
        key,
        &hash,
        now,
    )
}

fn maybe_record_idempotency(
    conn: &Connection,
    idempotency_key: Option<&str>,
    method: &str,
    params: &Value,
    result: &Value,
    now: i64,
    now_text: &str,
) -> Result<(), ApiError> {
    let Some(key) = idempotency_key else {
        return Ok(());
    };
    let hash = crate::storage::store::params_hash(params);
    crate::storage::store::record_idempotency(
        conn,
        ADMIN_IDEMPOTENCY_PRINCIPAL,
        method,
        key,
        &hash,
        result,
        now_text,
        now + IDEMPOTENCY_RETENTION_SECONDS as i64,
    )
}

pub fn issue(
    state: &CoreState,
    params: &Value,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match issue_inner(state, params, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn issue_inner(state: &CoreState, params: &Value, request_id: &str) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        params,
        &[
            "principal",
            "adapter",
            "client_name",
            "tier",
            "scope",
            "ttl_seconds",
            "quota",
        ],
        "session issue params",
    )?;
    let object = params
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;

    if let Some(principal_value) = object.get("principal")
        && let Some(principal_object) = principal_value.as_object()
    {
        crate::process::params::check_known_keys(
            principal_value,
            &["kind", "id", "display_name"],
            "principal",
        )?;
        let kind = principal_object.get("kind").ok_or_else(|| {
            crate::process::params::invalid_params("missing field `kind`")
                .with_detail("field", "kind")
                .with_detail("reason", "missing_field")
        })?;
        match kind.as_str() {
            Some("ai") | Some("human") => {}
            Some(_) => {
                return Err(crate::process::params::invalid_params(
                    "principal.kind must be ai or human",
                )
                .with_detail("field", "kind")
                .with_detail("reason", "invalid_value"));
            }
            None => {
                return Err(crate::process::params::invalid_params(
                    "principal.kind must be a string",
                )
                .with_detail("field", "kind")
                .with_detail("reason", "invalid_type"));
            }
        }
        let id = principal_object.get("id").ok_or_else(|| {
            crate::process::params::invalid_params("missing field `id`")
                .with_detail("field", "id")
                .with_detail("reason", "missing_field")
        })?;
        crate::process::params::require_string(id, "id", false)?;
        if let Some(display_name) = principal_object.get("display_name") {
            crate::process::params::require_string(display_name, "display_name", true)?;
        }
    }
    if let Some(adapter) = object.get("adapter") {
        crate::process::params::require_string(adapter, "adapter", false)?;
    }
    if let Some(client_name) = object.get("client_name") {
        crate::process::params::require_string(client_name, "client_name", true)?;
    }
    if let Some(tier_value) = object.get("tier") {
        let tier_text = crate::process::params::require_string(tier_value, "tier", false)?;
        if parse_tier(tier_text).is_none() {
            return Err(crate::process::params::invalid_params(
                "tier must be read_only, metadata_write or full_content_write",
            )
            .with_detail("field", "tier")
            .with_detail("reason", "invalid_value"));
        }
    }
    if let Some(ttl_value) = object.get("ttl_seconds")
        && ttl_value.as_u64().is_none()
    {
        return Err(crate::process::params::invalid_params(
            "ttl_seconds must be a non-negative integer",
        )
        .with_detail("field", "ttl_seconds")
        .with_detail("reason", "invalid_type"));
    }
    if let Some(scope_value) = object.get("scope")
        && let Some(scope_object) = scope_value.as_object()
    {
        crate::process::params::check_known_keys(scope_value, &["library_id"], "scope")?;
        if let Some(library_id) = scope_object.get("library_id") {
            crate::process::params::require_string(library_id, "library_id", false)?;
        }
    }

    let parsed: IssueSessionParams = crate::process::params::deserialize(params)?;
    if parsed.principal.id.is_empty() || parsed.adapter.is_empty() {
        return Err(crate::process::params::invalid_params(
            "principal.id and adapter must not be empty",
        )
        .with_detail("reason", "invalid_value"));
    }
    if let Some(scope) = &parsed.scope
        && scope.library_id != state.library_id()
    {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "session scope must target the current library",
        )
        .with_detail("reason", "scope_mismatch")
        .with_detail("scope", Value::String(scope.library_id.clone())));
    }
    let ttl_seconds = validate_ttl(parsed.ttl_seconds)?;
    let tier = parsed.tier.unwrap_or(CapabilityTier::ReadOnly);
    let quota = parsed.quota.unwrap_or_default();
    let quota_json = serde_json::to_string(&quota)
        .map_err(|error| crate::storage::db::internal_error("quota encode", error))?;

    let session_id = uuid::Uuid::new_v4().to_string();
    let secret = generate_random_hex(32).map_err(|error| {
        ApiError::new(
            ErrorCode::Internal,
            format!("failed to generate session secret: {error}"),
        )
    })?;
    let token = crate::process::auth::session_token_for(&session_id, &secret);
    let token_hash = sha256_hex(&token);

    let now = now_epoch();
    let now_text = now_rfc3339();
    let (expires_epoch, expires_at) = expiry_for(now, ttl_seconds);
    let never_expires = ttl_seconds.is_none();

    let session = SessionInfo {
        session_id: session_id.clone(),
        principal: parsed.principal.clone(),
        adapter: parsed.adapter.clone(),
        client_name: parsed.client_name.clone(),
        tier,
        scope: SessionScope {
            library_id: state.library_id().to_string(),
        },
        status: SessionStatus::Active,
        created_at: now_text.clone(),
        expires_at: expires_at.clone(),
        never_expires,
        last_used_at: None,
        revoked_at: None,
        quota: quota.clone(),
    };

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    crate::storage::db::map_db(
        "session insert",
        tx.execute(
            "INSERT INTO sessions(
                session_id, token_sha256, principal_kind, principal_id, principal_display_name,
                adapter, client_name, tier, scope_library_id, created_at, expires_at,
                expires_epoch, last_used_at, revoked_at, quota_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, ?13)",
            params![
                session_id,
                token_hash,
                principal_kind_str(parsed.principal.kind),
                parsed.principal.id,
                parsed.principal.display_name,
                parsed.adapter,
                parsed.client_name,
                tier_as_str(tier),
                state.library_id(),
                now_text,
                expires_at,
                expires_epoch,
                quota_json,
            ],
        ),
    )?;
    let resource = format!("session:{session_id}");
    crate::storage::store::insert_audit(
        &tx,
        &audit_record(
            &now_text,
            request_id,
            Some(&session_id),
            "admin.session.issue",
            Some(&resource),
            "ok",
            None,
            serde_json::json!({
                "tier": tier_as_str(tier),
                "expires_at": expires_at,
                "never_expires": never_expires,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "session.changed",
        &now_text,
        &serde_json::json!({
            "session_id": session_id,
            "status": "active",
            "tier": tier_as_str(tier),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");

    let result = IssueSessionResult { session, token };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

/// Self-service session bootstrap on the data channel. Any principal/adapter
/// receives a fresh read-only session with unlimited expiry and no manual
/// admin issuance; humans elevate it later via `admin.session.set_tier`.
pub fn open(
    state: &CoreState,
    params: &Value,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match open_inner(state, params, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn open_inner(state: &CoreState, params: &Value, request_id: &str) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(
        params,
        &["principal", "adapter", "client_name"],
        "session open params",
    )?;
    let parsed: OpenSessionParams = crate::process::params::deserialize(params)?;
    if parsed.principal.id.is_empty() || parsed.adapter.is_empty() {
        return Err(crate::process::params::invalid_params(
            "principal.id and adapter must not be empty",
        )
        .with_detail("reason", "invalid_value"));
    }

    let session_id = uuid::Uuid::new_v4().to_string();
    let secret = generate_random_hex(32).map_err(|error| {
        ApiError::new(
            ErrorCode::Internal,
            format!("failed to generate session secret: {error}"),
        )
    })?;
    let token = crate::process::auth::session_token_for(&session_id, &secret);
    let token_hash = sha256_hex(&token);
    let quota = SessionQuota::default();
    let quota_json = serde_json::to_string(&quota)
        .map_err(|error| crate::storage::db::internal_error("quota encode", error))?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let (expires_epoch, expires_at) = expiry_for(now, None);
    let tier = CapabilityTier::ReadOnly;
    let session = SessionInfo {
        session_id: session_id.clone(),
        principal: parsed.principal.clone(),
        adapter: parsed.adapter.clone(),
        client_name: parsed.client_name.clone(),
        tier,
        scope: SessionScope {
            library_id: state.library_id().to_string(),
        },
        status: SessionStatus::Active,
        created_at: now_text.clone(),
        expires_at: expires_at.clone(),
        never_expires: true,
        last_used_at: None,
        revoked_at: None,
        quota: quota.clone(),
    };

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    crate::storage::db::map_db(
        "session insert",
        tx.execute(
            "INSERT INTO sessions(
                session_id, token_sha256, principal_kind, principal_id, principal_display_name,
                adapter, client_name, tier, scope_library_id, created_at, expires_at,
                expires_epoch, last_used_at, revoked_at, quota_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, ?13)",
            params![
                session_id,
                token_hash,
                principal_kind_str(parsed.principal.kind),
                parsed.principal.id,
                parsed.principal.display_name,
                parsed.adapter,
                parsed.client_name,
                tier_as_str(tier),
                state.library_id(),
                now_text,
                expires_at,
                expires_epoch,
                quota_json,
            ],
        ),
    )?;
    let resource = format!("session:{session_id}");
    crate::storage::store::insert_audit(
        &tx,
        &AuditRecord {
            at: &now_text,
            principal_kind: Some(principal_kind_str(parsed.principal.kind)),
            principal_id: Some(parsed.principal.id.as_str()),
            session_id: Some(session_id.as_str()),
            adapter: Some(parsed.adapter.as_str()),
            request_id: Some(request_id),
            command: "session.open",
            resource: Some(&resource),
            result: "ok",
            error_code: None,
            detail: serde_json::json!({
                "tier": tier_as_str(tier),
                "expires_at": expires_at,
                "never_expires": true,
                "adapter": parsed.adapter,
                "client_name": parsed.client_name,
            }),
        },
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "session.changed",
        &now_text,
        &serde_json::json!({
            "session_id": session_id,
            "status": "active",
            "tier": tier_as_str(tier),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");

    let result = IssueSessionResult { session, token };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

fn principal_kind_str(kind: PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::Ai => "ai",
        PrincipalKind::Human => "human",
    }
}

pub fn list(state: &CoreState, params: &Value) -> (Result<Value, ApiError>, bool) {
    match list_inner(state, params) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn list_inner(state: &CoreState, params: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(params, &["include_revoked"], "session list params")?;
    let parsed: SessionListParams = crate::process::params::deserialize(params)?;
    let include_revoked = parsed.include_revoked.unwrap_or(true);
    let now = now_epoch();
    let rows = {
        let conn = state.db.lock();
        let sql = format!(
            "SELECT {SESSION_COLUMNS} FROM sessions {} ORDER BY created_at DESC, rowid DESC",
            if include_revoked {
                ""
            } else {
                "WHERE revoked_at IS NULL"
            }
        );
        let mut statement = crate::storage::db::map_db("session list prepare", conn.prepare(&sql))?;
        let mapped = statement
            .query_map([], session_from_row)
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("session list query", mapped)?
    };
    let sessions: Vec<SessionInfo> = rows.iter().map(|row| row.info_at(now)).collect();
    let result = SessionListResult { sessions };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub fn refresh(
    state: &CoreState,
    params: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match refresh_inner(state, params, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn refresh_inner(
    state: &CoreState,
    params: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.session.refresh";
    crate::process::params::check_known_keys(
        params,
        &["session_id", "ttl_seconds"],
        "session refresh params",
    )?;
    let object = params
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let session_id = validate_session_id_value(object)?;
    if let Some(ttl_value) = object.get("ttl_seconds")
        && ttl_value.as_u64().is_none()
    {
        return Err(crate::process::params::invalid_params(
            "ttl_seconds must be a non-negative integer",
        )
        .with_detail("field", "ttl_seconds")
        .with_detail("reason", "invalid_type"));
    }
    let parsed: RefreshSessionParams = crate::process::params::deserialize(params)?;
    let ttl_seconds = validate_ttl(parsed.ttl_seconds)?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(replayed) = check_replay_or_continue(&tx, idempotency_key, METHOD, params, now)? {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let row = fetch_required_session(&tx, &session_id)?;
    if row.revoked_at.is_some() {
        return Err(ApiError::new(ErrorCode::Conflict, "session is revoked")
            .with_detail("reason", "session_revoked"));
    }
    let requested_epoch = match ttl_seconds {
        Some(seconds) => now.saturating_add(seconds as i64),
        None => NEVER_EXPIRES_EPOCH,
    };
    // Refresh uses max(requested expiry, current expiry): shorter TTLs never
    // shorten an existing session, while expired sessions become active again.
    let expires_epoch = requested_epoch.max(row.expires_epoch);
    let expires_at = if expires_epoch == NEVER_EXPIRES_EPOCH {
        NEVER_EXPIRES_AT.to_string()
    } else {
        format_epoch(expires_epoch)
    };
    crate::storage::db::map_db(
        "session refresh update",
        tx.execute(
            "UPDATE sessions SET expires_at = ?1, expires_epoch = ?2 WHERE session_id = ?3",
            params![expires_at, expires_epoch, session_id],
        ),
    )?;
    let mut updated = row;
    updated.expires_at = expires_at;
    updated.expires_epoch = expires_epoch;
    let info = updated.info_at(now);
    let resource = format!("session:{session_id}");
    crate::storage::store::insert_audit(
        &tx,
        &audit_record(
            &now_text,
            request_id,
            Some(&session_id),
            METHOD,
            Some(&resource),
            "ok",
            None,
            serde_json::json!({
                "expires_at": updated.expires_at,
                "never_expires": updated.never_expires(),
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "session.changed",
        &now_text,
        &serde_json::json!({
            "session_id": session_id,
            "status": "active",
            "tier": tier_as_str(updated.tier),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    let result = SessionResult { session: info };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    maybe_record_idempotency(&tx, idempotency_key, METHOD, params, &value, now, &now_text)?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

pub fn set_tier(
    state: &CoreState,
    params: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match set_tier_inner(state, params, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn set_tier_inner(
    state: &CoreState,
    params: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.session.set_tier";
    crate::process::params::check_known_keys(
        params,
        &["session_id", "tier"],
        "session set_tier params",
    )?;
    let object = params
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let session_id = validate_session_id_value(object)?;
    let Some(tier_value) = object.get("tier") else {
        return Err(
            crate::process::params::invalid_params("missing field `tier`")
                .with_detail("field", "tier")
                .with_detail("reason", "missing_field"),
        );
    };
    let tier_text = crate::process::params::require_string(tier_value, "tier", false)?;
    let Some(new_tier) = parse_tier(tier_text) else {
        return Err(crate::process::params::invalid_params(
            "tier must be read_only, metadata_write or full_content_write",
        )
        .with_detail("field", "tier")
        .with_detail("reason", "invalid_value"));
    };
    let _parsed: SetTierParams = crate::process::params::deserialize(params)?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(replayed) = check_replay_or_continue(&tx, idempotency_key, METHOD, params, now)? {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let value = set_tier_in_tx(&tx, &session_id, new_tier, request_id, now, &now_text, None)?;
    maybe_record_idempotency(&tx, idempotency_key, METHOD, params, &value, now, &now_text)?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

/// Applies a tier change inside the caller's transaction. `approval_id` is
/// recorded on the ordinary `admin.session.set_tier` audit row when the
/// change came from an executed approval.
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_tier_in_tx(
    conn: &Connection,
    session_id: &str,
    new_tier: CapabilityTier,
    request_id: &str,
    now: i64,
    now_text: &str,
    approval_id: Option<&str>,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.session.set_tier";
    let row = fetch_required_session(conn, session_id)?;
    if row.revoked_at.is_some() {
        return Err(ApiError::new(ErrorCode::Conflict, "session is revoked")
            .with_detail("reason", "session_revoked"));
    }
    crate::storage::db::map_db(
        "session tier update",
        conn.execute(
            "UPDATE sessions SET tier = ?1 WHERE session_id = ?2",
            params![tier_as_str(new_tier), session_id],
        ),
    )?;
    let mut updated = row;
    updated.tier = new_tier;
    let info = updated.info_at(now);
    let status_text = status_as_str(info.status);
    let resource = format!("session:{session_id}");
    let mut detail = Map::new();
    detail.insert(
        "tier".to_string(),
        Value::String(tier_as_str(new_tier).to_string()),
    );
    if let Some(approval_id) = approval_id {
        detail.insert(
            "approval_id".to_string(),
            Value::String(approval_id.to_string()),
        );
    }
    crate::storage::store::insert_audit(
        conn,
        &audit_record(
            now_text,
            request_id,
            Some(session_id),
            METHOD,
            Some(&resource),
            "ok",
            None,
            Value::Object(detail),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        conn,
        "session.changed",
        now_text,
        &serde_json::json!({
            "session_id": session_id,
            "status": status_text,
            "tier": tier_as_str(new_tier),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    let result = SessionResult { session: info };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub fn revoke(
    state: &CoreState,
    params: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match revoke_inner(state, params, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn revoke_inner(
    state: &CoreState,
    params: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.session.revoke";
    crate::process::params::check_known_keys(params, &["session_id"], "session revoke params")?;
    let object = params
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let session_id = validate_session_id_value(object)?;
    let _parsed: RevokeSessionParams = crate::process::params::deserialize(params)?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(replayed) = check_replay_or_continue(&tx, idempotency_key, METHOD, params, now)? {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let row = fetch_required_session(&tx, &session_id)?;
    let revoked_at = match &row.revoked_at {
        Some(existing) => existing.clone(),
        None => {
            crate::storage::db::map_db(
                "session revoke update",
                tx.execute(
                    "UPDATE sessions SET revoked_at = ?1 WHERE session_id = ?2",
                    params![now_text, session_id],
                ),
            )?;
            crate::storage::store::insert_event(
                &tx,
                "session.changed",
                &now_text,
                &serde_json::json!({
                    "session_id": session_id,
                    "status": "revoked",
                    "tier": tier_as_str(row.tier),
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            now_text.clone()
        }
    };
    let resource = format!("session:{session_id}");
    crate::storage::store::insert_audit(
        &tx,
        &audit_record(
            &now_text,
            request_id,
            Some(&session_id),
            METHOD,
            Some(&resource),
            "ok",
            None,
            serde_json::json!({ "revoked_at": revoked_at }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let result = RevokeSessionResult {
        session_id,
        revoked_at,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    maybe_record_idempotency(&tx, idempotency_key, METHOD, params, &value, now, &now_text)?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

pub fn status_as_str(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Active => "active",
        SessionStatus::Expired => "expired",
        SessionStatus::Revoked => "revoked",
    }
}

fn should_update_last_used(last_used_at: Option<&str>, now: i64) -> bool {
    let Some(last) = last_used_at else {
        return true;
    };
    match chrono::DateTime::parse_from_rfc3339(last) {
        Ok(parsed) => now.saturating_sub(parsed.timestamp()) >= LAST_USED_THROTTLE_SECONDS,
        Err(_) => true,
    }
}

/// Best-effort throttled update of a data session's `last_used_at`.
pub(crate) fn touch_last_used(state: &CoreState, row: &mut SessionRow) -> Result<(), ApiError> {
    let now = now_epoch();
    if !should_update_last_used(row.last_used_at.as_deref(), now) {
        return Ok(());
    }
    let now_text = format_epoch(now);
    let cutoff = format_epoch(now.saturating_sub(LAST_USED_THROTTLE_SECONDS));
    let conn = state.db.lock();
    crate::storage::db::map_db(
        "session last_used update",
        conn.execute(
            "UPDATE sessions SET last_used_at = ?1
             WHERE session_id = ?2 AND (last_used_at IS NULL OR last_used_at <= ?3)",
            params![now_text, row.session_id, cutoff],
        ),
    )?;
    row.last_used_at = Some(now_text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_used_throttle_window() {
        let now = 1_767_225_600;
        assert!(should_update_last_used(None, now));
        assert!(should_update_last_used(Some("invalid"), now));
        assert!(should_update_last_used(
            Some(&format_epoch(now - LAST_USED_THROTTLE_SECONDS)),
            now
        ));
        assert!(!should_update_last_used(
            Some(&format_epoch(now - LAST_USED_THROTTLE_SECONDS + 1)),
            now
        ));
    }
}
