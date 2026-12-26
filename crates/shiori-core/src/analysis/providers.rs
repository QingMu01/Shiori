//! Analysis provider rows, validation and `admin.analysis.provider.*` (contract §8.20).

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    AnalysisProviderDeployment, AnalysisProviderInfo, AnalysisProviderKind, AnalysisSettings,
    ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, ListAnalysisProvidersResult,
    RemoveAnalysisProviderParams, RemoveAnalysisProviderResult, SetAnalysisProviderParams,
    SetAnalysisProviderResult, SetAnalysisSettingsParams, TaskKind,
};

use super::index_head::list_index_heads;
use super::policy::{is_configurable_task, parse_timezone_offset};
use super::{invalid, mark_analysis_dirty};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Provider configuration
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub(crate) struct ProviderRow {
    pub provider_id: String,
    pub endpoint: String,
    pub model: String,
    pub version: String,
    pub capabilities: Vec<TaskKind>,
    pub cost_cents_per_call: u64,
    pub api_key_env: Option<String>,
    pub enabled: bool,
    pub updated_at: String,
    pub deployment: AnalysisProviderDeployment,
    pub local_capabilities: Vec<TaskKind>,
    pub shared_image_text_space: bool,
}

impl ProviderRow {
    fn info(&self) -> AnalysisProviderInfo {
        AnalysisProviderInfo {
            provider_id: self.provider_id.clone(),
            kind: AnalysisProviderKind::HttpJson,
            endpoint: self.endpoint.clone(),
            model: self.model.clone(),
            version: self.version.clone(),
            capabilities: self.capabilities.clone(),
            cost_cents_per_call: self.cost_cents_per_call,
            api_key_env: self.api_key_env.clone(),
            enabled: self.enabled,
            updated_at: self.updated_at.clone(),
            deployment: self.deployment,
            local_capabilities: self.local_capabilities.clone(),
            shared_image_text_space: self.shared_image_text_space,
        }
    }

    pub(super) fn supports(&self, task: TaskKind) -> bool {
        self.capabilities.contains(&task)
    }

    /// Whether the given configurable policy task runs locally for this
    /// provider. Read-time query and rerank tasks map to their policy task.
    pub(super) fn is_local(&self, task: TaskKind) -> bool {
        match self.deployment {
            AnalysisProviderDeployment::External => false,
            AnalysisProviderDeployment::Local => true,
            AnalysisProviderDeployment::Hybrid => self.local_capabilities.contains(&task),
        }
    }
}

fn parse_capabilities(raw: &str) -> Vec<TaskKind> {
    serde_json::from_str::<Vec<TaskKind>>(raw).unwrap_or_default()
}

fn parse_deployment(raw: &str) -> AnalysisProviderDeployment {
    match raw {
        "local" => AnalysisProviderDeployment::Local,
        "hybrid" => AnalysisProviderDeployment::Hybrid,
        _ => AnalysisProviderDeployment::External,
    }
}

fn provider_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProviderRow> {
    let capabilities_json: String = row.get(4)?;
    let deployment_text: String = row.get(9)?;
    let local_capabilities_json: String = row.get(10)?;
    Ok(ProviderRow {
        provider_id: row.get(0)?,
        endpoint: row.get(1)?,
        model: row.get(2)?,
        version: row.get(3)?,
        capabilities: parse_capabilities(&capabilities_json),
        cost_cents_per_call: row.get::<_, i64>(5)?.max(0) as u64,
        api_key_env: row.get(6)?,
        enabled: row.get::<_, i64>(7)? != 0,
        updated_at: row.get(8)?,
        deployment: parse_deployment(&deployment_text),
        local_capabilities: parse_capabilities(&local_capabilities_json),
        shared_image_text_space: row.get::<_, i64>(11)? != 0,
    })
}

pub(super) fn load_provider(
    conn: &Connection,
    provider_id: &str,
) -> Result<Option<ProviderRow>, ApiError> {
    crate::storage::db::map_db(
        "analysis provider lookup",
        conn.query_row(
            "SELECT provider_id, endpoint, model, version, capabilities_json,
                    cost_cents_per_call, api_key_env, enabled, updated_at,
                    deployment, local_capabilities_json, shared_image_text_space
             FROM analysis_providers WHERE provider_id = ?1",
            params![provider_id],
            provider_from_row,
        )
        .optional(),
    )
}

pub(super) fn list_providers(conn: &Connection) -> Result<Vec<ProviderRow>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "analysis providers prepare",
        conn.prepare(
            "SELECT provider_id, endpoint, model, version, capabilities_json,
                    cost_cents_per_call, api_key_env, enabled, updated_at,
                    deployment, local_capabilities_json, shared_image_text_space
             FROM analysis_providers ORDER BY provider_id ASC",
        ),
    )?;
    let rows = statement
        .query_map([], provider_from_row)
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    crate::storage::db::map_db("analysis providers query", rows)
}

/// Deterministic vector space identifier derived from the provider identity,
/// task group and shared-image-text flag (contract §7.6).
pub(crate) fn space_id_for(
    task: TaskKind,
    provider_id: &str,
    model: &str,
    model_version: &str,
    shared_image_text_space: bool,
) -> String {
    let task_group = match task {
        TaskKind::SemanticAnalysis => "semantic",
        TaskKind::Ocr => "ocr",
        TaskKind::TextEmbedding => {
            if shared_image_text_space {
                "shared_image_text"
            } else {
                "text"
            }
        }
        TaskKind::VisualEmbedding => {
            if shared_image_text_space {
                "shared_image_text"
            } else {
                "visual"
            }
        }
        TaskKind::Transcription => "transcription",
        TaskKind::QueryEmbedding | TaskKind::MultimodalRerank | TaskKind::Unknown => "other",
    };
    let payload = json!({
        "provider_id": provider_id,
        "model": model,
        "model_version": model_version,
        "task_group": task_group,
        "shared_image_text_space": shared_image_text_space,
    });
    sha256_hex(crate::storage::store::canonical_json(&payload))
}

pub(crate) fn space_id_for_provider(task: TaskKind, provider: &ProviderRow) -> String {
    space_id_for(
        task,
        &provider.provider_id,
        &provider.model,
        &provider.version,
        provider.shared_image_text_space,
    )
}

pub(super) fn validate_provider_id(value: &str) -> Result<(), ApiError> {
    let chars = value.chars().count();
    if chars == 0 || chars > 128 || value.trim().is_empty() {
        return Err(invalid(
            "provider_id",
            "invalid_value",
            "provider_id must be 1-128 non-blank characters",
        ));
    }
    Ok(())
}

fn validate_endpoint(value: &str) -> Result<(), ApiError> {
    if value.trim() != value
        || !value.starts_with("http://")
        || value.contains('?')
        || value.contains('#')
        || value.contains('@')
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid(
            "endpoint",
            "invalid_endpoint",
            "endpoint must be an absolute http:// URL without credentials, query or fragment",
        ));
    }
    let rest = &value["http://".len()..];
    if rest.is_empty() {
        return Err(invalid(
            "endpoint",
            "invalid_endpoint",
            "endpoint must include a host",
        ));
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(invalid(
            "endpoint",
            "invalid_endpoint",
            "endpoint must include a host",
        ));
    }
    let host = if authority.starts_with('[') {
        // IPv6 literal with optional port.
        let Some(end) = authority.find(']') else {
            return Err(invalid("endpoint", "invalid_endpoint", "invalid host"));
        };
        if authority[end + 1..].starts_with(':') {
            let port = &authority[end + 2..];
            let Ok(port) = port.parse::<u16>() else {
                return Err(invalid("endpoint", "invalid_endpoint", "invalid port"));
            };
            if port == 0 {
                return Err(invalid("endpoint", "invalid_endpoint", "invalid port"));
            }
        } else if authority.len() != end + 1 {
            return Err(invalid("endpoint", "invalid_endpoint", "invalid host"));
        }
        &authority[1..end]
    } else if let Some((host, port)) = authority.split_once(':') {
        if port.contains(':') {
            return Err(invalid("endpoint", "invalid_endpoint", "invalid host"));
        }
        let Ok(port) = port.parse::<u16>() else {
            return Err(invalid("endpoint", "invalid_endpoint", "invalid port"));
        };
        if port == 0 {
            return Err(invalid("endpoint", "invalid_endpoint", "invalid port"));
        }
        host
    } else {
        authority
    };
    if host.is_empty() {
        return Err(invalid("endpoint", "invalid_endpoint", "invalid host"));
    }
    Ok(())
}

fn validate_env_name(value: &str) -> Result<(), ApiError> {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return Err(invalid(
            "api_key_env",
            "invalid_value",
            "api_key_env must be an environment variable name",
        ));
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return Err(invalid(
            "api_key_env",
            "invalid_value",
            "api_key_env must be an environment variable name",
        ));
    }
    Ok(())
}

fn parse_set_provider(values: &Value) -> Result<SetAnalysisProviderParams, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "provider_id",
            "kind",
            "endpoint",
            "model",
            "version",
            "capabilities",
            "cost_cents_per_call",
            "api_key_env",
            "enabled",
            "deployment",
            "local_capabilities",
            "shared_image_text_space",
        ],
        "provider set params",
    )?;
    let parsed: SetAnalysisProviderParams = crate::process::params::deserialize(values)?;
    validate_provider_id(&parsed.provider_id)?;
    if parsed.endpoint.trim().is_empty() {
        return Err(invalid("endpoint", "missing_value", "endpoint is required"));
    }
    validate_endpoint(&parsed.endpoint)?;
    if parsed.model.is_empty() || parsed.model.chars().count() > 256 {
        return Err(invalid(
            "model",
            "invalid_value",
            "model must be 1-256 characters",
        ));
    }
    if parsed.version.is_empty() || parsed.version.chars().count() > 128 {
        return Err(invalid(
            "version",
            "invalid_value",
            "version must be 1-128 characters",
        ));
    }
    if parsed.capabilities.is_empty() {
        return Err(invalid(
            "capabilities",
            "invalid_value",
            "capabilities must not be empty",
        ));
    }
    let mut seen = Vec::new();
    for capability in &parsed.capabilities {
        if !is_configurable_task(*capability) && *capability != TaskKind::MultimodalRerank {
            return Err(invalid(
                "capabilities",
                "invalid_value",
                "unsupported provider capability",
            ));
        }
        if seen.contains(capability) {
            return Err(invalid(
                "capabilities",
                "duplicate_capability",
                "capabilities must not contain duplicates",
            ));
        }
        seen.push(*capability);
    }
    if seen.contains(&TaskKind::MultimodalRerank) && !seen.contains(&TaskKind::VisualEmbedding) {
        return Err(invalid(
            "capabilities",
            "invalid_value",
            "multimodal_rerank requires visual_embedding",
        ));
    }
    let mut local_seen = Vec::new();
    for capability in &parsed.local_capabilities {
        if !is_configurable_task(*capability) {
            return Err(invalid(
                "local_capabilities",
                "invalid_value",
                "local_capabilities must contain policy tasks",
            ));
        }
        if local_seen.contains(capability) {
            return Err(invalid(
                "local_capabilities",
                "duplicate_capability",
                "local_capabilities must not contain duplicates",
            ));
        }
        local_seen.push(*capability);
    }
    match parsed.deployment {
        AnalysisProviderDeployment::External | AnalysisProviderDeployment::Local => {
            if !local_seen.is_empty() {
                return Err(invalid(
                    "local_capabilities",
                    "invalid_value",
                    "local_capabilities must be empty for external or local deployment",
                ));
            }
        }
        AnalysisProviderDeployment::Hybrid => {
            if local_seen.is_empty() {
                return Err(invalid(
                    "local_capabilities",
                    "invalid_value",
                    "hybrid deployment requires non-empty local_capabilities",
                ));
            }
            if local_seen.iter().any(|task| !seen.contains(task)) {
                return Err(invalid(
                    "local_capabilities",
                    "invalid_value",
                    "local_capabilities must be a subset of capabilities",
                ));
            }
        }
    }
    if parsed.shared_image_text_space
        && !(seen.contains(&TaskKind::TextEmbedding) && seen.contains(&TaskKind::VisualEmbedding))
    {
        return Err(invalid(
            "shared_image_text_space",
            "invalid_value",
            "shared_image_text_space requires text_embedding and visual_embedding capabilities",
        ));
    }
    if let Some(env_name) = &parsed.api_key_env {
        validate_env_name(env_name)?;
    }
    Ok(parsed)
}

pub(crate) fn provider_set(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match provider_set_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn provider_set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.analysis.provider.set";
    let parsed = parse_set_provider(values)?;
    let enabled = parsed.enabled.unwrap_or(true);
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
    let existing = load_provider(&tx, &parsed.provider_id)?;
    let unchanged = existing.as_ref().is_some_and(|provider| {
        provider.endpoint == parsed.endpoint
            && provider.model == parsed.model
            && provider.version == parsed.version
            && provider.capabilities == parsed.capabilities
            && provider.cost_cents_per_call == parsed.cost_cents_per_call
            && provider.api_key_env == parsed.api_key_env
            && provider.enabled == enabled
            && provider.deployment == parsed.deployment
            && provider.local_capabilities == parsed.local_capabilities
            && provider.shared_image_text_space == parsed.shared_image_text_space
    });
    let provider = if unchanged {
        existing.ok_or_else(|| ApiError::new(ErrorCode::Internal, "provider disappeared"))?
    } else {
        let capabilities_json = serde_json::to_string(&parsed.capabilities)
            .map_err(|error| crate::storage::db::internal_error("capabilities encode", error))?;
        let local_capabilities_json =
            serde_json::to_string(&parsed.local_capabilities).map_err(|error| {
                crate::storage::db::internal_error("local capabilities encode", error)
            })?;
        crate::storage::db::map_db(
            "analysis provider upsert",
            tx.execute(
                "INSERT INTO analysis_providers(
                    provider_id, kind, endpoint, model, version, capabilities_json,
                    cost_cents_per_call, api_key_env, enabled, created_at, updated_at,
                    deployment, local_capabilities_json, shared_image_text_space
                 ) VALUES (?1, 'http_json', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11, ?12)
                 ON CONFLICT(provider_id) DO UPDATE SET
                    kind = 'http_json',
                    endpoint = excluded.endpoint,
                    model = excluded.model,
                    version = excluded.version,
                    capabilities_json = excluded.capabilities_json,
                    cost_cents_per_call = excluded.cost_cents_per_call,
                    api_key_env = excluded.api_key_env,
                    enabled = excluded.enabled,
                    updated_at = excluded.updated_at,
                    deployment = excluded.deployment,
                    local_capabilities_json = excluded.local_capabilities_json,
                    shared_image_text_space = excluded.shared_image_text_space",
                params![
                    parsed.provider_id,
                    parsed.endpoint,
                    parsed.model,
                    parsed.version,
                    capabilities_json,
                    parsed.cost_cents_per_call.min(i64::MAX as u64) as i64,
                    parsed.api_key_env,
                    if enabled { 1i64 } else { 0i64 },
                    now_text,
                    parsed.deployment.as_str(),
                    local_capabilities_json,
                    if parsed.shared_image_text_space {
                        1i64
                    } else {
                        0i64
                    },
                ],
            ),
        )?;
        let provider = load_provider(&tx, &parsed.provider_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "provider disappeared"))?;
        // Keep index heads referencing this provider synchronized with the
        // stored model/version and space identity.
        let mut synced_heads = Vec::new();
        for head in list_index_heads(&tx)? {
            if head.provider_id != provider.provider_id {
                continue;
            }
            let next_space = space_id_for_provider(head.task_kind, &provider);
            if head.model == provider.model
                && head.model_version == provider.version
                && head.space_id == next_space
            {
                continue;
            }
            let next_generation = head.generation.saturating_add(1);
            crate::storage::db::map_db(
                "analysis index head provider sync",
                tx.execute(
                    "UPDATE analysis_index_heads
                     SET model = ?1, model_version = ?2, space_id = ?3, generation = ?4,
                         switch_job_id = NULL
                     WHERE task_kind = ?5",
                    params![
                        provider.model,
                        provider.version,
                        next_space,
                        next_generation as i64,
                        head.task_kind.as_str(),
                    ],
                ),
            )?;
            crate::storage::store::insert_event(
                &tx,
                "analysis.index_head_changed",
                &now_text,
                &json!({
                    "action": "provider_sync",
                    "task_kind": head.task_kind,
                    "provider_id": provider.provider_id,
                    "model": provider.model,
                    "model_version": provider.version,
                    "generation": next_generation,
                    "previous_generation": head.generation,
                    "space_id": next_space,
                    "previous_space_id": head.space_id,
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            synced_heads.push(json!({
                "task_kind": head.task_kind,
                "generation": next_generation,
                "space_id": next_space,
            }));
        }
        let resource = format!("provider:{}", provider.provider_id);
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
                    "provider_id": provider.provider_id,
                    "kind": "http_json",
                    "endpoint": provider.endpoint,
                    "model": provider.model,
                    "version": provider.version,
                    "capabilities": provider.capabilities,
                    "cost_cents_per_call": provider.cost_cents_per_call,
                    "api_key_env": provider.api_key_env,
                    "enabled": provider.enabled,
                    "deployment": provider.deployment,
                    "local_capabilities": provider.local_capabilities,
                    "shared_image_text_space": provider.shared_image_text_space,
                    "synced_index_heads": synced_heads,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        provider
    };
    if !unchanged {
        crate::storage::store::set_setting(&tx, "search_documents_reconcile", "true")?;
        crate::storage::store::bump_index_generation(&tx)?;
    }
    let result = SetAnalysisProviderResult {
        provider: provider.info(),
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
    if !unchanged {
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if !unchanged {
        mark_analysis_dirty();
        crate::process::fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

pub(crate) fn provider_list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    crate::process::params::check_known_keys(values, &[], "provider list params")
        .and_then(|_| {
            let _: shiori_api::EmptyParams = crate::process::params::deserialize(values)?;
            let conn = state.db.lock();
            let providers: Vec<AnalysisProviderInfo> = list_providers(&conn)?
                .iter()
                .map(ProviderRow::info)
                .collect();
            serde_json::to_value(ListAnalysisProvidersResult { providers })
                .map_err(|error| crate::storage::db::internal_error("result encode", error))
        })
        .map_or_else(|error| (Err(error), false), |value| (Ok(value), false))
}

pub(crate) fn provider_remove(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match provider_remove_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn provider_remove_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.analysis.provider.remove";
    crate::process::params::check_known_keys(values, &["provider_id"], "provider remove params")?;
    let parsed: RemoveAnalysisProviderParams = crate::process::params::deserialize(values)?;
    validate_provider_id(&parsed.provider_id)?;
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
    let changed = crate::storage::db::map_db(
        "analysis provider delete",
        tx.execute(
            "DELETE FROM analysis_providers WHERE provider_id = ?1",
            params![parsed.provider_id],
        ),
    )?;
    if changed == 0 {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let resource = format!("provider:{}", parsed.provider_id);
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({ "provider_id": parsed.provider_id }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::set_setting(&tx, "search_documents_reconcile", "true")?;
    crate::storage::store::bump_index_generation(&tx)?;
    let result = RemoveAnalysisProviderResult {
        provider_id: parsed.provider_id.clone(),
        removed: true,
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
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    mark_analysis_dirty();
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

// ---------------------------------------------------------------------------
// Settings and policies
// ---------------------------------------------------------------------------
pub(crate) fn load_settings(conn: &Connection) -> Result<AnalysisSettings, ApiError> {
    let row: Option<(String, i64, i64)> = crate::storage::db::map_db(
        "analysis settings read",
        conn.query_row(
            "SELECT timezone, daily_budget_cents, max_concurrency
             FROM analysis_settings WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional(),
    )?;
    match row {
        Some((timezone, budget, concurrency)) => Ok(AnalysisSettings {
            timezone,
            daily_budget_cents: budget.max(0) as u64,
            max_concurrency: concurrency.max(1) as u32,
        }),
        None => Ok(AnalysisSettings::default()),
    }
}

pub(crate) fn settings_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(values, &[], "settings get params")?;
        let _: shiori_api::EmptyParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        let settings = load_settings(&conn)?;
        serde_json::to_value(settings)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn settings_set(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match settings_set_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn settings_set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.analysis.settings.set";
    crate::process::params::check_known_keys(
        values,
        &["timezone", "daily_budget_cents", "max_concurrency"],
        "settings set params",
    )?;
    let parsed: SetAnalysisSettingsParams = crate::process::params::deserialize(values)?;
    if let Some(timezone) = &parsed.timezone {
        parse_timezone_offset(timezone)?;
    }
    if let Some(concurrency) = parsed.max_concurrency
        && concurrency == 0
    {
        return Err(invalid(
            "max_concurrency",
            "out_of_range",
            "max_concurrency must be at least 1",
        ));
    }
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
    let current = load_settings(&tx)?;
    let next = AnalysisSettings {
        timezone: parsed.timezone.unwrap_or(current.timezone),
        daily_budget_cents: parsed
            .daily_budget_cents
            .unwrap_or(current.daily_budget_cents),
        max_concurrency: parsed.max_concurrency.unwrap_or(current.max_concurrency),
    };
    crate::storage::db::map_db(
        "analysis settings update",
        tx.execute(
            "INSERT INTO analysis_settings(id, timezone, daily_budget_cents, max_concurrency, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                timezone = excluded.timezone,
                daily_budget_cents = excluded.daily_budget_cents,
                max_concurrency = excluded.max_concurrency,
                updated_at = excluded.updated_at",
            params![
                next.timezone,
                next.daily_budget_cents.min(i64::MAX as u64) as i64,
                next.max_concurrency as i64,
                now_text,
            ],
        ),
    )?;
    let resource = "analysis:settings";
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(resource),
            "ok",
            None,
            json!({
                "timezone": next.timezone,
                "daily_budget_cents": next.daily_budget_cents,
                "max_concurrency": next.max_concurrency,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let value = serde_json::to_value(&next)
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
    mark_analysis_dirty();
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}
