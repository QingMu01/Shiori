//! Model provider configuration, derived semantic/vector storage, analysis
//! batches, coverage and the background scheduling engine (contract §7.6,
//! §8.20–§8.23).

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Map, Value, json};
use shiori_api::{
    AnalysisBatchCounts, AnalysisBatchExcluded, AnalysisBatchJobResult, AnalysisBatchParams,
    AnalysisBatchPreviewResult, AnalysisBatchSubmitResult, AnalysisBatchUnitOutcome,
    AnalysisCoverageParams, AnalysisCoverageResult, AnalysisPolicy, AnalysisPolicyListResult,
    AnalysisProviderInfo, AnalysisProviderKind, AnalysisSettings, AnalysisTaskCoverage,
    AnalysisTrigger, AnalysisUnitError, AnalysisUsageEntry, AnalysisUsageParams,
    AnalysisUsageResult, AnalysisWindow, ApiError, CoverageFraction, ErrorCode, FileRole,
    GetAnalysisPolicyParams, IDEMPOTENCY_RETENTION_SECONDS, JobKind, JobOwnerKind, JobResult,
    JobStatus, ListAnalysisProvidersResult, OcrPartialSequence, PreviewBackground, PreviewKind,
    Rect, RemoveAnalysisProviderParams, RemoveAnalysisProviderResult, SemanticCoverageInterval,
    SemanticPartialSequence, SetAnalysisProviderParams, SetAnalysisProviderResult,
    SetAnalysisSettingsParams, SuggestionCoverage, TaskKind, VisualPartialSequence,
};

use crate::assets::{self, AssetRow, VersionRow};
use crate::auth::sha256_hex;
use crate::db;
use crate::derived;
use crate::dispatch::AuthContext;
use crate::fault;
use crate::jobs::{self, JobItemInput, NewJob};
use crate::params;
use crate::preview::{self, PreviewInput, SelectedFrame};
use crate::processor::{self, FrameLayoutInput, LayoutRequest};
use crate::state::CoreState;
use crate::store;
use crate::time::{now_epoch, now_rfc3339};

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_EMBEDDING_DIMENSIONS: usize = 8192;
const MAX_OCR_REGIONS: usize = 256;
const MAX_OCR_TEXT_CHARS: usize = 1024;
const MAX_OCR_TOTAL_CHARS: usize = 65536;
const MAX_SEMANTIC_SEGMENT_FRAMES: usize = 64;
const MAX_SEMANTIC_REPRESENTATIVE_FRAMES: usize = 16;
const MAX_AGGREGATED_LIST_ITEMS: usize = 128;
const MAX_AGGREGATED_STAGES: usize = 64;
const MAX_AGGREGATED_SUMMARY_CHARS: usize = 16_384;
const MAX_AGGREGATED_DESCRIPTION_CHARS: usize = 65_536;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const JOB_RESULT_MAX_ITEMS: usize = 200;
const PROVIDER_CALL_COMMAND: &str = "analysis.provider.call";

static ANALYSIS_DIRTY: AtomicBool = AtomicBool::new(true);

/// Marks queued/scheduled analysis work as needing a refresh pass.
pub(crate) fn mark_analysis_dirty() {
    ANALYSIS_DIRTY.store(true, Ordering::SeqCst);
}

fn take_analysis_dirty() -> bool {
    ANALYSIS_DIRTY.swap(false, Ordering::SeqCst)
}

fn http_timeout() -> Duration {
    fault::http_timeout_override().unwrap_or(HTTP_TIMEOUT)
}

fn unit_error(reason: &str, message: impl Into<String>) -> AnalysisUnitError {
    AnalysisUnitError {
        reason: reason.to_string(),
        message: message.into(),
        http_status: None,
    }
}

fn unit_error_with_status(
    reason: &str,
    message: impl Into<String>,
    status: u16,
) -> AnalysisUnitError {
    AnalysisUnitError {
        reason: reason.to_string(),
        message: message.into(),
        http_status: Some(status),
    }
}

fn unit_error_json(error: &AnalysisUnitError) -> String {
    serde_json::to_string(error).unwrap_or_else(|_| format!("{{\"reason\":\"{}\"}}", error.reason))
}

fn decode_unit_error(raw: Option<&str>) -> Option<AnalysisUnitError> {
    let text = raw?;
    serde_json::from_str::<AnalysisUnitError>(text).ok()
}

fn invalid(field: &str, reason: &str, message: impl Into<String>) -> ApiError {
    params::invalid_params(message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

// ---------------------------------------------------------------------------
// Timezone and local time helpers
// ---------------------------------------------------------------------------

pub(crate) fn parse_timezone_offset(value: &str) -> Result<i32, ApiError> {
    if value == "UTC" || value == "Z" {
        return Ok(0);
    }
    let bytes = value.as_bytes();
    if bytes.len() != 6 {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone must be UTC, Z or ±HH:MM",
        ));
    }
    let sign = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => {
            return Err(invalid(
                "timezone",
                "invalid_timezone",
                "timezone must be UTC, Z or ±HH:MM",
            ));
        }
    };
    if bytes[3] != b':' {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone must be UTC, Z or ±HH:MM",
        ));
    }
    let hours_text = &value[1..3];
    let minutes_text = &value[4..6];
    if !hours_text.bytes().all(|b| b.is_ascii_digit())
        || !minutes_text.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone must be UTC, Z or ±HH:MM",
        ));
    }
    let hours: i32 = hours_text.parse().unwrap_or(99);
    let minutes: i32 = minutes_text.parse().unwrap_or(99);
    if hours > 23 || minutes > 59 {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone must be UTC, Z or ±HH:MM",
        ));
    }
    let total = sign * (hours * 60 + minutes);
    if !(-720..=840).contains(&total) {
        return Err(invalid(
            "timezone",
            "invalid_timezone",
            "timezone offset must be between -12:00 and +14:00",
        ));
    }
    Ok(total)
}

pub(crate) fn local_date_and_minutes(epoch: i64, offset_minutes: i32) -> (String, u32) {
    let utc = chrono::DateTime::<chrono::Utc>::from_timestamp(epoch, 0)
        .unwrap_or_else(|| chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0).unwrap());
    let local = utc + chrono::Duration::minutes(offset_minutes as i64);
    let date = local.format("%Y-%m-%d").to_string();
    use chrono::Timelike;
    let minutes = local.hour() * 60 + local.minute();
    (date, minutes)
}

fn parse_local_hhmm(value: &str) -> Option<u32> {
    let bytes = value.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !value[0..2].bytes().all(|b| b.is_ascii_digit())
        || !value[3..5].bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hours: u32 = value[0..2].parse().ok()?;
    let minutes: u32 = value[3..5].parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(hours * 60 + minutes)
}

fn validate_windows(windows: &[AnalysisWindow]) -> Result<Vec<(u32, u32)>, ApiError> {
    if windows.is_empty() {
        return Err(invalid(
            "windows",
            "windows_required",
            "scheduled policies require a non-empty windows list",
        ));
    }
    let mut parsed = Vec::with_capacity(windows.len());
    for window in windows {
        let Some(start) = parse_local_hhmm(&window.start_local) else {
            return Err(invalid(
                "windows",
                "invalid_window",
                "window times must use HH:MM",
            ));
        };
        let Some(end) = parse_local_hhmm(&window.end_local) else {
            return Err(invalid(
                "windows",
                "invalid_window",
                "window times must use HH:MM",
            ));
        };
        if start >= end {
            return Err(invalid(
                "windows",
                "invalid_window",
                "window start_local must be before end_local",
            ));
        }
        parsed.push((start, end));
    }
    Ok(parsed)
}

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
        }
    }

    fn supports(&self, task: TaskKind) -> bool {
        self.capabilities.contains(&task)
    }
}

fn parse_capabilities(raw: &str) -> Vec<TaskKind> {
    serde_json::from_str::<Vec<TaskKind>>(raw).unwrap_or_default()
}

fn load_provider(conn: &Connection, provider_id: &str) -> Result<Option<ProviderRow>, ApiError> {
    db::map_db(
        "analysis provider lookup",
        conn.query_row(
            "SELECT provider_id, endpoint, model, version, capabilities_json,
                    cost_cents_per_call, api_key_env, enabled, updated_at
             FROM analysis_providers WHERE provider_id = ?1",
            params![provider_id],
            |row| {
                let capabilities_json: String = row.get(4)?;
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
                })
            },
        )
        .optional(),
    )
}

fn list_providers(conn: &Connection) -> Result<Vec<ProviderRow>, ApiError> {
    let mut statement = db::map_db(
        "analysis providers prepare",
        conn.prepare(
            "SELECT provider_id, endpoint, model, version, capabilities_json,
                    cost_cents_per_call, api_key_env, enabled, updated_at
             FROM analysis_providers ORDER BY provider_id ASC",
        ),
    )?;
    let rows = statement
        .query_map([], |row| {
            let capabilities_json: String = row.get(4)?;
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
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("analysis providers query", rows)
}

fn validate_provider_id(value: &str) -> Result<(), ApiError> {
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
    params::check_known_keys(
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
        ],
        "provider set params",
    )?;
    let parsed: SetAnalysisProviderParams = params::deserialize(values)?;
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
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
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
    });
    let provider = if unchanged {
        existing.ok_or_else(|| ApiError::new(ErrorCode::Internal, "provider disappeared"))?
    } else {
        let capabilities_json = serde_json::to_string(&parsed.capabilities)
            .map_err(|error| db::internal_error("capabilities encode", error))?;
        db::map_db(
            "analysis provider upsert",
            tx.execute(
                "INSERT INTO analysis_providers(
                    provider_id, kind, endpoint, model, version, capabilities_json,
                    cost_cents_per_call, api_key_env, enabled, created_at, updated_at
                 ) VALUES (?1, 'http_json', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                 ON CONFLICT(provider_id) DO UPDATE SET
                    kind = 'http_json',
                    endpoint = excluded.endpoint,
                    model = excluded.model,
                    version = excluded.version,
                    capabilities_json = excluded.capabilities_json,
                    cost_cents_per_call = excluded.cost_cents_per_call,
                    api_key_env = excluded.api_key_env,
                    enabled = excluded.enabled,
                    updated_at = excluded.updated_at",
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
                ],
            ),
        )?;
        let provider = load_provider(&tx, &parsed.provider_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "provider disappeared"))?;
        let resource = format!("provider:{}", provider.provider_id);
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
                    "provider_id": provider.provider_id,
                    "kind": "http_json",
                    "endpoint": provider.endpoint,
                    "model": provider.model,
                    "version": provider.version,
                    "capabilities": provider.capabilities,
                    "cost_cents_per_call": provider.cost_cents_per_call,
                    "api_key_env": provider.api_key_env,
                    "enabled": provider.enabled,
                }),
            ),
        )
        .map_err(|error| db::internal_error("audit insert", error))?;
        provider
    };
    if !unchanged {
        store::set_setting(&tx, "search_documents_reconcile", "true")?;
        store::bump_index_generation(&tx)?;
    }
    let result = SetAnalysisProviderResult {
        provider: provider.info(),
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
    if !unchanged {
        fault::trigger("tx.after_authority_writes_before_commit");
    }
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if !unchanged {
        mark_analysis_dirty();
        fault::trigger("response.after_commit_before_send");
    }
    Ok(value)
}

pub(crate) fn provider_list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    params::check_known_keys(values, &[], "provider list params")
        .and_then(|_| {
            let _: shiori_api::EmptyParams = params::deserialize(values)?;
            let conn = state.db.lock();
            let providers: Vec<AnalysisProviderInfo> = list_providers(&conn)?
                .iter()
                .map(ProviderRow::info)
                .collect();
            serde_json::to_value(ListAnalysisProvidersResult { providers })
                .map_err(|error| db::internal_error("result encode", error))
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
    params::check_known_keys(values, &["provider_id"], "provider remove params")?;
    let parsed: RemoveAnalysisProviderParams = params::deserialize(values)?;
    validate_provider_id(&parsed.provider_id)?;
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
    let changed = db::map_db(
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
    store::insert_audit(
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
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::set_setting(&tx, "search_documents_reconcile", "true")?;
    store::bump_index_generation(&tx)?;
    let result = RemoveAnalysisProviderResult {
        provider_id: parsed.provider_id.clone(),
        removed: true,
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
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    mark_analysis_dirty();
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

// ---------------------------------------------------------------------------
// Settings and policies
// ---------------------------------------------------------------------------

pub(crate) fn load_settings(conn: &Connection) -> Result<AnalysisSettings, ApiError> {
    let row: Option<(String, i64, i64)> = db::map_db(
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
        params::check_known_keys(values, &[], "settings get params")?;
        let _: shiori_api::EmptyParams = params::deserialize(values)?;
        let conn = state.db.lock();
        let settings = load_settings(&conn)?;
        serde_json::to_value(settings).map_err(|error| db::internal_error("result encode", error))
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
    params::check_known_keys(
        values,
        &["timezone", "daily_budget_cents", "max_concurrency"],
        "settings set params",
    )?;
    let parsed: SetAnalysisSettingsParams = params::deserialize(values)?;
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
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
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
    db::map_db(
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
    store::insert_audit(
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
    .map_err(|error| db::internal_error("audit insert", error))?;
    let value =
        serde_json::to_value(&next).map_err(|error| db::internal_error("result encode", error))?;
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
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    mark_analysis_dirty();
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

#[derive(Debug, Clone)]
pub(crate) struct PolicyRow {
    pub task_kind: TaskKind,
    pub enabled: bool,
    pub trigger: AnalysisTrigger,
    pub windows: Option<Vec<AnalysisWindow>>,
    pub provider_id: Option<String>,
    pub outbound_authorized: bool,
}

impl PolicyRow {
    fn to_api(&self) -> AnalysisPolicy {
        AnalysisPolicy {
            task_kind: self.task_kind,
            enabled: self.enabled,
            trigger: self.trigger,
            windows: self.windows.clone(),
            provider_id: self.provider_id.clone(),
            outbound_authorized: self.outbound_authorized,
        }
    }
}

fn trigger_as_str(trigger: AnalysisTrigger) -> &'static str {
    match trigger {
        AnalysisTrigger::Auto => "auto",
        AnalysisTrigger::Manual => "manual",
        AnalysisTrigger::Scheduled => "scheduled",
    }
}

fn parse_trigger(value: &str) -> Option<AnalysisTrigger> {
    match value {
        "auto" => Some(AnalysisTrigger::Auto),
        "manual" => Some(AnalysisTrigger::Manual),
        "scheduled" => Some(AnalysisTrigger::Scheduled),
        _ => None,
    }
}

pub(crate) fn task_kind_order() -> [TaskKind; 4] {
    [
        TaskKind::SemanticAnalysis,
        TaskKind::TextEmbedding,
        TaskKind::VisualEmbedding,
        TaskKind::Ocr,
    ]
}

fn parse_task_kind(value: &str) -> Option<TaskKind> {
    match value {
        "semantic_analysis" => Some(TaskKind::SemanticAnalysis),
        "text_embedding" => Some(TaskKind::TextEmbedding),
        "visual_embedding" => Some(TaskKind::VisualEmbedding),
        "ocr" => Some(TaskKind::Ocr),
        _ => None,
    }
}

fn parse_usage_task_kind(value: &str) -> Option<TaskKind> {
    if let Some(kind) = parse_task_kind(value) {
        return Some(kind);
    }
    Some(match value {
        "query_embedding" => TaskKind::QueryEmbedding,
        "multimodal_rerank" => TaskKind::MultimodalRerank,
        _ => TaskKind::Unknown,
    })
}

fn is_configurable_task(task: TaskKind) -> bool {
    matches!(
        task,
        TaskKind::SemanticAnalysis
            | TaskKind::TextEmbedding
            | TaskKind::VisualEmbedding
            | TaskKind::Ocr
    )
}

fn default_policy_rows() -> Vec<PolicyRow> {
    vec![
        PolicyRow {
            task_kind: TaskKind::SemanticAnalysis,
            enabled: true,
            trigger: AnalysisTrigger::Manual,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
        PolicyRow {
            task_kind: TaskKind::TextEmbedding,
            enabled: false,
            trigger: AnalysisTrigger::Auto,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
        PolicyRow {
            task_kind: TaskKind::VisualEmbedding,
            enabled: false,
            trigger: AnalysisTrigger::Auto,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
        PolicyRow {
            task_kind: TaskKind::Ocr,
            enabled: false,
            trigger: AnalysisTrigger::Manual,
            windows: None,
            provider_id: None,
            outbound_authorized: false,
        },
    ]
}

pub(crate) fn load_policy(conn: &Connection, task_kind: TaskKind) -> Result<PolicyRow, ApiError> {
    type PolicyDbRow = (i64, String, Option<String>, Option<String>, i64);
    let row: Option<PolicyDbRow> = db::map_db(
        "analysis policy lookup",
        conn.query_row(
            "SELECT enabled, trigger, windows_json, provider_id, outbound_authorized
             FROM analysis_policies WHERE task_kind = ?1",
            params![task_kind.as_str()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((enabled, trigger_text, windows_json, provider_id, outbound)) = row else {
        return default_policy_rows()
            .into_iter()
            .find(|policy| policy.task_kind == task_kind)
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "missing default policy"));
    };
    let trigger = parse_trigger(&trigger_text)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "invalid policy trigger"))?;
    let windows = match windows_json {
        Some(text) => Some(
            serde_json::from_str::<Vec<AnalysisWindow>>(&text)
                .map_err(|error| db::internal_error("policy windows decode", error))?,
        ),
        None => None,
    };
    Ok(PolicyRow {
        task_kind,
        enabled: enabled != 0,
        trigger,
        windows,
        provider_id,
        outbound_authorized: outbound != 0,
    })
}

pub(crate) fn load_all_policies(conn: &Connection) -> Result<Vec<PolicyRow>, ApiError> {
    let mut result = Vec::with_capacity(4);
    for task in task_kind_order() {
        result.push(load_policy(conn, task)?);
    }
    Ok(result)
}

pub(crate) fn policy_get(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(values, &["task_kind"], "policy get params")?;
        let parsed: GetAnalysisPolicyParams = params::deserialize(values)?;
        if !is_configurable_task(parsed.task_kind) {
            return Err(invalid(
                "task_kind",
                "invalid_value",
                "task_kind must be semantic_analysis, text_embedding, visual_embedding or ocr",
            ));
        }
        let conn = state.db.lock();
        let policy = load_policy(&conn, parsed.task_kind)?;
        serde_json::to_value(policy.to_api())
            .map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn policy_list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(values, &[], "policy list params")?;
        let _: shiori_api::EmptyParams = params::deserialize(values)?;
        let conn = state.db.lock();
        let policies: Vec<AnalysisPolicy> = load_all_policies(&conn)?
            .iter()
            .map(PolicyRow::to_api)
            .collect();
        serde_json::to_value(AnalysisPolicyListResult { policies })
            .map_err(|error| db::internal_error("result encode", error))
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

fn policy_set_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.analysis.policy.set";
    params::check_known_keys(
        values,
        &[
            "task_kind",
            "enabled",
            "trigger",
            "windows",
            "provider_id",
            "outbound_authorized",
        ],
        "policy set params",
    )?;
    let parsed: AnalysisPolicy = params::deserialize(values)?;
    if !is_configurable_task(parsed.task_kind) {
        return Err(invalid(
            "task_kind",
            "invalid_value",
            "task_kind must be semantic_analysis, text_embedding, visual_embedding or ocr",
        ));
    }
    if parsed.trigger == AnalysisTrigger::Scheduled {
        let Some(windows) = &parsed.windows else {
            return Err(invalid(
                "windows",
                "windows_required",
                "scheduled policies require a non-empty windows list",
            ));
        };
        validate_windows(windows)?;
    } else if let Some(windows) = &parsed.windows
        && !windows.is_empty()
    {
        return Err(invalid(
            "windows",
            "windows_not_allowed",
            "windows are only allowed for scheduled policies",
        ));
    }
    if let Some(provider_id) = &parsed.provider_id {
        validate_provider_id(provider_id)?;
    }
    let windows_json = match &parsed.windows {
        Some(windows) if parsed.trigger == AnalysisTrigger::Scheduled => Some(
            serde_json::to_string(windows)
                .map_err(|error| db::internal_error("windows encode", error))?,
        ),
        _ => None,
    };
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
    db::map_db(
        "analysis policy upsert",
        tx.execute(
            "INSERT INTO analysis_policies(
                task_kind, enabled, trigger, windows_json, provider_id,
                outbound_authorized, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(task_kind) DO UPDATE SET
                enabled = excluded.enabled,
                trigger = excluded.trigger,
                windows_json = excluded.windows_json,
                provider_id = excluded.provider_id,
                outbound_authorized = excluded.outbound_authorized,
                updated_at = excluded.updated_at",
            params![
                parsed.task_kind.as_str(),
                if parsed.enabled { 1i64 } else { 0i64 },
                trigger_as_str(parsed.trigger),
                windows_json,
                parsed.provider_id,
                if parsed.outbound_authorized {
                    1i64
                } else {
                    0i64
                },
                now_text,
            ],
        ),
    )?;
    let stored = load_policy(&tx, parsed.task_kind)?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (_, local_minutes) = local_date_and_minutes(now, offset);
    reschedule_queued_units_tx(&tx, &stored, local_minutes, &now_text)?;
    let resource = format!("policy:{}", parsed.task_kind.as_str());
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
                "task_kind": parsed.task_kind,
                "enabled": parsed.enabled,
                "trigger": parsed.trigger,
                "windows": parsed.windows,
                "provider_id": parsed.provider_id,
                "outbound_authorized": parsed.outbound_authorized,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::set_setting(&tx, "search_documents_reconcile", "true")?;
    store::bump_index_generation(&tx)?;
    let value = serde_json::to_value(stored.to_api())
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
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    mark_analysis_dirty();
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

// ---------------------------------------------------------------------------
// Unit inputs, digests and result reuse
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderState {
    Ready,
    Missing,
    Disabled,
}

#[derive(Debug, Clone)]
pub(crate) struct EffectiveProvider {
    state: ProviderState,
    provider: Option<ProviderRow>,
}

impl EffectiveProvider {
    fn provider(&self) -> Option<&ProviderRow> {
        self.provider.as_ref()
    }

    fn identity(&self) -> (String, String, String) {
        match &self.provider {
            Some(provider) => (
                provider.provider_id.clone(),
                provider.model.clone(),
                provider.version.clone(),
            ),
            None => (String::new(), String::new(), String::new()),
        }
    }
}

pub(crate) fn resolve_effective_provider(
    conn: &Connection,
    task: TaskKind,
) -> Result<EffectiveProvider, ApiError> {
    let policy = load_policy(conn, task)?;
    if let Some(provider_id) = &policy.provider_id {
        let Some(provider) = load_provider(conn, provider_id)? else {
            return Ok(EffectiveProvider {
                state: ProviderState::Missing,
                provider: None,
            });
        };
        if !provider.enabled || !provider.supports(task) {
            return Ok(EffectiveProvider {
                state: ProviderState::Disabled,
                provider: None,
            });
        }
        return Ok(EffectiveProvider {
            state: ProviderState::Ready,
            provider: Some(provider),
        });
    }
    let providers = list_providers(conn)?;
    let mut with_capability = providers.into_iter().filter(|p| p.supports(task));
    let first = with_capability.next();
    let Some(first) = first else {
        return Ok(EffectiveProvider {
            state: ProviderState::Missing,
            provider: None,
        });
    };
    if first.enabled {
        return Ok(EffectiveProvider {
            state: ProviderState::Ready,
            provider: Some(first),
        });
    }
    if let Some(enabled) = with_capability.find(|p| p.enabled) {
        return Ok(EffectiveProvider {
            state: ProviderState::Ready,
            provider: Some(enabled),
        });
    }
    Ok(EffectiveProvider {
        state: ProviderState::Disabled,
        provider: None,
    })
}

fn serialize_value<T: Serialize>(value: &T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(|error| db::internal_error("encode", error))
}

pub(crate) fn semantic_digest(version: &VersionRow) -> Result<String, ApiError> {
    let mut refs = Vec::with_capacity(version.file_refs.len());
    for file_ref in &version.file_refs {
        let facts = preview::file_ref_facts(version, file_ref).unwrap_or(&version.technical_facts);
        refs.push(json!({
            "role": crate::assets::role_as_str(file_ref.role),
            "blob_sha256": file_ref.blob_sha256,
            "size_bytes": file_ref.size_bytes,
            "width": facts.source_width,
            "height": facts.source_height,
        }));
    }
    let asset_class = match version.frame_map.mode {
        shiori_api::FrameStructureMode::Single => "static_image",
        _ => "frame_sequence",
    };
    let payload = json!({
        "asset_class": asset_class,
        "file_refs": refs,
        "frame_map": serialize_value(&version.frame_map)?,
        "sequences": serialize_value(&version.sequences)?,
        "default_sequence": version.default_sequence,
    });
    Ok(sha256_hex(store::canonical_json(&payload)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SemanticSegmentKind {
    All,
    Representative,
    Range,
}

impl SemanticSegmentKind {
    fn as_str(self) -> &'static str {
        match self {
            SemanticSegmentKind::All => "all",
            SemanticSegmentKind::Representative => "representative",
            SemanticSegmentKind::Range => "range",
        }
    }
}

#[derive(Debug, Clone)]
struct SemanticSegment {
    key: String,
    index: u32,
    count: u32,
    kind: SemanticSegmentKind,
    frames: Vec<SelectedFrame>,
    target_indices: Vec<u32>,
    preview_kind: PreviewKind,
    columns: u32,
    input_digest: String,
}

#[derive(Debug, Clone)]
struct SemanticPlan {
    base_digest: String,
    target_frame_keys: Vec<String>,
    sequence: Option<preview::SequenceContext>,
    manifest_sequence: Option<String>,
    segments: Vec<SemanticSegment>,
}

fn preview_layout_for(
    params: processor::LayoutParams,
    kind: PreviewKind,
    columns: u32,
    frames: &[SelectedFrame],
) -> Option<(u32, u32)> {
    if frames.is_empty() || columns == 0 {
        return None;
    }
    let request = LayoutRequest {
        kind,
        background: PreviewBackground::Checkerboard,
        columns,
        frames: frames
            .iter()
            .map(|frame| FrameLayoutInput {
                frame_key: frame.frame_key.clone(),
                empty: frame.empty,
                source_rect: frame.source_rect,
                display_size: frame.display_size(),
            })
            .collect(),
    };
    processor::compute_layout(params, &request)
        .ok()
        .map(|layout| (layout.width, layout.height))
}

fn contact_sheet_columns(params: processor::LayoutParams, frames: &[SelectedFrame]) -> Option<u32> {
    if frames.is_empty() {
        return None;
    }
    let max_columns = frames.len().min(16) as u32;
    let mut best: Option<(u32, u32, u64, u32)> = None;
    for columns in 1..=max_columns {
        if let Some((width, height)) =
            preview_layout_for(params, PreviewKind::ContactSheet, columns, frames)
        {
            let key = (
                width.max(height),
                width,
                (width as u64) * (height as u64),
                columns,
            );
            if best.is_none_or(|current| key < current) {
                best = Some(key);
            }
        }
    }
    best.map(|(_, _, _, columns)| columns)
}

fn max_contact_sheet_prefix(
    params: processor::LayoutParams,
    frames: &[SelectedFrame],
    max_len: usize,
) -> Option<(usize, u32)> {
    let limit = frames.len().min(max_len);
    if limit == 0 {
        return None;
    }
    let first_columns = contact_sheet_columns(params, &frames[..1])?;
    let mut low = 1usize;
    let mut high = limit;
    let mut best = (1usize, first_columns);
    while low <= high {
        let mid = (low + high) / 2;
        if let Some(columns) = contact_sheet_columns(params, &frames[..mid]) {
            best = (mid, columns);
            low = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            high = mid - 1;
        }
    }
    Some(best)
}

fn evenly_spaced_indices(total: usize, count: usize) -> Vec<u32> {
    if total == 0 || count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![0];
    }
    let mut indices = Vec::with_capacity(count);
    for i in 0..count {
        let index = (i * (total - 1)) / (count - 1);
        let index = index as u32;
        if indices.last().copied() != Some(index) {
            indices.push(index);
        }
    }
    indices
}

#[allow(clippy::too_many_arguments)]
fn semantic_segment_digest(
    semantic_digest_value: &str,
    index: u32,
    count: u32,
    kind: SemanticSegmentKind,
    preview_kind: PreviewKind,
    columns: u32,
    total_frames: usize,
    target_indices: &[u32],
    frame_keys: &[String],
) -> Result<String, ApiError> {
    let preview_kind_text = match preview_kind {
        PreviewKind::Filmstrip => "filmstrip",
        _ => "contact_sheet",
    };
    let payload = json!({
        "schema": "semantic-segment-v1",
        "semantic_input_digest": semantic_digest_value,
        "index": index,
        "count": count,
        "kind": kind.as_str(),
        "preview_kind": preview_kind_text,
        "columns": columns,
        "total_frames": total_frames,
        "frame_indices": target_indices,
        "frame_keys": frame_keys,
    });
    Ok(sha256_hex(store::canonical_json(&payload)))
}

fn semantic_plan(version: &VersionRow) -> Result<SemanticPlan, ApiError> {
    let semantic_digest_value = semantic_digest(version)?;
    let is_single = version.frame_map.mode == shiori_api::FrameStructureMode::Single;
    let (base_kind, base_columns) = if is_single {
        (PreviewKind::ContactSheet, Some(1))
    } else if !version.sequences.is_empty() {
        (PreviewKind::Filmstrip, None)
    } else {
        let slots = version.frame_map.frames.len().max(1) as u32;
        (PreviewKind::ContactSheet, Some(slots.clamp(1, 4)))
    };
    let selection = preview::select_frames(
        &version.frame_map,
        &version.sequences,
        version.default_sequence.as_deref(),
        base_kind,
        None,
        None,
        base_columns,
    )?;
    let mut seen = HashSet::new();
    let mut target_frames = Vec::new();
    for frame in selection.frames {
        if seen.insert(frame.frame_key.clone()) {
            target_frames.push(frame);
        }
    }
    let target_frame_keys: Vec<String> = target_frames
        .iter()
        .map(|frame| frame.frame_key.clone())
        .collect();
    let mut plan = SemanticPlan {
        base_digest: semantic_digest_value.clone(),
        target_frame_keys,
        sequence: selection.sequence,
        manifest_sequence: selection.manifest_sequence,
        segments: Vec::new(),
    };
    if target_frames.is_empty() {
        return Ok(plan);
    }
    let base_params = processor::selected_processor(base_kind)?
        .descriptor()
        .layout;
    let legacy_fits = target_frames.len() <= MAX_SEMANTIC_SEGMENT_FRAMES
        && preview_layout_for(base_params, base_kind, selection.columns, &target_frames).is_some();
    if legacy_fits || target_frames.len() == 1 {
        let target_indices: Vec<u32> = (0..target_frames.len() as u32).collect();
        let key = String::new();
        plan.segments.push(SemanticSegment {
            key,
            index: 0,
            count: 1,
            kind: SemanticSegmentKind::All,
            frames: target_frames,
            target_indices,
            preview_kind: base_kind,
            columns: selection.columns,
            input_digest: semantic_digest_value,
        });
        return Ok(plan);
    }

    let sheet_params = processor::selected_processor(PreviewKind::ContactSheet)?
        .descriptor()
        .layout;
    let total = target_frames.len();
    let max_representative = MAX_SEMANTIC_REPRESENTATIVE_FRAMES.min(total.saturating_sub(1));
    let mut representative: Option<(Vec<u32>, Vec<SelectedFrame>, u32)> = None;
    for count in (1..=max_representative).rev() {
        let indices = evenly_spaced_indices(total, count);
        let frames: Vec<SelectedFrame> = indices
            .iter()
            .map(|index| target_frames[*index as usize].clone())
            .collect();
        if let Some(columns) = contact_sheet_columns(sheet_params, &frames) {
            representative = Some((indices, frames, columns));
            break;
        }
    }
    let (rep_indices, rep_frames, rep_columns) =
        representative.unwrap_or_else(|| (vec![0u32], vec![target_frames[0].clone()], 1u32));
    let rep_set: HashSet<u32> = rep_indices.iter().copied().collect();
    let mut remaining: Vec<u32> = (0..total as u32)
        .filter(|index| !rep_set.contains(index))
        .collect();
    let mut raw_segments: Vec<(SemanticSegmentKind, Vec<u32>, Vec<SelectedFrame>, u32)> =
        Vec::new();
    raw_segments.push((
        SemanticSegmentKind::Representative,
        rep_indices,
        rep_frames,
        rep_columns,
    ));
    while !remaining.is_empty() {
        let frames_remaining: Vec<SelectedFrame> = remaining
            .iter()
            .map(|index| target_frames[*index as usize].clone())
            .collect();
        let (take, columns) = match max_contact_sheet_prefix(
            sheet_params,
            &frames_remaining,
            MAX_SEMANTIC_SEGMENT_FRAMES,
        ) {
            Some((take, columns)) => (take, columns),
            None => (1, 1),
        };
        let indices: Vec<u32> = remaining.drain(..take).collect();
        let frames: Vec<SelectedFrame> = indices
            .iter()
            .map(|index| target_frames[*index as usize].clone())
            .collect();
        raw_segments.push((SemanticSegmentKind::Range, indices, frames, columns));
    }
    let count = raw_segments.len() as u32;
    for (index, (kind, target_indices, frames, columns)) in raw_segments.into_iter().enumerate() {
        let index = index as u32;
        let frame_keys: Vec<String> = frames.iter().map(|frame| frame.frame_key.clone()).collect();
        let input_digest = semantic_segment_digest(
            &semantic_digest_value,
            index,
            count,
            kind,
            PreviewKind::ContactSheet,
            columns,
            total,
            &target_indices,
            &frame_keys,
        )?;
        plan.segments.push(SemanticSegment {
            key: format!("seg:{index:04}"),
            index,
            count,
            kind,
            frames,
            target_indices,
            preview_kind: PreviewKind::ContactSheet,
            columns,
            input_digest,
        });
    }
    Ok(plan)
}

fn semantic_segment_blocked(
    conn: &Connection,
    version: &VersionRow,
    plan: &SemanticPlan,
    frame_key: &str,
    provider_identity: &(String, String, String),
) -> Result<bool, ApiError> {
    let Some(position) = plan
        .segments
        .iter()
        .position(|segment| segment.key == frame_key)
    else {
        return Ok(false);
    };
    for earlier in &plan.segments[..position] {
        let exists: Option<i64> = db::map_db(
            "semantic earlier segment result lookup",
            conn.query_row(
                "SELECT 1 FROM analysis_results
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1 AND version_id = ?2
                   AND frame_key = ?3 AND input_digest = ?4
                   AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                 LIMIT 1",
                params![
                    version.asset_id,
                    version.version_id,
                    earlier.key,
                    earlier.input_digest,
                    provider_identity.0,
                    provider_identity.1,
                    provider_identity.2
                ],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if exists.is_some() {
            continue;
        }
        let status: Option<String> = db::map_db(
            "semantic earlier segment status lookup",
            conn.query_row(
                "SELECT status FROM analysis_units
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1
                   AND version_id = ?2 AND frame_key = ?3
                 ORDER BY unit_id DESC LIMIT 1",
                params![version.asset_id, version.version_id, earlier.key],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if matches!(status.as_deref(), Some("failed" | "unknown" | "skipped")) {
            continue;
        }
        return Ok(true);
    }
    Ok(false)
}

#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub(crate) struct OcrTextEntry {
    pub frame_key: String,
    pub region: Rect,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub(crate) struct OcrTextInputEntry {
    pub frame_key: String,
    pub region: Rect,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub(crate) struct TextInputData {
    title: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    category: Option<String>,
    series: Option<String>,
    applicable_scenes: Vec<String>,
    avoid_scenes: Vec<String>,
    notes: Option<String>,
    tags: Vec<String>,
    aliases: Vec<String>,
    semantic_summary: Option<String>,
    semantic_tags: Vec<String>,
    ocr: Vec<OcrTextInputEntry>,
}

impl TextInputData {
    fn digest(&self) -> Result<String, ApiError> {
        let value = serialize_value(self)?;
        Ok(sha256_hex(store::canonical_json(&value)))
    }

    fn render_text(&self) -> String {
        fn scalar(label: &str, value: &Option<String>) -> Option<String> {
            value
                .as_ref()
                .filter(|text| !text.trim().is_empty())
                .map(|text| format!("{label}: {text}"))
        }
        fn list(label: &str, values: &[String]) -> Option<String> {
            if values.is_empty() {
                None
            } else {
                Some(format!("{label}: {}", values.join(", ")))
            }
        }
        let mut lines = Vec::new();
        for (label, value) in [
            ("title", &self.title),
            ("summary", &self.summary),
            ("description", &self.description),
            ("category", &self.category),
            ("series", &self.series),
        ] {
            if let Some(line) = scalar(label, value) {
                lines.push(line);
            }
        }
        for (label, values) in [
            ("applicable_scenes", &self.applicable_scenes),
            ("avoid_scenes", &self.avoid_scenes),
            ("tags", &self.tags),
            ("aliases", &self.aliases),
            ("semantic_tags", &self.semantic_tags),
        ] {
            if let Some(line) = list(label, values) {
                lines.push(line);
            }
        }
        for (label, value) in [
            ("notes", &self.notes),
            ("semantic_summary", &self.semantic_summary),
        ] {
            if let Some(line) = scalar(label, value) {
                lines.push(line);
            }
        }
        for entry in &self.ocr {
            lines.push(format!(
                "ocr: {}@{},{},{},{} {}",
                entry.frame_key,
                entry.region.x,
                entry.region.y,
                entry.region.width,
                entry.region.height,
                entry.text
            ));
        }
        lines.join("\n")
    }
}

fn text_aliases(conn: &Connection, tags: &[String]) -> Result<Vec<String>, ApiError> {
    if tags.is_empty() {
        return Ok(Vec::new());
    }
    let mut statement = db::map_db(
        "controlled terms prepare",
        conn.prepare("SELECT canonical, aliases_json FROM controlled_terms ORDER BY canonical"),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("controlled terms query", rows)?;
    let lowered: Vec<String> = tags.iter().map(|tag| tag.trim().to_lowercase()).collect();
    let mut aliases = Vec::new();
    for (canonical, aliases_json) in rows {
        let list: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
        let canonical_lower = canonical.trim().to_lowercase();
        let matched = lowered.iter().any(|tag| {
            tag == &canonical_lower || list.iter().any(|alias| alias.trim().to_lowercase() == *tag)
        });
        if matched {
            for alias in list {
                let trimmed = alias.trim().to_string();
                if !trimmed.is_empty() && !aliases.contains(&trimmed) {
                    aliases.push(trimmed);
                }
            }
        }
    }
    Ok(aliases)
}

#[derive(Debug, Clone)]
pub(crate) struct SemanticEvidence {
    pub suggestion: Value,
    pub input_digest: String,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub coverage_complete: bool,
}

type SemanticStoredResult = Option<(Value, Vec<String>)>;

#[derive(Debug, Clone)]
struct SemanticCoverageSummary {
    applicable_frames: u64,
    segments_total: u64,
    segments_valid: u64,
    frames_seen: Vec<String>,
    intervals: Vec<SemanticCoverageInterval>,
    complete: bool,
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

fn coverage_intervals_for(
    target_keys: &[String],
    seen: &HashSet<String>,
) -> Vec<SemanticCoverageInterval> {
    let mut intervals = Vec::new();
    let mut start: Option<usize> = None;
    for (index, key) in target_keys.iter().enumerate() {
        let is_seen = seen.contains(key);
        match (start, is_seen) {
            (None, true) => start = Some(index),
            (Some(first), false) => {
                let last = index - 1;
                intervals.push(SemanticCoverageInterval {
                    start_index: first as u32,
                    end_index: last as u32,
                    start_frame_key: target_keys[first].clone(),
                    end_frame_key: target_keys[last].clone(),
                    frame_count: (last - first + 1) as u32,
                });
                start = None;
            }
            _ => {}
        }
    }
    if let Some(first) = start {
        let last = target_keys.len() - 1;
        intervals.push(SemanticCoverageInterval {
            start_index: first as u32,
            end_index: last as u32,
            start_frame_key: target_keys[first].clone(),
            end_frame_key: target_keys[last].clone(),
            frame_count: (last - first + 1) as u32,
        });
    }
    intervals
}

fn semantic_coverage_summary(
    plan: &SemanticPlan,
    results: &[SemanticStoredResult],
) -> SemanticCoverageSummary {
    let valid_segments = results.iter().filter(|entry| entry.is_some()).count() as u64;
    let mut seen_set = HashSet::new();
    for (_, frames_seen) in results.iter().flatten() {
        for key in frames_seen {
            seen_set.insert(key.clone());
        }
    }
    let frames_seen: Vec<String> = plan
        .target_frame_keys
        .iter()
        .filter(|key| seen_set.contains(key.as_str()))
        .cloned()
        .collect();
    let intervals = coverage_intervals_for(&plan.target_frame_keys, &seen_set);
    let complete = !plan.segments.is_empty()
        && valid_segments == plan.segments.len() as u64
        && frames_seen.len() == plan.target_frame_keys.len();
    SemanticCoverageSummary {
        applicable_frames: plan.target_frame_keys.len() as u64,
        segments_total: plan.segments.len() as u64,
        segments_valid: valid_segments,
        frames_seen,
        intervals,
        complete,
    }
}

fn load_semantic_segment_results(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
    plan: &SemanticPlan,
    provider_identity: &(String, String, String),
) -> Result<Vec<SemanticStoredResult>, ApiError> {
    let target_set: HashSet<&str> = plan.target_frame_keys.iter().map(String::as_str).collect();
    let mut results = Vec::with_capacity(plan.segments.len());
    for segment in &plan.segments {
        let raw: Option<String> = db::map_db(
            "semantic segment result lookup",
            conn.query_row(
                "SELECT result_json FROM analysis_results
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1 AND version_id = ?2
                   AND frame_key = ?3 AND input_digest = ?4
                   AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                 ORDER BY created_at DESC LIMIT 1",
                params![
                    asset_id,
                    version.version_id,
                    segment.key,
                    segment.input_digest,
                    provider_identity.0,
                    provider_identity.1,
                    provider_identity.2
                ],
                |row| row.get(0),
            )
            .optional(),
        )?;
        let Some(text) = raw else {
            results.push(None);
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            results.push(None);
            continue;
        };
        let frames_seen = match value.get("frames_seen").and_then(Value::as_array) {
            Some(items) => {
                let mut seen = HashSet::new();
                for item in items {
                    if let Some(key) = item.as_str()
                        && target_set.contains(key)
                    {
                        seen.insert(key.to_string());
                    }
                }
                plan.target_frame_keys
                    .iter()
                    .filter(|key| seen.contains(key.as_str()))
                    .cloned()
                    .collect()
            }
            None => segment
                .target_indices
                .iter()
                .filter_map(|index| plan.target_frame_keys.get(*index as usize).cloned())
                .collect(),
        };
        results.push(Some((value, frames_seen)));
    }
    Ok(results)
}

fn semantic_hint_key<'a>(
    hint: &Value,
    segment: &'a SemanticSegment,
    frames_seen: &[String],
) -> Option<&'a str> {
    // Labels restart at one on each sheet. An explicit frame key takes precedence.
    let frame = match hint {
        Value::String(text) => segment
            .frames
            .iter()
            .find(|frame| frame.frame_key == *text)
            .or_else(|| {
                segment
                    .frames
                    .get(text.parse::<usize>().ok()?.checked_sub(1)?)
            })?,
        Value::Number(number) => {
            let label = usize::try_from(number.as_u64()?).ok()?;
            segment.frames.get(label.checked_sub(1)?)?
        }
        _ => return None,
    };
    (!frame.empty && frames_seen.contains(&frame.frame_key)).then_some(frame.frame_key.as_str())
}

fn aggregate_semantic_results(
    plan: &SemanticPlan,
    results: &[SemanticStoredResult],
) -> Option<(Value, SemanticCoverageSummary)> {
    if results.iter().all(Option::is_none) {
        return None;
    }
    let summary = semantic_coverage_summary(plan, results);
    let mut summaries: Vec<String> = Vec::new();
    let mut descriptions: Vec<String> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut applicable_scenes: Vec<String> = Vec::new();
    let mut avoid_scenes: Vec<String> = Vec::new();
    let mut stages: Vec<Value> = Vec::new();
    let mut stage_keys: HashSet<String> = HashSet::new();
    let mut stage_hints = Map::new();
    let mut confidences: Vec<f64> = Vec::new();
    let push_unique = |list: &mut Vec<String>, seen: &mut HashSet<String>, value: &str| {
        if seen.insert(value.to_string()) && list.len() < MAX_AGGREGATED_LIST_ITEMS {
            list.push(value.to_string());
        }
    };
    let mut seen_tags: HashSet<String> = HashSet::new();
    let mut seen_applicable: HashSet<String> = HashSet::new();
    let mut seen_avoid: HashSet<String> = HashSet::new();
    let mut seen_summary: HashSet<String> = HashSet::new();
    let mut seen_description: HashSet<String> = HashSet::new();
    for (segment, result) in plan.segments.iter().zip(results) {
        let Some((value, frames_seen)) = result else {
            continue;
        };
        if let Some(text) = value.get("summary").and_then(Value::as_str) {
            push_unique(&mut summaries, &mut seen_summary, text);
        }
        if let Some(text) = value.get("description").and_then(Value::as_str) {
            push_unique(&mut descriptions, &mut seen_description, text);
        }
        for (field, list, seen) in [
            ("tags", &mut tags, &mut seen_tags),
            (
                "applicable_scenes",
                &mut applicable_scenes,
                &mut seen_applicable,
            ),
            ("avoid_scenes", &mut avoid_scenes, &mut seen_avoid),
        ] {
            if let Some(items) = value.get(field).and_then(Value::as_array) {
                for item in items {
                    if let Some(text) = item.as_str() {
                        push_unique(list, seen, text);
                    }
                }
            }
        }
        if let Some(hints) = value.get("stage_hints").and_then(Value::as_object) {
            for (key, hint) in hints {
                if !matches!(key.as_str(), "start_frame" | "peak_frame" | "fade_frame") {
                    continue;
                }
                if !stage_hints.contains_key(key)
                    && let Some(frame_key) = semantic_hint_key(hint, segment, frames_seen)
                {
                    stage_hints.insert(key.clone(), Value::String(frame_key.to_owned()));
                }
            }
        }
        if let Some(items) = value.get("stages").and_then(Value::as_array) {
            for item in items {
                if stages.len() >= MAX_AGGREGATED_STAGES {
                    break;
                }
                let canonical = store::canonical_json(item);
                if stage_keys.insert(canonical) {
                    stages.push(item.clone());
                }
            }
        }
        if let Some(confidence) = value.get("confidence").and_then(Value::as_f64)
            && confidence.is_finite()
            && (0.0..=1.0).contains(&confidence)
        {
            confidences.push(confidence);
        }
    }
    let summary_text = truncate_chars(&summaries.join("；"), MAX_AGGREGATED_SUMMARY_CHARS);
    let mut aggregate = Map::new();
    aggregate.insert("summary".to_string(), Value::String(summary_text));
    if !descriptions.is_empty() {
        aggregate.insert(
            "description".to_string(),
            Value::String(truncate_chars(
                &descriptions.join("\n"),
                MAX_AGGREGATED_DESCRIPTION_CHARS,
            )),
        );
    }
    aggregate.insert(
        "tags".to_string(),
        Value::Array(tags.into_iter().map(Value::String).collect()),
    );
    aggregate.insert(
        "applicable_scenes".to_string(),
        Value::Array(applicable_scenes.into_iter().map(Value::String).collect()),
    );
    aggregate.insert(
        "avoid_scenes".to_string(),
        Value::Array(avoid_scenes.into_iter().map(Value::String).collect()),
    );
    if !stage_hints.is_empty() {
        aggregate.insert("stage_hints".to_string(), Value::Object(stage_hints));
    }
    if !stages.is_empty() {
        aggregate.insert("stages".to_string(), Value::Array(stages));
    }
    if !confidences.is_empty() {
        let total: f64 = confidences.iter().sum();
        aggregate.insert(
            "confidence".to_string(),
            Value::from((total / confidences.len() as f64).clamp(0.0, 1.0)),
        );
    }
    aggregate.insert(
        "frames_seen".to_string(),
        Value::Array(
            summary
                .frames_seen
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    aggregate.insert(
        "coverage".to_string(),
        json!({
            "complete": summary.complete,
            "frames_seen": summary.frames_seen.clone(),
            "applicable_frames": summary.applicable_frames,
            "processed_frames": summary.frames_seen.len() as u64,
            "processed_segments": summary.segments_valid,
            "applicable_segments": summary.segments_total,
            "coverage_intervals": summary.intervals.clone(),
        }),
    );
    Some((Value::Object(aggregate), summary))
}

pub(crate) fn current_semantic_evidence(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
) -> Result<Option<SemanticEvidence>, ApiError> {
    let plan = semantic_plan(version)?;
    if plan.segments.is_empty() {
        return Ok(None);
    }
    let provider = resolve_effective_provider(conn, TaskKind::SemanticAnalysis)?;
    let Some(provider) = provider.provider() else {
        return Ok(None);
    };
    let identity = (
        provider.provider_id.clone(),
        provider.model.clone(),
        provider.version.clone(),
    );
    let results = load_semantic_segment_results(conn, asset_id, version, &plan, &identity)?;
    let Some((suggestion, summary)) = aggregate_semantic_results(&plan, &results) else {
        return Ok(None);
    };
    Ok(Some(SemanticEvidence {
        suggestion,
        input_digest: plan.base_digest,
        provider_id: provider.provider_id.clone(),
        model: provider.model.clone(),
        model_version: provider.version.clone(),
        coverage_complete: summary.complete,
    }))
}

fn semantic_asset_coverage(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
    provider: &ProviderRow,
) -> Result<Option<SemanticCoverageSummary>, ApiError> {
    let plan = semantic_plan(version)?;
    if plan.segments.is_empty() {
        return Ok(None);
    }
    let identity = (
        provider.provider_id.clone(),
        provider.model.clone(),
        provider.version.clone(),
    );
    let results = load_semantic_segment_results(conn, asset_id, version, &plan, &identity)?;
    Ok(Some(semantic_coverage_summary(&plan, &results)))
}

pub(crate) type ProviderIdentity = (String, String, String);

pub(crate) fn effective_provider_identity(
    conn: &Connection,
    task: TaskKind,
) -> Result<Option<ProviderIdentity>, ApiError> {
    let provider = resolve_effective_provider(conn, task)?;
    Ok(provider.provider().map(|row| {
        (
            row.provider_id.clone(),
            row.model.clone(),
            row.version.clone(),
        )
    }))
}

pub(crate) fn rerank_enabled(conn: &Connection) -> Result<bool, ApiError> {
    let visual = resolve_effective_provider(conn, TaskKind::VisualEmbedding)?;
    Ok(visual
        .provider()
        .is_some_and(|row| row.supports(TaskKind::MultimodalRerank)))
}

/// Returns the effective provider readiness for retrieval notes:
/// `"ready"`, `"missing"` or `"disabled"`.
pub(crate) fn embedding_provider_state(
    conn: &Connection,
    task: TaskKind,
) -> Result<&'static str, ApiError> {
    let provider = resolve_effective_provider(conn, task)?;
    Ok(match provider.state {
        ProviderState::Ready => "ready",
        ProviderState::Missing => "missing",
        ProviderState::Disabled => "disabled",
    })
}

fn load_semantic_suggestion(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    version: &VersionRow,
) -> Result<Option<Value>, ApiError> {
    let _ = version_id;
    Ok(current_semantic_evidence(conn, asset_id, version)?.map(|evidence| evidence.suggestion))
}

pub(crate) fn text_input_for(
    conn: &Connection,
    asset: &AssetRow,
    version: &VersionRow,
) -> Result<TextInputData, ApiError> {
    let metadata = &asset.metadata;
    let suggestion = load_semantic_suggestion(conn, &asset.asset_id, &version.version_id, version)?;
    let semantic_summary = suggestion
        .as_ref()
        .and_then(|value| value.get("summary"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let semantic_tags = suggestion
        .as_ref()
        .and_then(|value| value.get("tags"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let aliases = text_aliases(conn, &metadata.tags)?;
    let ocr = current_ocr_entries(conn, &asset.asset_id, version)?
        .into_iter()
        .map(|entry| OcrTextInputEntry {
            frame_key: entry.frame_key,
            region: entry.region,
            text: entry.text,
        })
        .collect();
    Ok(TextInputData {
        title: metadata.title.clone(),
        summary: metadata.summary.clone(),
        description: metadata.description.clone(),
        category: metadata.category.clone(),
        series: metadata.series.clone(),
        applicable_scenes: metadata.applicable_scenes.clone(),
        avoid_scenes: metadata.avoid_scenes.clone(),
        notes: metadata.notes.clone(),
        tags: metadata.tags.clone(),
        aliases,
        semantic_summary,
        semantic_tags,
        ocr,
    })
}

pub(crate) fn text_digest_for(
    conn: &Connection,
    asset: &AssetRow,
    version: &VersionRow,
) -> Result<String, ApiError> {
    text_input_for(conn, asset, version)?.digest()
}

fn frame_render_digest(
    version: &VersionRow,
    frame: &shiori_api::FrameView,
    provider_identity: &(String, String, String),
) -> Result<String, ApiError> {
    let file_ref = version
        .file_refs
        .iter()
        .find(|file| file.role == frame.source_file && file.ordinal == frame.source_file_ordinal)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "frame source file is missing"))?;
    let mut payload = json!({
        "renderer": { "id": "shiori-frame-preview", "version": "1" },
        "provider_id": provider_identity.0,
        "model": provider_identity.1,
        "model_version": provider_identity.2,
        "source_blob_sha256": file_ref.blob_sha256,
        "frame_key": frame.key,
        "rect": serialize_value(&frame.rect)?,
        "rotated": frame.rotated.unwrap_or(false),
        "trim": frame.trim.map(|rect| serialize_value(&rect)).transpose()?,
        "source_size": frame.source_size.map(|size| serialize_value(&size)).transpose()?,
        "pivot": frame.pivot.map(|pivot| serialize_value(&pivot)).transpose()?,
        "empty": frame.empty,
    });
    if let Some(object) = payload.as_object_mut() {
        if frame.source_file != FileRole::Primary {
            object.insert(
                "source_file".to_string(),
                json!(crate::assets::role_as_str(frame.source_file)),
            );
        }
        if frame.source_file_ordinal != 0 {
            object.insert(
                "source_file_ordinal".to_string(),
                json!(frame.source_file_ordinal),
            );
        }
    }
    Ok(sha256_hex(store::canonical_json(&payload)))
}

pub(crate) fn visual_digest_for(
    version: &VersionRow,
    frame: &shiori_api::FrameView,
    provider_identity: &(String, String, String),
) -> Result<String, ApiError> {
    frame_render_digest(version, frame, provider_identity)
}

pub(crate) fn ocr_digest_for(
    version: &VersionRow,
    frame: &shiori_api::FrameView,
    provider_identity: &(String, String, String),
) -> Result<String, ApiError> {
    frame_render_digest(version, frame, provider_identity)
}

#[derive(Debug, serde::Deserialize)]
struct StoredOcrResult {
    #[serde(default)]
    frame_key: Option<String>,
    regions: Vec<StoredOcrRegion>,
}

#[derive(Debug, serde::Deserialize)]
struct StoredOcrRegion {
    text: String,
    region: Rect,
    #[serde(default)]
    confidence: Option<f64>,
}

/// Number of applicable frames of the version that have a current valid OCR
/// result under the effective provider, including results with no regions.
pub(crate) fn current_ocr_frame_count(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
) -> Result<u64, ApiError> {
    let provider = resolve_effective_provider(conn, TaskKind::Ocr)?;
    let Some(provider_row) = provider.provider() else {
        return Ok(0);
    };
    let identity = (
        provider_row.provider_id.clone(),
        provider_row.model.clone(),
        provider_row.version.clone(),
    );
    let mut count = 0u64;
    for frame in applicable_frames(version) {
        let digest = ocr_digest_for(version, &frame, &identity)?;
        let exists: Option<i64> = db::map_db(
            "ocr result exists lookup",
            conn.query_row(
                "SELECT 1 FROM analysis_results
                 WHERE task_kind = 'ocr' AND asset_id = ?1 AND version_id = ?2
                   AND frame_key = ?3 AND input_digest = ?4
                   AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                 LIMIT 1",
                params![
                    asset_id,
                    version.version_id,
                    frame.key,
                    digest,
                    provider_row.provider_id,
                    provider_row.model,
                    provider_row.version
                ],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if exists.is_some() {
            count += 1;
        }
    }
    Ok(count)
}

/// Returns the current valid OCR regions for all applicable frames of the
/// version under the effective OCR provider, sorted deterministically.
pub(crate) fn current_ocr_entries(
    conn: &Connection,
    asset_id: &str,
    version: &VersionRow,
) -> Result<Vec<OcrTextEntry>, ApiError> {
    let provider = resolve_effective_provider(conn, TaskKind::Ocr)?;
    let Some(provider_row) = provider.provider() else {
        return Ok(Vec::new());
    };
    let identity = (
        provider_row.provider_id.clone(),
        provider_row.model.clone(),
        provider_row.version.clone(),
    );
    let mut entries = Vec::new();
    for frame in applicable_frames(version) {
        let digest = ocr_digest_for(version, &frame, &identity)?;
        let raw: Option<String> = db::map_db(
            "ocr result lookup",
            conn.query_row(
                "SELECT result_json FROM analysis_results
                 WHERE task_kind = 'ocr' AND asset_id = ?1 AND version_id = ?2
                   AND frame_key = ?3 AND input_digest = ?4
                   AND provider_id = ?5 AND model = ?6 AND model_version = ?7
                 ORDER BY created_at DESC LIMIT 1",
                params![
                    asset_id,
                    version.version_id,
                    frame.key,
                    digest,
                    provider_row.provider_id,
                    provider_row.model,
                    provider_row.version
                ],
                |row| row.get(0),
            )
            .optional(),
        )?;
        let Some(raw) = raw else {
            continue;
        };
        let Ok(stored) = serde_json::from_str::<StoredOcrResult>(&raw) else {
            continue;
        };
        if stored
            .frame_key
            .as_deref()
            .is_some_and(|key| key != frame.key)
        {
            continue;
        }
        for region in stored.regions {
            entries.push(OcrTextEntry {
                frame_key: frame.key.clone(),
                region: region.region,
                text: region.text,
                confidence: region.confidence,
            });
        }
    }
    entries.sort_by(|left, right| {
        left.frame_key
            .cmp(&right.frame_key)
            .then_with(|| left.region.y.cmp(&right.region.y))
            .then_with(|| left.region.x.cmp(&right.region.x))
            .then_with(|| left.region.width.cmp(&right.region.width))
            .then_with(|| left.region.height.cmp(&right.region.height))
            .then_with(|| left.text.cmp(&right.text))
    });
    Ok(entries)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct UnitSpec {
    pub task_kind: TaskKind,
    pub asset_id: String,
    pub version_id: String,
    pub frame_key: String,
    pub input_digest: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub model_version: Option<String>,
}

struct ScopeAsset {
    asset: AssetRow,
    version: VersionRow,
}

fn load_active_asset_version(
    conn: &Connection,
    asset_id: &str,
) -> Result<Option<ScopeAsset>, ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(None);
    };
    if asset.lifecycle != shiori_api::LifecycleState::Active {
        return Ok(None);
    }
    let Some(version_id) = asset.current_version_id.clone() else {
        return Ok(None);
    };
    let Some(version) = assets::load_version(conn, &version_id)? else {
        return Ok(None);
    };
    Ok(Some(ScopeAsset { asset, version }))
}

pub(crate) fn applicable_frames(version: &VersionRow) -> Vec<shiori_api::FrameView> {
    let mut seen = Vec::new();
    let mut frames = Vec::new();
    for frame in &version.frame_map.frames {
        if frame.empty {
            continue;
        }
        if seen.contains(&frame.key) {
            continue;
        }
        seen.push(frame.key.clone());
        frames.push(frame.clone());
    }
    frames
}

fn asset_unit_specs(
    conn: &Connection,
    task: TaskKind,
    asset: &AssetRow,
    version: &VersionRow,
    provider: &EffectiveProvider,
) -> Result<Vec<UnitSpec>, ApiError> {
    let identity = provider.identity();
    let provider_fields = if provider.state == ProviderState::Ready && provider.provider().is_some()
    {
        (
            Some(identity.0.clone()),
            Some(identity.1.clone()),
            Some(identity.2.clone()),
        )
    } else {
        (None, None, None)
    };
    match task {
        TaskKind::SemanticAnalysis => {
            let plan = semantic_plan(version)?;
            Ok(plan
                .segments
                .into_iter()
                .map(|segment| UnitSpec {
                    task_kind: task,
                    asset_id: asset.asset_id.clone(),
                    version_id: version.version_id.clone(),
                    frame_key: segment.key,
                    input_digest: segment.input_digest,
                    provider_id: provider_fields.0.clone(),
                    model: provider_fields.1.clone(),
                    model_version: provider_fields.2.clone(),
                })
                .collect())
        }
        TaskKind::TextEmbedding => {
            let digest = text_digest_for(conn, asset, version)?;
            Ok(vec![UnitSpec {
                task_kind: task,
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                frame_key: String::new(),
                input_digest: digest,
                provider_id: provider_fields.0,
                model: provider_fields.1,
                model_version: provider_fields.2,
            }])
        }
        TaskKind::VisualEmbedding | TaskKind::Ocr => {
            let mut specs = Vec::new();
            for frame in applicable_frames(version) {
                let digest = if task == TaskKind::Ocr {
                    ocr_digest_for(version, &frame, &identity)?
                } else {
                    visual_digest_for(version, &frame, &identity)?
                };
                specs.push(UnitSpec {
                    task_kind: task,
                    asset_id: asset.asset_id.clone(),
                    version_id: version.version_id.clone(),
                    frame_key: frame.key.clone(),
                    input_digest: digest,
                    provider_id: provider_fields.0.clone(),
                    model: provider_fields.1.clone(),
                    model_version: provider_fields.2.clone(),
                });
            }
            Ok(specs)
        }
        TaskKind::QueryEmbedding | TaskKind::MultimodalRerank | TaskKind::Unknown => Ok(Vec::new()),
    }
}

fn result_is_valid(
    conn: &Connection,
    spec: &UnitSpec,
    provider: &ProviderRow,
) -> Result<bool, ApiError> {
    let frame_key = spec.frame_key.as_str();
    let exists: Option<i64> =
        if matches!(spec.task_kind, TaskKind::SemanticAnalysis | TaskKind::Ocr) {
            db::map_db(
                "result validity",
                conn.query_row(
                    "SELECT 1 FROM analysis_results
                 WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3
                   AND frame_key = ?4 AND input_digest = ?5
                   AND provider_id = ?6 AND model = ?7 AND model_version = ?8
                 LIMIT 1",
                    params![
                        spec.task_kind.as_str(),
                        spec.asset_id,
                        spec.version_id,
                        frame_key,
                        spec.input_digest,
                        provider.provider_id,
                        provider.model,
                        provider.version
                    ],
                    |row| row.get(0),
                )
                .optional(),
            )?
        } else {
            db::map_db(
                "vector result validity",
                conn.query_row(
                    "SELECT 1 FROM analysis_vectors
                 WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3
                   AND frame_key = ?4 AND input_digest = ?5
                   AND provider_id = ?6 AND model = ?7 AND model_version = ?8
                 LIMIT 1",
                    params![
                        spec.task_kind.as_str(),
                        spec.asset_id,
                        spec.version_id,
                        frame_key,
                        spec.input_digest,
                        provider.provider_id,
                        provider.model,
                        provider.version
                    ],
                    |row| row.get(0),
                )
                .optional(),
            )?
        };
    Ok(exists.is_some())
}

type UnitBrief = (i64, String, Option<String>, String);

fn unit_row_id(conn: &Connection, spec: &UnitSpec) -> Result<Option<UnitBrief>, ApiError> {
    db::map_db(
        "analysis unit lookup",
        conn.query_row(
            "SELECT unit_id, status, wait_reason, input_digest FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional(),
    )
}

fn matching_inflight_unit(
    conn: &Connection,
    spec: &UnitSpec,
) -> Result<Option<(i64, String)>, ApiError> {
    db::map_db(
        "analysis inflight unit lookup",
        conn.query_row(
            "SELECT unit_id, status FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND input_digest = ?5 AND status IN ('queued', 'running')
               AND provider_id IS ?6 AND model IS ?7 AND model_version IS ?8
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                spec.provider_id,
                spec.model,
                spec.model_version
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )
}

fn matching_failed_unit(conn: &Connection, spec: &UnitSpec) -> Result<Option<i64>, ApiError> {
    db::map_db(
        "analysis failed unit lookup",
        conn.query_row(
            "SELECT unit_id FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND input_digest = ?5 AND status IN ('failed', 'unknown')
               AND provider_id IS ?6 AND model IS ?7 AND model_version IS ?8
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                spec.provider_id,
                spec.model,
                spec.model_version
            ],
            |row| row.get(0),
        )
        .optional(),
    )
}

#[derive(Debug, Clone)]
struct LatestUnitRow {
    status: String,
    input_digest: String,
    provider_id: Option<String>,
    model: Option<String>,
    model_version: Option<String>,
}

fn latest_unit_for_scope(
    conn: &Connection,
    spec: &UnitSpec,
) -> Result<Option<LatestUnitRow>, ApiError> {
    db::map_db(
        "analysis latest unit lookup",
        conn.query_row(
            "SELECT status, input_digest, provider_id, model, model_version
             FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key
            ],
            |row| {
                Ok(LatestUnitRow {
                    status: row.get(0)?,
                    input_digest: row.get(1)?,
                    provider_id: row.get(2)?,
                    model: row.get(3)?,
                    model_version: row.get(4)?,
                })
            },
        )
        .optional(),
    )
}

impl LatestUnitRow {
    fn matches_spec(&self, spec: &UnitSpec) -> bool {
        self.input_digest == spec.input_digest
            && self.provider_id == spec.provider_id
            && self.model == spec.model
            && self.model_version == spec.model_version
    }
}

fn matching_active_exact_excluding(
    conn: &Connection,
    spec: &UnitSpec,
    exclude_unit_id: Option<i64>,
) -> Result<Option<(i64, String)>, ApiError> {
    db::map_db(
        "analysis active exact lookup",
        conn.query_row(
            "SELECT unit_id, status FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND input_digest = ?5 AND status IN ('queued', 'running')
               AND provider_id IS ?6 AND model IS ?7 AND model_version IS ?8
               AND (?9 IS NULL OR unit_id != ?9)
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                spec.provider_id,
                spec.model,
                spec.model_version,
                exclude_unit_id
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )
}

fn queued_unit_for_scope(conn: &Connection, spec: &UnitSpec) -> Result<Option<i64>, ApiError> {
    db::map_db(
        "analysis queued scope lookup",
        conn.query_row(
            "SELECT unit_id FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND status = 'queued'
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key
            ],
            |row| row.get(0),
        )
        .optional(),
    )
}

fn merge_unit_into(
    conn: &Connection,
    from_unit_id: i64,
    to_unit_id: i64,
    now_text: &str,
) -> Result<(), ApiError> {
    if from_unit_id == to_unit_id {
        return Ok(());
    }
    let mut statement = db::map_db(
        "merged unit jobs prepare",
        conn.prepare(
            "SELECT DISTINCT job_id FROM job_items WHERE unit_id = ?1 ORDER BY job_id ASC",
        ),
    )?;
    let job_ids = statement
        .query_map(params![from_unit_id], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let job_ids = db::map_db("merged unit jobs", job_ids)?;
    drop(statement);
    db::map_db(
        "job items retarget unit",
        conn.execute(
            "UPDATE job_items SET unit_id = ?1, updated_at = ?2 WHERE unit_id = ?3",
            params![to_unit_id, now_text, from_unit_id],
        ),
    )?;
    db::map_db(
        "duplicate unit delete",
        conn.execute(
            "DELETE FROM analysis_units WHERE unit_id = ?1",
            params![from_unit_id],
        ),
    )?;
    for job_id in job_ids {
        let active: Option<i64> = db::map_db(
            "merged unit job status",
            conn.query_row(
                "SELECT 1 FROM jobs WHERE job_id = ?1 AND status IN ('queued', 'running')",
                params![job_id],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if active.is_some() {
            jobs::refresh_job_progress(conn, &job_id, now_text)?;
        }
    }
    Ok(())
}

fn upsert_queued_for_spec(
    conn: &Connection,
    spec: &UnitSpec,
    trigger: &str,
    wait_reason: Option<&str>,
    job_id: Option<&str>,
    now_text: &str,
) -> Result<i64, ApiError> {
    if let Some((existing_id, status)) = matching_inflight_unit(conn, spec)? {
        if let Some(queued_id) = queued_unit_for_scope(conn, spec)?
            && queued_id != existing_id
        {
            merge_unit_into(conn, queued_id, existing_id, now_text)?;
        }
        if status == "queued" && job_id.is_some() {
            db::map_db(
                "analysis unit reuse update",
                conn.execute(
                    "UPDATE analysis_units
                     SET trigger = ?1, wait_reason = ?2, job_id = COALESCE(?3, job_id),
                         updated_at = ?4
                     WHERE unit_id = ?5 AND status = 'queued'",
                    params![trigger, wait_reason, job_id, now_text, existing_id],
                ),
            )?;
        }
        return Ok(existing_id);
    }
    if let Some(queued_id) = queued_unit_for_scope(conn, spec)? {
        db::map_db(
            "analysis queued unit retarget",
            conn.execute(
                "UPDATE analysis_units
                 SET input_digest = ?1, provider_id = ?2, model = ?3, model_version = ?4,
                     trigger = CASE WHEN ?5 = 'manual' THEN 'manual' ELSE trigger END,
                     wait_reason = ?6, error_json = NULL, finished_at = NULL,
                     started_at = NULL, job_id = COALESCE(?7, job_id), updated_at = ?8
                 WHERE unit_id = ?9 AND status = 'queued'",
                params![
                    spec.input_digest,
                    spec.provider_id,
                    spec.model,
                    spec.model_version,
                    trigger,
                    wait_reason,
                    job_id,
                    now_text,
                    queued_id
                ],
            ),
        )?;
        return Ok(queued_id);
    }
    db::map_db(
        "analysis unit insert",
        conn.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json,
                provider_id, model, model_version, job_id,
                created_at, updated_at, started_at, finished_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, 0, NULL,
                       ?8, ?9, ?10, ?11, ?12, ?12, NULL, NULL)",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                trigger,
                wait_reason,
                spec.provider_id,
                spec.model,
                spec.model_version,
                job_id,
                now_text,
            ],
        ),
    )?;
    db::map_db(
        "analysis unit id read",
        conn.query_row("SELECT last_insert_rowid()", [], |row| row.get(0)),
    )
}

// ---------------------------------------------------------------------------
// Batch preview / submit
// ---------------------------------------------------------------------------

fn collection_active_asset_ids(
    conn: &Connection,
    collection_id: &str,
) -> Result<Vec<String>, ApiError> {
    let mut statement = db::map_db(
        "analysis collection scope prepare",
        conn.prepare(
            "SELECT m.asset_id FROM collection_members m
             JOIN assets a ON a.asset_id = m.asset_id
             WHERE m.collection_id = ?1 AND a.lifecycle = 'active'
               AND a.current_version_id IS NOT NULL
             ORDER BY m.asset_id ASC",
        ),
    )?;
    let ids = statement
        .query_map(params![collection_id], |row| row.get(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("analysis collection scope query", ids)
}

fn parse_batch_params(conn: &Connection, values: &Value) -> Result<AnalysisBatchParams, ApiError> {
    params::check_known_keys(
        values,
        &[
            "task_kind",
            "asset_ids",
            "asset_class",
            "collection_id",
            "retry_failed",
        ],
        "analysis batch params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let selectors = ["asset_ids", "asset_class", "collection_id"]
        .iter()
        .filter(|key| object.contains_key(**key))
        .count();
    if selectors > 1 {
        return Err(invalid(
            "asset_class",
            "conflict",
            "asset_ids, asset_class and collection_id are mutually exclusive",
        ));
    }
    let mut parsed: AnalysisBatchParams = params::deserialize(values)?;
    if let Some(class) = parsed.asset_class.take() {
        parsed.asset_ids = Some(active_asset_ids(conn, Some(class))?);
    }
    if let Some(collection_id) = parsed.collection_id.take() {
        parsed.asset_ids = Some(collection_active_asset_ids(conn, &collection_id)?);
    }
    if !is_configurable_task(parsed.task_kind) {
        return Err(invalid(
            "task_kind",
            "invalid_value",
            "task_kind must be semantic_analysis, text_embedding, visual_embedding or ocr",
        ));
    }
    Ok(parsed)
}

fn active_asset_ids(
    conn: &Connection,
    class: Option<shiori_api::AssetClass>,
) -> Result<Vec<String>, ApiError> {
    let mut statement = db::map_db(
        "analysis scope prepare",
        conn.prepare(
            "SELECT asset_id FROM assets
             WHERE lifecycle = 'active' AND current_version_id IS NOT NULL
               AND (?1 IS NULL OR asset_class = ?1)
             ORDER BY asset_id ASC",
        ),
    )?;
    let ids = statement
        .query_map([class.map(assets::asset_class_as_str)], |row| row.get(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("analysis scope query", ids)
}

fn resolve_batch_scope(
    conn: &Connection,
    asset_ids: Option<&[String]>,
) -> Result<(Vec<ScopeAsset>, Vec<AnalysisBatchExcluded>), ApiError> {
    let mut excluded = Vec::new();
    let mut scope = Vec::new();
    match asset_ids {
        None => {
            for asset_id in active_asset_ids(conn, None)? {
                if let Some(found) = load_active_asset_version(conn, &asset_id)? {
                    scope.push(found);
                }
            }
        }
        Some(raw_ids) => {
            let mut ids: Vec<String> = raw_ids.to_vec();
            ids.sort();
            ids.dedup();
            for asset_id in ids {
                if uuid::Uuid::parse_str(&asset_id).is_err() {
                    excluded.push(AnalysisBatchExcluded {
                        asset_id,
                        reason: "invalid_id".to_string(),
                    });
                    continue;
                }
                let asset = assets::load_asset(conn, &asset_id)?;
                match asset {
                    None => excluded.push(AnalysisBatchExcluded {
                        asset_id,
                        reason: "not_found".to_string(),
                    }),
                    Some(asset) if asset.lifecycle == shiori_api::LifecycleState::Purged => {
                        excluded.push(AnalysisBatchExcluded {
                            asset_id,
                            reason: "not_found".to_string(),
                        })
                    }
                    Some(asset) if asset.lifecycle != shiori_api::LifecycleState::Active => {
                        excluded.push(AnalysisBatchExcluded {
                            asset_id,
                            reason: "not_active".to_string(),
                        })
                    }
                    Some(_) => match load_active_asset_version(conn, &asset_id)? {
                        Some(found) => scope.push(found),
                        None => excluded.push(AnalysisBatchExcluded {
                            asset_id,
                            reason: "not_found".to_string(),
                        }),
                    },
                }
            }
        }
    }
    excluded.sort_by(|a, b| a.asset_id.cmp(&b.asset_id));
    Ok((scope, excluded))
}

fn external_wait_reason(
    derived_paused: bool,
    policy: &PolicyRow,
    provider: &EffectiveProvider,
) -> Option<&'static str> {
    if derived_paused {
        return Some("derived_paused");
    }
    if !policy.enabled {
        return Some("task_disabled");
    }
    if !policy.outbound_authorized {
        return Some("outbound_not_authorized");
    }
    match provider.state {
        ProviderState::Missing => Some("provider_missing"),
        ProviderState::Disabled => Some("provider_disabled"),
        ProviderState::Ready => None,
    }
}

fn reason_priority(reason: &str) -> u8 {
    match reason {
        "derived_paused" => 0,
        "task_disabled" => 1,
        "outbound_not_authorized" => 2,
        "provider_missing" => 3,
        "provider_disabled" => 4,
        "outside_schedule" => 5,
        "waiting_budget" => 6,
        _ => 9,
    }
}

struct BatchCandidate {
    spec: UnitSpec,
    wait_reason: Option<String>,
    retry_unit: Option<i64>,
}

struct BatchSelection {
    asset_ids: Vec<String>,
    reusable_units: u64,
    pending_units: u64,
    restricted_units: u64,
    estimated_cost_cents: u64,
    wait_reason: Option<String>,
    excluded: Vec<AnalysisBatchExcluded>,
    candidates: Vec<BatchCandidate>,
}

fn select_batch(
    conn: &Connection,
    params: &AnalysisBatchParams,
    derived_paused: bool,
    policy: &PolicyRow,
    provider: &EffectiveProvider,
) -> Result<BatchSelection, ApiError> {
    let task = params.task_kind;
    let retry_failed = params.retry_failed.unwrap_or(false);
    let (scope, excluded) = resolve_batch_scope(conn, params.asset_ids.as_deref())?;
    let mut asset_ids = Vec::new();
    let mut reusable = 0u64;
    let mut pending = 0u64;
    let mut restricted = 0u64;
    let mut wait_reason: Option<String> = None;
    let mut candidates = Vec::new();
    for scope_asset in scope {
        let specs = asset_unit_specs(
            conn,
            task,
            &scope_asset.asset,
            &scope_asset.version,
            provider,
        )?;
        if specs.is_empty() {
            continue;
        }
        asset_ids.push(scope_asset.asset.asset_id);
        for spec in specs {
            let valid = match provider.provider() {
                Some(provider_row) if provider.state == ProviderState::Ready => {
                    result_is_valid(conn, &spec, provider_row)?
                }
                _ => false,
            };
            if valid {
                reusable += 1;
                continue;
            }
            let retry_unit = if retry_failed {
                if matching_inflight_unit(conn, &spec)?.is_some() {
                    continue;
                }
                if let Some(failed_id) = matching_failed_unit(conn, &spec)? {
                    Some(failed_id)
                } else {
                    let Some(latest) = latest_unit_for_scope(conn, &spec)? else {
                        continue;
                    };
                    if latest.status != "failed" && latest.status != "unknown" {
                        continue;
                    }
                    // Changed digest or provider identity: keep the failed row
                    // and create a new unit for the current target.
                    None
                }
            } else {
                None
            };
            let wait_reason_for_candidate =
                if let Some(reason) = external_wait_reason(derived_paused, policy, provider) {
                    restricted += 1;
                    match &wait_reason {
                        Some(current) if reason_priority(current) <= reason_priority(reason) => {}
                        _ => wait_reason = Some(reason.to_string()),
                    }
                    Some(reason.to_string())
                } else {
                    pending += 1;
                    None
                };
            candidates.push(BatchCandidate {
                spec,
                wait_reason: wait_reason_for_candidate,
                retry_unit,
            });
        }
    }
    let cost = provider
        .provider()
        .filter(|_| {
            provider.state == ProviderState::Ready
                && external_wait_reason(derived_paused, policy, provider).is_none()
        })
        .map(|p| p.cost_cents_per_call)
        .unwrap_or(0);
    let estimated_cost_cents = pending.saturating_mul(cost);
    if pending > 0 {
        wait_reason = None;
    }
    Ok(BatchSelection {
        asset_ids,
        reusable_units: reusable,
        pending_units: pending,
        restricted_units: restricted,
        estimated_cost_cents,
        wait_reason,
        excluded,
        candidates,
    })
}

pub(crate) fn batch_preview(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        let conn = state.db.lock();
        let params_parsed = parse_batch_params(&conn, values)?;
        let paused = derived::analysis_paused_conn(&conn)?;
        let policy = load_policy(&conn, params_parsed.task_kind)?;
        let provider = resolve_effective_provider(&conn, params_parsed.task_kind)?;
        let selection = select_batch(&conn, &params_parsed, paused, &policy, &provider)?;
        let result = AnalysisBatchPreviewResult {
            task_kind: params_parsed.task_kind,
            eligible_assets: selection.asset_ids.len() as u64,
            pending_units: selection.pending_units,
            reusable_units: selection.reusable_units,
            restricted_units: selection.restricted_units,
            estimated_calls: selection.pending_units,
            estimated_cost_cents: selection.estimated_cost_cents,
            wait_reason: selection.wait_reason,
            excluded: selection.excluded,
        };
        serde_json::to_value(result).map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

fn request_covered(active_ids: &Value, requested_ids: &[String]) -> bool {
    let Some(ids) = active_ids.as_array() else {
        // Older full-library jobs omitted the ID list. Verify their actual units below.
        return active_ids.is_null() && !requested_ids.is_empty();
    };
    if requested_ids.is_empty() {
        return ids.is_empty();
    }
    let active: HashSet<_> = ids.iter().filter_map(Value::as_str).collect();
    requested_ids.iter().all(|id| active.contains(id.as_str()))
}

fn job_covers_units(
    conn: &Connection,
    job_id: &str,
    task_kind: TaskKind,
    candidates: &[BatchCandidate],
) -> Result<bool, ApiError> {
    if candidates.is_empty() {
        return Ok(true);
    }
    // A running job can refer to an older version, text digest or model for the same asset.
    let mut missing: HashSet<_> = candidates.iter().map(|candidate| &candidate.spec).collect();
    let mut statement = db::map_db(
        "analysis job units prepare",
        conn.prepare(
            "SELECT u.asset_id, u.version_id, u.frame_key, u.input_digest,
                    u.provider_id, u.model, u.model_version
             FROM job_items i JOIN analysis_units u ON u.unit_id = i.unit_id
             WHERE i.job_id = ?1 AND u.task_kind = ?2",
        ),
    )?;
    let rows = db::map_db(
        "analysis job units",
        statement.query_map(params![job_id, task_kind.as_str()], |row| {
            Ok(UnitSpec {
                task_kind,
                asset_id: row.get(0)?,
                version_id: row.get(1)?,
                frame_key: row.get(2)?,
                input_digest: row.get(3)?,
                provider_id: row.get(4)?,
                model: row.get(5)?,
                model_version: row.get(6)?,
            })
        }),
    )?;
    for row in rows {
        missing.remove(&db::map_db("analysis job unit", row)?);
        if missing.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn find_covering_active_job(
    conn: &Connection,
    params: &AnalysisBatchParams,
    selection: &BatchSelection,
) -> Result<Option<Value>, ApiError> {
    let retry_failed = params.retry_failed.unwrap_or(false);
    let mut statement = db::map_db(
        "active analysis jobs prepare",
        conn.prepare(
            "SELECT job_id, payload_json FROM jobs
             WHERE kind = 'analysis_batch' AND status IN ('queued', 'running')
             ORDER BY created_at ASC, rowid ASC",
        ),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("active analysis jobs", rows)?;
    drop(statement);
    for (job_id, payload_text) in rows {
        let Ok(payload) = serde_json::from_str::<Value>(&payload_text) else {
            continue;
        };
        let task_matches = payload
            .get("task_kind")
            .and_then(Value::as_str)
            .and_then(parse_task_kind)
            == Some(params.task_kind);
        let retry_matches = payload
            .get("retry_failed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            == retry_failed;
        if !task_matches || !retry_matches {
            continue;
        }
        if request_covered(&payload["asset_ids"], &selection.asset_ids)
            && job_covers_units(conn, &job_id, params.task_kind, &selection.candidates)?
            && let Some(submit_result) = payload.get("submit_result")
        {
            return Ok(Some(submit_result.clone()));
        }
    }
    Ok(None)
}

pub(crate) fn batch_submit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match batch_submit_inner(state, auth, values, idempotency_key, request_id) {
        Ok((value, _audit_written)) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn batch_submit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<(Value, bool), ApiError> {
    const METHOD: &str = "admin.analysis.batch.submit";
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
        return Ok((replayed, false));
    }
    let params_parsed = parse_batch_params(&tx, values)?;
    let paused = derived::analysis_paused_conn(&tx)?;
    let policy = load_policy(&tx, params_parsed.task_kind)?;
    let provider = resolve_effective_provider(&tx, params_parsed.task_kind)?;
    let selection = select_batch(&tx, &params_parsed, paused, &policy, &provider)?;
    if let Some(covered) = find_covering_active_job(&tx, &params_parsed, &selection)? {
        if let Some(key) = idempotency_key {
            store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &covered,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
        }
        db::map_db("transaction commit", tx.commit())?;
        return Ok((covered, false));
    }
    let unit_count = selection.pending_units + selection.restricted_units;
    let reused_count = selection.reusable_units;
    let job_id = jobs::new_job_id();
    let submit_result = AnalysisBatchSubmitResult {
        job_id: job_id.clone(),
        task_kind: params_parsed.task_kind,
        status: JobStatus::Queued,
        unit_count,
        reused_count,
        estimated_cost_cents: selection.estimated_cost_cents,
    };
    let submit_value = serde_json::to_value(&submit_result)
        .map_err(|error| db::internal_error("result encode", error))?;
    let mut job_items = Vec::with_capacity(selection.candidates.len());
    for (index, candidate) in selection.candidates.iter().enumerate() {
        let spec = &candidate.spec;
        let wait_reason = candidate.wait_reason.as_deref();
        let (provider_id, model, model_version) = if provider.state == ProviderState::Ready {
            (
                spec.provider_id.clone(),
                spec.model.clone(),
                spec.model_version.clone(),
            )
        } else {
            (None, None, None)
        };
        let mut effective_spec = spec.clone();
        effective_spec.provider_id = provider_id.clone();
        effective_spec.model = model.clone();
        effective_spec.model_version = model_version.clone();
        let unit_id: i64 = if let Some(retry_id) = candidate.retry_unit {
            let queued_before = queued_unit_for_scope(&tx, &effective_spec)?;
            if let Some(queued_id) = queued_before
                && queued_id != retry_id
            {
                merge_unit_into(&tx, queued_id, retry_id, &now_text)?;
            }
            db::map_db(
                "analysis unit retry requeue",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'queued', trigger = 'manual', wait_reason = ?1,
                         error_json = NULL, job_id = ?2, input_digest = ?3,
                         provider_id = ?4, model = ?5, model_version = ?6,
                         started_at = NULL, finished_at = NULL, updated_at = ?7
                     WHERE unit_id = ?8 AND status IN ('failed', 'unknown')",
                    params![
                        wait_reason,
                        job_id,
                        effective_spec.input_digest,
                        provider_id,
                        model,
                        model_version,
                        now_text,
                        retry_id,
                    ],
                ),
            )?;
            retry_id
        } else {
            upsert_queued_for_spec(
                &tx,
                &effective_spec,
                "manual",
                wait_reason,
                Some(&job_id),
                &now_text,
            )?
        };
        let mut item_payload = Map::new();
        item_payload.insert("unit_id".to_string(), Value::from(unit_id as u64));
        item_payload.insert(
            "task_kind".to_string(),
            Value::String(spec.task_kind.as_str().to_string()),
        );
        item_payload.insert("asset_id".to_string(), Value::String(spec.asset_id.clone()));
        item_payload.insert(
            "version_id".to_string(),
            Value::String(spec.version_id.clone()),
        );
        if !spec.frame_key.is_empty() {
            item_payload.insert(
                "frame_key".to_string(),
                Value::String(spec.frame_key.clone()),
            );
        }
        job_items.push(JobItemInput {
            index: index as u32,
            payload: Value::Object(item_payload),
        });
    }
    let job_payload = json!({
        "task_kind": params_parsed.task_kind,
        "asset_ids": selection.asset_ids,
        "retry_failed": params_parsed.retry_failed.unwrap_or(false),
        "reused_count": reused_count,
        "estimated_cost_cents": selection.estimated_cost_cents,
        "submit_result": submit_value,
    });
    jobs::insert_job(
        &tx,
        &NewJob {
            job_id: job_id.clone(),
            kind: JobKind::AnalysisBatch,
            owner_kind: JobOwnerKind::Admin,
            owner_session_id: None,
            library_visible: true,
            total: unit_count.min(u32::MAX as u64) as u32,
            payload: job_payload,
            created_at: now_text.clone(),
        },
        &job_items,
    )?;
    let resource = format!("analysis_batch:{job_id}");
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
                "job_id": job_id,
                "task_kind": params_parsed.task_kind,
                "unit_count": unit_count,
                "reused_count": reused_count,
                "estimated_cost_cents": selection.estimated_cost_cents,
                "restricted_units": selection.restricted_units,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &submit_value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    mark_analysis_dirty();
    fault::trigger("response.after_commit_before_send");
    Ok((submit_value, true))
}

// ---------------------------------------------------------------------------
// Usage
// ---------------------------------------------------------------------------

fn validate_day(value: &str) -> Result<(), ApiError> {
    let parsed = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| invalid("day", "invalid_value", "day must use YYYY-MM-DD"))?;
    if parsed.format("%Y-%m-%d").to_string() != value {
        return Err(invalid("day", "invalid_value", "day must use YYYY-MM-DD"));
    }
    Ok(())
}

pub(crate) fn usage(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(values, &["day"], "usage params")?;
        let parsed: AnalysisUsageParams = params::deserialize(values)?;
        let conn = state.db.lock();
        let settings = load_settings(&conn)?;
        let offset = parse_timezone_offset(&settings.timezone)?;
        let (today, _) = local_date_and_minutes(now_epoch(), offset);
        let day = match parsed.day {
            Some(day) => {
                validate_day(&day)?;
                day
            }
            None => today,
        };
        let rows = {
            let mut statement = db::map_db(
                "analysis usage prepare",
                conn.prepare(
                    "SELECT job_id, task_kind, asset_id, version_id, frame_key,
                            provider_id, model, model_version, cost_cents, status,
                            created_at, settled_at, failure_reason
                     FROM analysis_usage WHERE day = ?1 ORDER BY entry_id ASC",
                ),
            )?;
            let mapped = statement
                .query_map(params![day], |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, i64>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, Option<String>>(11)?,
                        row.get::<_, Option<String>>(12)?,
                    ))
                })
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
            db::map_db("analysis usage query", mapped)?
        };
        let mut spent = 0u64;
        let mut reserved = 0u64;
        let mut entries = Vec::with_capacity(rows.len());
        for (
            job_id,
            task_kind_text,
            asset_id,
            version_id,
            frame_key,
            provider_id,
            model,
            model_version,
            cost_cents,
            status,
            created_at,
            settled_at,
            failure_reason,
        ) in rows
        {
            let Some(task_kind) = parse_usage_task_kind(&task_kind_text) else {
                continue;
            };
            let cost = cost_cents.max(0) as u64;
            match status.as_str() {
                "succeeded" | "failed" | "unknown" => spent = spent.saturating_add(cost),
                "reserved" => reserved = reserved.saturating_add(cost),
                _ => {}
            }
            entries.push(AnalysisUsageEntry {
                job_id,
                task_kind,
                asset_id,
                version_id,
                frame_key: frame_key.filter(|key| !key.is_empty()),
                provider_id,
                model,
                model_version,
                cost_cents: cost,
                status,
                created_at,
                settled_at,
                failure_reason,
            });
        }
        let remaining = settings
            .daily_budget_cents
            .saturating_sub(spent.saturating_add(reserved));
        let result = AnalysisUsageResult {
            day,
            timezone: settings.timezone,
            daily_budget_cents: settings.daily_budget_cents,
            spent_cents: spent,
            reserved_cents: reserved,
            remaining_cents: remaining,
            entries,
        };
        serde_json::to_value(result).map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

// ---------------------------------------------------------------------------
// Coverage
// ---------------------------------------------------------------------------

pub(crate) fn coverage(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(values, &["asset_ids", "collection_id"], "coverage params")?;
        let parsed: AnalysisCoverageParams = params::deserialize(values)?;
        let conn = state.db.lock();
        let (mut scope, _excluded) = resolve_batch_scope(&conn, parsed.asset_ids.as_deref())?;
        if let Some(collection_id) = &parsed.collection_id {
            let members: HashSet<String> = collection_active_asset_ids(&conn, collection_id)?
                .into_iter()
                .collect();
            scope.retain(|scope_asset| members.contains(&scope_asset.asset.asset_id));
        }
        let total_active = scope.len() as u64;
        let mut description_covered = 0u64;
        let mut tags_covered = 0u64;
        for scope_asset in &scope {
            if scope_asset
                .asset
                .metadata
                .description
                .as_deref()
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false)
            {
                description_covered += 1;
            }
            if scope_asset
                .asset
                .metadata
                .tags
                .iter()
                .any(|tag| !tag.trim().is_empty())
            {
                tags_covered += 1;
            }
        }
        let semantic_provider = resolve_effective_provider(&conn, TaskKind::SemanticAnalysis)?;
        let mut suggestions_covered = 0u64;
        let mut semantic_summaries: BTreeMap<String, SemanticCoverageSummary> = BTreeMap::new();
        if let Some(provider) = semantic_provider.provider() {
            for scope_asset in &scope {
                if let Some(summary) = semantic_asset_coverage(
                    &conn,
                    &scope_asset.asset.asset_id,
                    &scope_asset.version,
                    provider,
                )? {
                    if summary.segments_valid > 0 {
                        suggestions_covered += 1;
                    }
                    semantic_summaries.insert(scope_asset.asset.asset_id.clone(), summary);
                }
            }
        }
        let mut tasks = Vec::with_capacity(4);
        let mut visual_partial_sequences = Vec::new();
        let mut ocr_partial_sequences = Vec::new();
        let mut semantic_partial_sequences = Vec::new();
        for task in task_kind_order() {
            let provider = resolve_effective_provider(&conn, task)?;
            let mut covered_assets = 0u64;
            let mut partial_assets = 0u64;
            let mut waiting_assets = 0u64;
            let mut failed_assets = 0u64;
            let mut pending_assets = 0u64;
            let mut waiting: BTreeMap<String, u64> = BTreeMap::new();
            let mut units_total = 0u64;
            let mut units_queued = 0u64;
            let mut units_running = 0u64;
            let mut units_succeeded = 0u64;
            let mut units_failed = 0u64;
            let mut units_unknown = 0u64;
            let mut units_skipped = 0u64;
            for scope_asset in &scope {
                let specs = asset_unit_specs(
                    &conn,
                    task,
                    &scope_asset.asset,
                    &scope_asset.version,
                    &provider,
                )?;
                if specs.is_empty() {
                    continue;
                }
                let applicable = specs.len() as u64;
                let mut processed = 0u64;
                let mut any_waiting = false;
                let mut any_failed = false;
                let semantic_summary_opt = if task == TaskKind::SemanticAnalysis
                    && provider.state == ProviderState::Ready
                {
                    semantic_summaries.get(&scope_asset.asset.asset_id)
                } else {
                    None
                };
                for spec in &specs {
                    let valid = if task == TaskKind::SemanticAnalysis {
                        false
                    } else {
                        match (provider.state, provider.provider()) {
                            (ProviderState::Ready, Some(provider_row)) => {
                                result_is_valid(&conn, spec, provider_row)?
                            }
                            _ => false,
                        }
                    };
                    if valid {
                        processed += 1;
                    }
                    if let Some((_, status, wait_reason, _)) = unit_row_id(&conn, spec)? {
                        units_total += 1;
                        match status.as_str() {
                            "queued" => {
                                units_queued += 1;
                                if let Some(reason) =
                                    wait_reason.filter(|reason| !reason.is_empty())
                                {
                                    *waiting.entry(reason).or_insert(0) += 1;
                                    any_waiting = true;
                                }
                            }
                            "running" => units_running += 1,
                            "succeeded" => units_succeeded += 1,
                            "failed" => {
                                units_failed += 1;
                                any_failed = true;
                            }
                            "unknown" => {
                                units_unknown += 1;
                                any_failed = true;
                            }
                            "skipped" => units_skipped += 1,
                            _ => {}
                        }
                    }
                }
                if task == TaskKind::SemanticAnalysis {
                    if let Some(summary) = semantic_summary_opt {
                        if summary.complete {
                            covered_assets += 1;
                        } else if summary.segments_valid > 0 || !summary.frames_seen.is_empty() {
                            partial_assets += 1;
                            semantic_partial_sequences.push(SemanticPartialSequence {
                                asset_id: scope_asset.asset.asset_id.clone(),
                                version_id: scope_asset.version.version_id.clone(),
                                processed_frames: summary.frames_seen.len() as u64,
                                applicable_frames: summary.applicable_frames,
                                processed_segments: summary.segments_valid,
                                applicable_segments: summary.segments_total,
                                frames_seen: summary.frames_seen.clone(),
                                coverage_intervals: summary.intervals.clone(),
                            });
                        } else if any_waiting {
                            waiting_assets += 1;
                        } else if any_failed {
                            failed_assets += 1;
                        } else {
                            pending_assets += 1;
                        }
                    } else if any_waiting {
                        waiting_assets += 1;
                    } else if any_failed {
                        failed_assets += 1;
                    } else {
                        pending_assets += 1;
                    }
                    continue;
                }
                if task == TaskKind::VisualEmbedding && processed > 0 && processed < applicable {
                    visual_partial_sequences.push(VisualPartialSequence {
                        asset_id: scope_asset.asset.asset_id.clone(),
                        version_id: scope_asset.version.version_id.clone(),
                        processed_frames: processed,
                        applicable_frames: applicable,
                    });
                }
                if task == TaskKind::Ocr && processed > 0 && processed < applicable {
                    ocr_partial_sequences.push(OcrPartialSequence {
                        asset_id: scope_asset.asset.asset_id.clone(),
                        version_id: scope_asset.version.version_id.clone(),
                        processed_frames: processed,
                        applicable_frames: applicable,
                    });
                }
                if processed == applicable {
                    covered_assets += 1;
                } else if processed > 0 {
                    partial_assets += 1;
                } else if any_waiting {
                    waiting_assets += 1;
                } else if any_failed {
                    failed_assets += 1;
                } else {
                    pending_assets += 1;
                }
            }
            let wait_count = |reason: &str| waiting.get(reason).copied().unwrap_or(0);
            tasks.push(AnalysisTaskCoverage {
                task_kind: task,
                covered_assets,
                partial_assets,
                waiting_assets,
                failed_assets,
                pending_assets,
                waiting: waiting.clone(),
                pending_units: units_queued,
                running_units: units_running,
                waiting_derived_paused: wait_count("derived_paused"),
                waiting_task_disabled: wait_count("task_disabled"),
                waiting_outbound_not_authorized: wait_count("outbound_not_authorized"),
                waiting_provider_missing: wait_count("provider_missing"),
                waiting_provider_disabled: wait_count("provider_disabled"),
                waiting_outside_schedule: wait_count("outside_schedule"),
                waiting_budget: wait_count("waiting_budget"),
                units_total,
                units_queued,
                units_running,
                units_succeeded,
                units_failed,
                units_unknown,
                units_skipped,
            });
        }
        visual_partial_sequences.sort_by(|a, b| {
            a.asset_id
                .cmp(&b.asset_id)
                .then_with(|| a.version_id.cmp(&b.version_id))
        });
        ocr_partial_sequences.sort_by(|a, b| {
            a.asset_id
                .cmp(&b.asset_id)
                .then_with(|| a.version_id.cmp(&b.version_id))
        });
        semantic_partial_sequences.sort_by(
            |a: &SemanticPartialSequence, b: &SemanticPartialSequence| {
                a.asset_id
                    .cmp(&b.asset_id)
                    .then_with(|| a.version_id.cmp(&b.version_id))
            },
        );
        let result = AnalysisCoverageResult {
            total_active,
            authoritative_descriptions: CoverageFraction {
                covered: description_covered,
                total: total_active,
            },
            authoritative_tags: CoverageFraction {
                covered: tags_covered,
                total: total_active,
            },
            machine_suggestions: SuggestionCoverage {
                assets_with_suggestions: suggestions_covered,
                total: total_active,
            },
            tasks,
            collection_id: parsed.collection_id.clone(),
            visual_partial_sequences,
            ocr_partial_sequences,
            semantic_partial_sequences,
        };
        serde_json::to_value(result).map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

// ---------------------------------------------------------------------------
// Auto-trigger hooks (called inside authoritative write transactions)
// ---------------------------------------------------------------------------

fn auto_provider_ready(
    conn: &Connection,
    task: TaskKind,
) -> Result<Option<EffectiveProvider>, ApiError> {
    let policy = load_policy(conn, task)?;
    if !policy.enabled || policy.trigger != AnalysisTrigger::Auto || !policy.outbound_authorized {
        return Ok(None);
    }
    let provider = resolve_effective_provider(conn, task)?;
    if provider.state != ProviderState::Ready || provider.provider().is_none() {
        return Ok(None);
    }
    Ok(Some(provider))
}

fn enqueue_auto_spec_tx(
    conn: &Connection,
    spec: &UnitSpec,
    now_text: &str,
) -> Result<(), ApiError> {
    if matching_inflight_unit(conn, spec)?.is_some() {
        return Ok(());
    }
    upsert_queued_for_spec(conn, spec, "auto", None, None, now_text)?;
    Ok(())
}

fn enqueue_auto_task_tx(
    conn: &Connection,
    task: TaskKind,
    asset: &AssetRow,
    version: &VersionRow,
    now_text: &str,
) -> Result<(), ApiError> {
    let Some(provider) = auto_provider_ready(conn, task)? else {
        return Ok(());
    };
    let specs = asset_unit_specs(conn, task, asset, version, &provider)?;
    for spec in specs {
        enqueue_auto_spec_tx(conn, &spec, now_text)?;
    }
    Ok(())
}

/// Enqueues `auto` units for all tasks when a new version is committed.
pub(crate) fn on_version_created_tx(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    mark_analysis_dirty();
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(());
    };
    let Some(version) = assets::load_version(conn, version_id)? else {
        return Ok(());
    };
    for task in task_kind_order() {
        enqueue_auto_task_tx(conn, task, &asset, &version, now_text)?;
    }
    Ok(())
}

/// Enqueues auto text-embedding work when authoritative metadata changes.
pub(crate) fn on_metadata_updated_tx(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    mark_analysis_dirty();
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(());
    };
    if asset.lifecycle != shiori_api::LifecycleState::Active {
        return Ok(());
    }
    let Some(version) = assets::load_version(conn, version_id)? else {
        return Ok(());
    };
    enqueue_auto_task_tx(conn, TaskKind::TextEmbedding, &asset, &version, now_text)
}

// ---------------------------------------------------------------------------
// Background scheduler
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct UnitSnapshot {
    unit_id: i64,
    task_kind: TaskKind,
    asset_id: String,
    version_id: String,
    frame_key: String,
    input_digest: String,
    status: String,
    wait_reason: Option<String>,
    error_json: Option<String>,
    provider_id: Option<String>,
    model: Option<String>,
    model_version: Option<String>,
    job_id: Option<String>,
}

fn load_unit_by_id(conn: &Connection, unit_id: i64) -> Result<Option<UnitSnapshot>, ApiError> {
    db::map_db(
        "analysis unit snapshot",
        conn.query_row(
            "SELECT unit_id, task_kind, asset_id, version_id, frame_key, input_digest,
                    status, wait_reason, error_json, provider_id, model,
                    model_version, job_id
             FROM analysis_units WHERE unit_id = ?1",
            params![unit_id],
            |row| {
                let task_text: String = row.get(1)?;
                Ok((
                    row.get::<_, i64>(0)?,
                    task_text,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<String>>(12)?,
                ))
            },
        )
        .optional(),
    )?
    .map(
        |(
            unit_id,
            task_text,
            asset_id,
            version_id,
            frame_key,
            input_digest,
            status,
            wait_reason,
            error_json,
            provider_id,
            model,
            model_version,
            job_id,
        )| {
            let task_kind = parse_task_kind(&task_text).unwrap_or(TaskKind::SemanticAnalysis);
            Ok(UnitSnapshot {
                unit_id,
                task_kind,
                asset_id,
                version_id,
                frame_key,
                input_digest,
                status,
                wait_reason,
                error_json,
                provider_id,
                model,
                model_version,
                job_id,
            })
        },
    )
    .transpose()
}

fn current_unit_digest(
    conn: &Connection,
    task: TaskKind,
    asset: &AssetRow,
    version: &VersionRow,
    frame_key: &str,
    provider: &EffectiveProvider,
) -> Result<Option<String>, ApiError> {
    match task {
        TaskKind::SemanticAnalysis => {
            let plan = semantic_plan(version)?;
            Ok(plan
                .segments
                .into_iter()
                .find(|segment| segment.key == frame_key)
                .map(|segment| segment.input_digest))
        }
        TaskKind::TextEmbedding => {
            if !frame_key.is_empty() {
                return Ok(None);
            }
            Ok(Some(text_digest_for(conn, asset, version)?))
        }
        TaskKind::VisualEmbedding | TaskKind::Ocr => {
            let Some(frame) = applicable_frames(version)
                .into_iter()
                .find(|frame| frame.key == frame_key)
            else {
                return Ok(None);
            };
            let identity = provider.identity();
            if task == TaskKind::Ocr {
                Ok(Some(ocr_digest_for(version, &frame, &identity)?))
            } else {
                Ok(Some(visual_digest_for(version, &frame, &identity)?))
            }
        }
        TaskKind::QueryEmbedding | TaskKind::MultimodalRerank | TaskKind::Unknown => Ok(None),
    }
}

fn schedule_allows(policy: &PolicyRow, local_minutes: u32) -> bool {
    if policy.trigger != AnalysisTrigger::Scheduled {
        return true;
    }
    let Some(windows) = &policy.windows else {
        return false;
    };
    windows.iter().any(|window| {
        let Some(start) = parse_local_hhmm(&window.start_local) else {
            return false;
        };
        let Some(end) = parse_local_hhmm(&window.end_local) else {
            return false;
        };
        local_minutes >= start && local_minutes < end
    })
}

/// Re-evaluates queued units' schedule wait reason against the policy that was
/// just stored. Queued work follows the current policy trigger: switching to
/// auto/manual releases previously scheduled units, and switching to scheduled
/// applies the new windows to existing queued units.
fn reschedule_queued_units_tx(
    conn: &Connection,
    policy: &PolicyRow,
    local_minutes: u32,
    now_text: &str,
) -> Result<(), ApiError> {
    if policy.trigger == AnalysisTrigger::Scheduled {
        if schedule_allows(policy, local_minutes) {
            db::map_db(
                "policy schedule release queued",
                conn.execute(
                    "UPDATE analysis_units
                     SET wait_reason = NULL, updated_at = ?1
                     WHERE task_kind = ?2 AND status = 'queued'
                       AND wait_reason = 'outside_schedule'",
                    params![now_text, policy.task_kind.as_str()],
                ),
            )?;
        } else {
            db::map_db(
                "policy schedule wait queued",
                conn.execute(
                    "UPDATE analysis_units
                     SET wait_reason = 'outside_schedule', updated_at = ?1
                     WHERE task_kind = ?2 AND status = 'queued'
                       AND (wait_reason IS NULL
                            OR wait_reason IN ('outside_schedule', 'waiting_budget'))",
                    params![now_text, policy.task_kind.as_str()],
                ),
            )?;
        }
    } else {
        db::map_db(
            "policy schedule clear outside wait",
            conn.execute(
                "UPDATE analysis_units
                 SET wait_reason = NULL, updated_at = ?1
                 WHERE task_kind = ?2 AND status = 'queued'
                   AND wait_reason = 'outside_schedule'",
                params![now_text, policy.task_kind.as_str()],
            ),
        )?;
    }
    Ok(())
}

pub(crate) fn budget_allows(
    settings: &AnalysisSettings,
    spent: u64,
    reserved: u64,
    cost: u64,
) -> bool {
    if cost == 0 {
        return true;
    }
    spent.saturating_add(reserved).saturating_add(cost) <= settings.daily_budget_cents
}

pub(crate) fn usage_totals(conn: &Connection, day: &str) -> Result<(u64, u64), ApiError> {
    db::map_db(
        "analysis usage totals",
        conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN status IN ('succeeded','failed','unknown') THEN cost_cents ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN status = 'reserved' THEN cost_cents ELSE 0 END), 0)
             FROM analysis_usage WHERE day = ?1",
            params![day],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?.max(0) as u64,
                    row.get::<_, i64>(1)?.max(0) as u64,
                ))
            },
        ),
    )
}

pub(crate) fn active_reservation_count(conn: &Connection) -> Result<u64, ApiError> {
    db::map_db(
        "analysis active reservations",
        conn.query_row(
            "SELECT COUNT(*) FROM analysis_usage WHERE status = 'reserved'",
            [],
            |row| Ok(row.get::<_, i64>(0)?.max(0) as u64),
        ),
    )
}

fn prerequisite_wait_reason(
    conn: &Connection,
    unit: &UnitSnapshot,
    settings: &AnalysisSettings,
    derived_paused: bool,
    local_minutes: u32,
) -> Result<Option<(Option<String>, ProviderState)>, ApiError> {
    let policy = load_policy(conn, unit.task_kind)?;
    let provider = resolve_effective_provider(conn, unit.task_kind)?;
    if derived_paused {
        return Ok(Some((Some("derived_paused".to_string()), provider.state)));
    }
    if !policy.enabled {
        return Ok(Some((Some("task_disabled".to_string()), provider.state)));
    }
    if !policy.outbound_authorized {
        return Ok(Some((
            Some("outbound_not_authorized".to_string()),
            provider.state,
        )));
    }
    match provider.state {
        ProviderState::Missing => {
            return Ok(Some((Some("provider_missing".to_string()), provider.state)));
        }
        ProviderState::Disabled => {
            return Ok(Some((
                Some("provider_disabled".to_string()),
                provider.state,
            )));
        }
        ProviderState::Ready => {}
    }
    if !schedule_allows(&policy, local_minutes) {
        return Ok(Some((Some("outside_schedule".to_string()), provider.state)));
    }
    let provider_row = provider.provider();
    let cost = provider_row.map(|p| p.cost_cents_per_call).unwrap_or(0);
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, _) = local_date_and_minutes(now_epoch(), offset);
    let (spent, reserved) = usage_totals(conn, &day)?;
    if !budget_allows(settings, spent, reserved, cost) {
        return Ok(Some((Some("waiting_budget".to_string()), provider.state)));
    }
    Ok(None)
}

fn refresh_queued_units(state: &CoreState) -> Result<(), ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (_, local_minutes) = local_date_and_minutes(now, offset);
    let paused = derived::analysis_paused_conn(&tx)?;
    let queued_ids: Vec<i64> = {
        let mut statement = db::map_db(
            "queued analysis units prepare",
            tx.prepare(
                "SELECT unit_id FROM analysis_units WHERE status = 'queued' ORDER BY unit_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, i64>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("queued analysis units", rows)?
    };
    for unit_id in queued_ids {
        let Some(unit) = load_unit_by_id(&tx, unit_id)? else {
            continue;
        };
        if unit.status != "queued" {
            continue;
        }
        let Some(asset) = assets::load_asset(&tx, &unit.asset_id)? else {
            db::map_db(
                "queued unit missing asset",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                         finished_at = ?2, updated_at = ?2
                     WHERE unit_id = ?3 AND status = 'queued'",
                    params![
                        unit_error_json(&unit_error(
                            "asset_not_active",
                            "asset is no longer active"
                        )),
                        now_text,
                        unit_id
                    ],
                ),
            )?;
            continue;
        };
        if asset.lifecycle != shiori_api::LifecycleState::Active {
            db::map_db(
                "queued unit inactive asset",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                         finished_at = ?2, updated_at = ?2
                     WHERE unit_id = ?3 AND status = 'queued'",
                    params![
                        unit_error_json(&unit_error(
                            "asset_not_active",
                            "asset is no longer active"
                        )),
                        now_text,
                        unit_id
                    ],
                ),
            )?;
            continue;
        }
        if asset.current_version_id.as_deref() != Some(unit.version_id.as_str()) {
            db::map_db(
                "queued unit old version",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                         finished_at = ?2, updated_at = ?2
                     WHERE unit_id = ?3 AND status = 'queued'",
                    params![
                        unit_error_json(&unit_error("version_changed", "asset version changed")),
                        now_text,
                        unit_id
                    ],
                ),
            )?;
            continue;
        }
        let Some(version) = assets::load_version(&tx, &unit.version_id)? else {
            continue;
        };
        let provider = resolve_effective_provider(&tx, unit.task_kind)?;
        let digest = current_unit_digest(
            &tx,
            unit.task_kind,
            &asset,
            &version,
            &unit.frame_key,
            &provider,
        )?;
        let Some(digest) = digest else {
            db::map_db(
                "queued unit input changed",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                         finished_at = ?2, updated_at = ?2
                     WHERE unit_id = ?3 AND status = 'queued'",
                    params![
                        unit_error_json(&unit_error("input_changed", "analysis input changed")),
                        now_text,
                        unit_id
                    ],
                ),
            )?;
            continue;
        };
        let identity = provider.identity();
        let (provider_id, model, model_version) =
            if provider.state == ProviderState::Ready && provider.provider().is_some() {
                (Some(identity.0), Some(identity.1), Some(identity.2))
            } else {
                (
                    unit.provider_id.clone(),
                    unit.model.clone(),
                    unit.model_version.clone(),
                )
            };
        let mut updated_unit = unit.clone();
        updated_unit.input_digest = digest.clone();
        updated_unit.provider_id = provider_id.clone();
        updated_unit.model = model.clone();
        updated_unit.model_version = model_version.clone();
        let candidate_spec = UnitSpec {
            task_kind: updated_unit.task_kind,
            asset_id: updated_unit.asset_id.clone(),
            version_id: updated_unit.version_id.clone(),
            frame_key: updated_unit.frame_key.clone(),
            input_digest: digest.clone(),
            provider_id: provider_id.clone(),
            model: model.clone(),
            model_version: model_version.clone(),
        };
        if let Some((other_id, _status)) =
            matching_active_exact_excluding(&tx, &candidate_spec, Some(unit_id))?
        {
            merge_unit_into(&tx, unit_id, other_id, &now_text)?;
            continue;
        }
        if provider.state == ProviderState::Ready
            && let Some(provider_row) = provider.provider()
            && result_is_valid(&tx, &candidate_spec, provider_row)?
        {
            db::map_db(
                "queued unit reuse result",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'succeeded', input_digest = ?1, wait_reason = NULL,
                         error_json = NULL, provider_id = ?2, model = ?3,
                         model_version = ?4, finished_at = ?5, updated_at = ?5
                     WHERE unit_id = ?6 AND status = 'queued'",
                    params![digest, provider_id, model, model_version, now_text, unit_id],
                ),
            )?;
            let outcome_value = unit_outcome(
                &unit.asset_id,
                &unit.version_id,
                &unit.frame_key,
                Some(unit.unit_id),
                "succeeded",
                None,
                None,
                provider_id.as_deref(),
                model.as_deref(),
            );
            jobs::mark_items_for_unit(
                &tx,
                unit.unit_id.max(0) as u64,
                "succeeded",
                &outcome_value,
                &now_text,
            )?;
            continue;
        }
        let mut wait_reason =
            match prerequisite_wait_reason(&tx, &updated_unit, &settings, paused, local_minutes)? {
                Some((reason, _)) => reason,
                None => None,
            };
        if wait_reason.is_none() && provider.provider().is_none() {
            wait_reason = Some("provider_missing".to_string());
        }
        if unit.input_digest != digest
            || unit.provider_id != provider_id
            || unit.model != model
            || unit.model_version != model_version
            || unit.wait_reason != wait_reason
        {
            db::map_db(
                "queued unit refresh",
                tx.execute(
                    "UPDATE analysis_units
                     SET input_digest = ?1, provider_id = ?2, model = ?3, model_version = ?4,
                         wait_reason = ?5, updated_at = ?6
                     WHERE unit_id = ?7 AND status = 'queued'",
                    params![
                        digest,
                        provider_id,
                        model,
                        model_version,
                        wait_reason,
                        now_text,
                        unit_id
                    ],
                ),
            )?;
        }
    }
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn scheduled_scan(state: &CoreState) -> Result<(), ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (_, local_minutes) = local_date_and_minutes(now, offset);
    for task in task_kind_order() {
        let policy = load_policy(&tx, task)?;
        if policy.trigger != AnalysisTrigger::Scheduled
            || !policy.enabled
            || !policy.outbound_authorized
            || !schedule_allows(&policy, local_minutes)
        {
            continue;
        }
        let provider = resolve_effective_provider(&tx, task)?;
        if provider.state != ProviderState::Ready {
            continue;
        }
        let Some(provider_row) = provider.provider() else {
            continue;
        };
        let (scope, _excluded) = resolve_batch_scope(&tx, None)?;
        for scope_asset in scope {
            let specs = asset_unit_specs(
                &tx,
                task,
                &scope_asset.asset,
                &scope_asset.version,
                &provider,
            )?;
            for spec in specs {
                if result_is_valid(&tx, &spec, provider_row)? {
                    continue;
                }
                if matching_inflight_unit(&tx, &spec)?.is_some() {
                    continue;
                }
                if let Some(latest) = latest_unit_for_scope(&tx, &spec)?
                    && latest.matches_spec(&spec)
                    && (latest.status == "failed" || latest.status == "unknown")
                {
                    continue;
                }
                upsert_queued_for_spec(&tx, &spec, "scheduled", None, None, &now_text)?;
            }
        }
    }
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

#[derive(Clone)]
struct Reservation {
    unit_id: i64,
    entry_id: i64,
    task_kind: TaskKind,
    asset_id: String,
    version_id: String,
    frame_key: String,
    input_digest: String,
    job_id: Option<String>,
    provider: ProviderRow,
}

const QUEUED_SCAN_BATCH: i64 = 200;

fn queued_unit_ids_after(conn: &Connection, after_unit_id: i64) -> Result<Vec<i64>, ApiError> {
    let mut statement = db::map_db(
        "queued units for dispatch prepare",
        conn.prepare(
            "SELECT unit_id FROM analysis_units
             WHERE status = 'queued' AND wait_reason IS NULL AND unit_id > ?1
             ORDER BY unit_id ASC LIMIT ?2",
        ),
    )?;
    let rows = statement
        .query_map(params![after_unit_id, QUEUED_SCAN_BATCH], |row| {
            row.get::<_, i64>(0)
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("queued units for dispatch", rows)
}

fn try_reserve_next(state: &CoreState) -> Result<Option<Reservation>, ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, local_minutes) = local_date_and_minutes(now, offset);
    let paused = derived::analysis_paused_conn(&tx)?;
    let (spent, reserved) = usage_totals(&tx, &day)?;
    let active_slots = active_reservation_count(&tx)?;
    let slots_full = active_slots >= settings.max_concurrency as u64;
    let mut reservation = None;
    let mut after_unit_id = 0i64;
    let mut semantic_plan_cache: Option<(String, SemanticPlan)> = None;
    'scan: loop {
        let queued_ids = queued_unit_ids_after(&tx, after_unit_id)?;
        let Some(last_id) = queued_ids.last().copied() else {
            break;
        };
        after_unit_id = last_id;
        for unit_id in queued_ids {
            let Some(unit) = load_unit_by_id(&tx, unit_id)? else {
                continue;
            };
            if unit.status != "queued" || unit.wait_reason.is_some() {
                continue;
            }
            if let Some(job_id) = &unit.job_id
                && let Some(cancelled) = db::map_db(
                    "dispatch job cancel check",
                    tx.query_row(
                        "SELECT 1 FROM jobs
                         WHERE job_id = ?1
                           AND (cancel_requested_at IS NOT NULL OR status = 'cancelled')",
                        params![job_id],
                        |row| row.get::<_, Option<i64>>(0),
                    )
                    .optional(),
                )?
                && cancelled.is_some()
            {
                let error_json = serde_json::to_string(&json!({
                    "reason": "job_cancelled",
                    "message": "job cancelled",
                }))
                .map_err(|error| db::internal_error("analysis cancel error encode", error))?;
                db::map_db(
                    "dispatch job cancel skip",
                    tx.execute(
                        "UPDATE analysis_units
                         SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                             finished_at = ?2, updated_at = ?2
                         WHERE unit_id = ?3 AND status = 'queued'",
                        params![error_json, now_text, unit_id],
                    ),
                )?;
                continue;
            }
            let policy = load_policy(&tx, unit.task_kind)?;
            let provider_state = resolve_effective_provider(&tx, unit.task_kind)?;
            let wait = prerequisite_wait_reason(&tx, &unit, &settings, paused, local_minutes)?;
            if let Some((reason, _)) = wait {
                db::map_db(
                    "dispatch unit wait update",
                    tx.execute(
                        "UPDATE analysis_units SET wait_reason = ?1, updated_at = ?2
                     WHERE unit_id = ?3 AND status = 'queued'",
                        params![reason, now_text, unit_id],
                    ),
                )?;
                continue;
            }
            let Some(provider) = provider_state.provider().cloned() else {
                db::map_db(
                "dispatch provider missing update",
                tx.execute(
                    "UPDATE analysis_units SET wait_reason = 'provider_missing', updated_at = ?1
                     WHERE unit_id = ?2 AND status = 'queued'",
                    params![now_text, unit_id],
                ),
            )?;
                continue;
            };
            if !budget_allows(&settings, spent, reserved, provider.cost_cents_per_call) {
                db::map_db(
                    "dispatch budget wait update",
                    tx.execute(
                        "UPDATE analysis_units SET wait_reason = 'waiting_budget', updated_at = ?1
                     WHERE unit_id = ?2 AND status = 'queued'",
                        params![now_text, unit_id],
                    ),
                )?;
                continue;
            }
            if slots_full {
                continue;
            }
            // Final authority recheck before dispatch.
            let Some(asset) = assets::load_asset(&tx, &unit.asset_id)? else {
                continue;
            };
            if asset.lifecycle != shiori_api::LifecycleState::Active
                || asset.current_version_id.as_deref() != Some(unit.version_id.as_str())
            {
                db::map_db(
                    "dispatch stale asset update",
                    tx.execute(
                        "UPDATE analysis_units
                     SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                         finished_at = ?2, updated_at = ?2
                     WHERE unit_id = ?3 AND status = 'queued'",
                        params![
                            unit_error_json(&unit_error(
                                "asset_not_active",
                                "asset is no longer active"
                            )),
                            now_text,
                            unit_id
                        ],
                    ),
                )?;
                continue;
            }
            let Some(version) = assets::load_version(&tx, &unit.version_id)? else {
                continue;
            };
            if unit.task_kind == TaskKind::SemanticAnalysis && !unit.frame_key.is_empty() {
                let identity = (
                    provider.provider_id.clone(),
                    provider.model.clone(),
                    provider.version.clone(),
                );
                if !matches!(
                    &semantic_plan_cache,
                    Some((version_id, _)) if version_id == &version.version_id
                ) {
                    semantic_plan_cache =
                        Some((version.version_id.clone(), semantic_plan(&version)?));
                }
                let Some((_, plan)) = semantic_plan_cache.as_ref() else {
                    continue;
                };
                if semantic_segment_blocked(&tx, &version, plan, &unit.frame_key, &identity)? {
                    continue;
                }
            }
            let digest = current_unit_digest(
                &tx,
                unit.task_kind,
                &asset,
                &version,
                &unit.frame_key,
                &provider_state,
            )?;
            let Some(digest) = digest else {
                db::map_db(
                    "dispatch input changed update",
                    tx.execute(
                        "UPDATE analysis_units
                     SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                         finished_at = ?2, updated_at = ?2
                     WHERE unit_id = ?3 AND status = 'queued'",
                        params![
                            unit_error_json(&unit_error("input_changed", "analysis input changed")),
                            now_text,
                            unit_id
                        ],
                    ),
                )?;
                continue;
            };
            let _ = &policy;
            let claim_spec = UnitSpec {
                task_kind: unit.task_kind,
                asset_id: unit.asset_id.clone(),
                version_id: unit.version_id.clone(),
                frame_key: unit.frame_key.clone(),
                input_digest: digest.clone(),
                provider_id: Some(provider.provider_id.clone()),
                model: Some(provider.model.clone()),
                model_version: Some(provider.version.clone()),
            };
            if let Some((other_id, _status)) =
                matching_active_exact_excluding(&tx, &claim_spec, Some(unit_id))?
            {
                merge_unit_into(&tx, unit_id, other_id, &now_text)?;
                continue;
            }
            let claimed = db::map_db(
                "dispatch unit claim",
                tx.execute(
                    "UPDATE analysis_units
                 SET status = 'running', attempts = attempts + 1, wait_reason = NULL,
                     error_json = NULL, input_digest = ?1, provider_id = ?2, model = ?3,
                     model_version = ?4, started_at = ?5, finished_at = NULL, updated_at = ?5
                 WHERE unit_id = ?6 AND status = 'queued'",
                    params![
                        digest,
                        provider.provider_id,
                        provider.model,
                        provider.version,
                        now_text,
                        unit_id
                    ],
                ),
            )?;
            if claimed == 0 {
                continue;
            }
            db::map_db(
                "analysis usage reserve",
                tx.execute(
                    "INSERT INTO analysis_usage(
                    day, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                    provider_id, model, model_version, input_digest, cost_cents,
                    status, created_at, settled_at, failure_reason
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                           'reserved', ?13, NULL, NULL)",
                    params![
                        day,
                        unit.job_id,
                        unit_id,
                        unit.task_kind.as_str(),
                        unit.asset_id,
                        unit.version_id,
                        unit.frame_key,
                        provider.provider_id,
                        provider.model,
                        provider.version,
                        digest,
                        provider.cost_cents_per_call.min(i64::MAX as u64) as i64,
                        now_text,
                    ],
                ),
            )?;
            let entry_id: i64 = db::map_db(
                "analysis usage entry id",
                tx.query_row("SELECT last_insert_rowid()", [], |row| row.get(0)),
            )?;
            reservation = Some(Reservation {
                unit_id,
                entry_id,
                task_kind: unit.task_kind,
                asset_id: unit.asset_id,
                version_id: unit.version_id,
                frame_key: unit.frame_key,
                input_digest: digest,
                job_id: unit.job_id,
                provider,
            });
            break 'scan;
        }
        if slots_full {
            break;
        }
    }
    db::map_db("transaction commit", tx.commit())?;
    Ok(reservation)
}

pub(crate) fn spawn_scheduler(state: Arc<CoreState>) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("shiori-analysis".to_string())
        .spawn(move || run_scheduler(state))
}

#[derive(Default)]
struct SchedulerClock {
    last_day: Option<String>,
    scheduled_in_window: [bool; 4],
}

fn run_scheduler(state: Arc<CoreState>) {
    let mut handles: Vec<JoinHandle<()>> = Vec::new();
    let mut clock = SchedulerClock::default();
    loop {
        if state.shutdown.is_requested() {
            break;
        }
        let mut remaining = Vec::new();
        for handle in handles.drain(..) {
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                remaining.push(handle);
            }
        }
        handles = remaining;

        if let Err(error) = scheduler_tick(&state, &mut handles, &mut clock) {
            log_analysis_error("tick", &error);
        }
        if !crate::worker::sleep_interruptible(Duration::from_millis(50), &state.shutdown) {
            break;
        }
    }
    let deadline = Instant::now() + http_timeout() + Duration::from_secs(2);
    for handle in handles {
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
    if let Err(error) = reconcile_jobs(&state) {
        log_analysis_error("shutdown_reconcile", &error);
    }
}

fn scheduler_transitions(state: &CoreState, clock: &mut SchedulerClock) -> Result<bool, ApiError> {
    let conn = state.db.lock();
    let settings = load_settings(&conn)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, local_minutes) = local_date_and_minutes(now_epoch(), offset);
    let mut changed = clock.last_day.as_deref() != Some(day.as_str());
    clock.last_day = Some(day);
    for (index, task) in task_kind_order().into_iter().enumerate() {
        let policy = load_policy(&conn, task)?;
        let open =
            policy.trigger == AnalysisTrigger::Scheduled && schedule_allows(&policy, local_minutes);
        if clock.scheduled_in_window[index] != open {
            clock.scheduled_in_window[index] = open;
            changed = true;
        }
    }
    Ok(changed)
}

fn rollback_reservation(state: &CoreState, reservation: &Reservation) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    db::map_db(
        "reservation rollback usage",
        tx.execute(
            "UPDATE analysis_usage
             SET status = 'cancelled', settled_at = ?1, failure_reason = NULL
             WHERE entry_id = ?2 AND status = 'reserved'",
            params![now_text, reservation.entry_id],
        ),
    )?;
    db::map_db(
        "reservation rollback unit",
        tx.execute(
            "UPDATE analysis_units
             SET status = 'queued', wait_reason = NULL, error_json = NULL,
                 started_at = NULL, finished_at = NULL,
                 attempts = CASE WHEN attempts > 0 THEN attempts - 1 ELSE 0 END,
                 updated_at = ?1
             WHERE unit_id = ?2 AND status = 'running'",
            params![now_text, reservation.unit_id],
        ),
    )?;
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    mark_analysis_dirty();
    Ok(())
}

fn scheduler_tick(
    state: &Arc<CoreState>,
    handles: &mut Vec<JoinHandle<()>>,
    clock: &mut SchedulerClock,
) -> Result<(), ApiError> {
    let transition_dirty = scheduler_transitions(state, clock)?;
    let dirty = take_analysis_dirty() || transition_dirty;
    if dirty {
        scheduled_scan(state)?;
        refresh_queued_units(state)?;
    }
    loop {
        if state.shutdown.is_requested() {
            break;
        }
        let Some(reservation) = try_reserve_next(state)? else {
            break;
        };
        if fault::analysis_spawn_fail() {
            rollback_reservation(state, &reservation)?;
            log_analysis_error(
                "spawn",
                &db::internal_error("analysis call spawn", "simulated spawn failure"),
            );
            break;
        }
        let worker_state = Arc::clone(state);
        let worker_reservation = reservation.clone();
        let handle = match thread::Builder::new()
            .name("shiori-analysis-call".to_string())
            .spawn(move || analysis_call_worker(worker_state, worker_reservation))
        {
            Ok(handle) => handle,
            Err(error) => {
                rollback_reservation(state, &reservation)?;
                log_analysis_error("spawn", &db::internal_error("analysis call spawn", error));
                break;
            }
        };
        handles.push(handle);
    }
    reconcile_jobs(state)?;
    Ok(())
}

fn log_analysis_error(context: &str, error: &ApiError) {
    crate::log::error(
        "analysis_error",
        &[
            ("context", Value::String(context.to_string())),
            ("error_code", Value::String(error.code.as_str().to_string())),
            ("detail", Value::String(error.to_string())),
        ],
    );
}

// ---------------------------------------------------------------------------
// Provider request preparation, HTTP transport and response validation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum ValidatedOutput {
    Semantic(Value),
    Ocr(Value),
    Embedding(Vec<f32>),
}

#[derive(Debug, Clone)]
struct OcrFrameContext {
    frame_key: String,
    width: u32,
    height: u32,
}

struct PreparedRequest {
    body: Value,
    semantic_frame_keys: Option<Vec<String>>,
    semantic_target_frame_keys: Option<Vec<String>>,
    ocr_frame: Option<OcrFrameContext>,
    input_digest: String,
}

enum CallOutcome {
    Success {
        output: ValidatedOutput,
        http_status: u16,
        duration_ms: u64,
        request_bytes: u64,
        response_bytes: u64,
    },
    ProviderFailure {
        error: AnalysisUnitError,
        consume_budget: bool,
        http_status: Option<u16>,
        duration_ms: u64,
        request_bytes: u64,
        response_bytes: u64,
        attempted: bool,
    },
    Stale {
        error: AnalysisUnitError,
    },
    RetryLater {
        wait_reason: Option<String>,
    },
}

enum PrepError {
    Stale(AnalysisUnitError),
    NoCall(AnalysisUnitError),
}

fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, ApiError> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| db::internal_error("analysis png header", error))?;
        writer
            .write_image_data(rgba)
            .map_err(|error| db::internal_error("analysis png write", error))?;
    }
    Ok(output)
}

fn build_semantic_input(
    state: &CoreState,
    asset: &AssetRow,
    version: &VersionRow,
    segment_key: &str,
    expected_digest: &str,
) -> Result<PreparedRequest, PrepError> {
    let plan = semantic_plan(version)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let Some(segment) = plan
        .segments
        .iter()
        .find(|segment| segment.key == segment_key)
    else {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "semantic segment is no longer planned",
        )));
    };
    if segment.input_digest != expected_digest {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "analysis input changed",
        )));
    }
    let input_digest = segment.input_digest.clone();
    let preview_kind_value = segment.preview_kind;
    let segment_columns = segment.columns;
    let segment_frames = segment.frames.clone();
    let segment_index = segment.index;
    let segment_count = segment.count;
    let segment_kind = segment.kind;
    let segment_target_indices = segment.target_indices.clone();
    let target_frame_keys = plan.target_frame_keys.clone();
    let total_frames = target_frame_keys.len();
    let sequence = plan.sequence.clone();
    let manifest_sequence = plan.manifest_sequence.clone();
    let files = preview::load_version_preview_files(state.library.root(), version)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let descriptor = processor::selected_processor(preview_kind_value)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let input = PreviewInput {
        asset_id: version.asset_id.clone(),
        version_id: version.version_id.clone(),
        kind: preview_kind_value,
        background: PreviewBackground::Checkerboard,
        sequence,
        manifest_sequence,
        frames: segment_frames,
        columns: segment_columns,
        processor: descriptor,
        draft: None,
        files: &files,
    };
    let plan = preview::plan_preview(&input)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let png = preview::render_plan_png(&plan, &files)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let mut frame_manifest = Vec::with_capacity(plan.manifest.frames.len());
    let mut frame_keys = Vec::with_capacity(plan.manifest.frames.len());
    for frame in &plan.manifest.frames {
        frame_keys.push(frame.frame_key.clone());
        let mut entry = Map::new();
        entry.insert("label".to_string(), Value::from(frame.label));
        entry.insert("index".to_string(), Value::from(frame.index));
        entry.insert(
            "frame_key".to_string(),
            Value::String(frame.frame_key.clone()),
        );
        entry.insert("empty".to_string(), Value::Bool(frame.empty));
        if let Some(time_ms) = frame.time_ms {
            entry.insert("time_ms".to_string(), Value::from(time_ms));
        }
        frame_manifest.push(Value::Object(entry));
    }
    let preview_kind = match preview_kind_value {
        PreviewKind::Filmstrip => "filmstrip",
        _ => "contact_sheet",
    };
    let input = json!({
        "asset_id": version.asset_id,
        "version_id": version.version_id,
        "input_digest": input_digest,
        "asset_class": crate::assets::asset_class_as_str(asset.asset_class),
        "preview_kind": preview_kind,
        "image_base64": image_base64,
        "mime": "image/png",
        "width": plan.manifest.width,
        "height": plan.manifest.height,
        "frame_manifest": frame_manifest,
        "segment": {
            "index": segment_index,
            "count": segment_count,
            "kind": segment_kind.as_str(),
            "frame_indices": segment_target_indices,
            "total_frames": total_frames,
        },
    });
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: Some(frame_keys),
        semantic_target_frame_keys: Some(target_frame_keys),
        ocr_frame: None,
        input_digest,
    })
}

fn build_text_input(
    conn: &Connection,
    asset: &AssetRow,
    version: &VersionRow,
) -> Result<PreparedRequest, ApiError> {
    let data = text_input_for(conn, asset, version)?;
    let digest = data.digest()?;
    let fields = json!({
        "title": data.title,
        "summary": data.summary,
        "description": data.description,
        "category": data.category,
        "series": data.series,
        "applicable_scenes": data.applicable_scenes,
        "avoid_scenes": data.avoid_scenes,
        "notes": data.notes,
        "tags": data.tags,
    });
    let input = json!({
        "asset_id": asset.asset_id,
        "version_id": version.version_id,
        "input_digest": digest,
        "text": data.render_text(),
        "fields": fields,
        "aliases": data.aliases,
        "semantic_summary": data.semantic_summary,
        "semantic_tags": data.semantic_tags,
        "ocr": data.ocr,
    });
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: None,
        semantic_target_frame_keys: None,
        ocr_frame: None,
        input_digest: digest,
    })
}

fn build_visual_input(
    state: &CoreState,
    version: &VersionRow,
    frame_key: &str,
    provider_identity: &(String, String, String),
) -> Result<PreparedRequest, PrepError> {
    let Some(frame) = version
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == frame_key)
    else {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "frame is no longer present",
        )));
    };
    if frame.empty {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "frame is now an empty slot",
        )));
    }
    let files = preview::load_version_preview_files(state.library.root(), version)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let file = files
        .iter()
        .find(|file| {
            file.info.role == frame.source_file && file.info.ordinal == frame.source_file_ordinal
        })
        .ok_or_else(|| {
            PrepError::NoCall(unit_error(
                "input_unavailable",
                "frame source file is unavailable",
            ))
        })?;
    let display = frame.frame_size();
    let canvas = processor::compose_frame_pixels(
        &file.pixels.rgba,
        file.pixels.width,
        file.pixels.height,
        frame.rect,
        frame.rotated.unwrap_or(false),
        frame.trim,
        display.width,
        display.height,
    )
    .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let png = encode_png_rgba(display.width, display.height, &canvas)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let selected = preview::SelectedFrame {
        frame_key: frame.key.clone(),
        empty: frame.empty,
        source_file: frame.source_file,
        source_file_ordinal: frame.source_file_ordinal,
        source_rect: frame.rect,
        rotated: frame.rotated,
        trim: frame.trim,
        source_size: frame.source_size,
        pivot: frame.pivot,
        time_ms: None,
    };
    let fingerprint =
        preview::frame_fingerprint(&file.info.blob_sha256, &version.version_id, &selected, None);
    let pixel_sha256 = sha256_hex(&canvas);
    let input_digest = visual_digest_for(version, frame, provider_identity)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let mut input = json!({
        "asset_id": version.asset_id,
        "version_id": version.version_id,
        "frame_key": frame.key,
        "input_digest": input_digest,
        "image_base64": image_base64,
        "mime": "image/png",
        "width": display.width,
        "height": display.height,
        "source_digest": file.info.blob_sha256,
        "frame": {
            "source_file": crate::assets::role_as_str(frame.source_file),
            "rect": serialize_value(&frame.rect).map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?,
            "rotated": frame.rotated.unwrap_or(false),
            "trim": frame.trim.map(|rect| serialize_value(&rect)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?,
            "source_size": frame.source_size.map(|size| serialize_value(&size)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?,
            "pivot": frame.pivot.map(|pivot| serialize_value(&pivot)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?,
            "empty": frame.empty,
            "fingerprint": fingerprint,
            "pixel_sha256": pixel_sha256,
        },
    });
    if frame.source_file_ordinal != 0
        && let Some(frame_object) = input.get_mut("frame").and_then(Value::as_object_mut)
    {
        frame_object.insert(
            "source_file_ordinal".to_string(),
            json!(frame.source_file_ordinal),
        );
    }
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: None,
        semantic_target_frame_keys: None,
        ocr_frame: None,
        input_digest,
    })
}

fn build_ocr_input(
    state: &CoreState,
    version: &VersionRow,
    frame_key: &str,
    provider_identity: &(String, String, String),
) -> Result<PreparedRequest, PrepError> {
    let Some(frame) = version
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == frame_key)
    else {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "frame is no longer present",
        )));
    };
    if frame.empty {
        return Err(PrepError::Stale(unit_error(
            "input_changed",
            "frame is now an empty slot",
        )));
    }
    let files = preview::load_version_preview_files(state.library.root(), version)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let file = files
        .iter()
        .find(|file| {
            file.info.role == frame.source_file && file.info.ordinal == frame.source_file_ordinal
        })
        .ok_or_else(|| {
            PrepError::NoCall(unit_error(
                "input_unavailable",
                "frame source file is unavailable",
            ))
        })?;
    let display = frame.frame_size();
    let canvas = processor::compose_frame_pixels(
        &file.pixels.rgba,
        file.pixels.width,
        file.pixels.height,
        frame.rect,
        frame.rotated.unwrap_or(false),
        frame.trim,
        display.width,
        display.height,
    )
    .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let png = encode_png_rgba(display.width, display.height, &canvas)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let selected = preview::SelectedFrame {
        frame_key: frame.key.clone(),
        empty: frame.empty,
        source_file: frame.source_file,
        source_file_ordinal: frame.source_file_ordinal,
        source_rect: frame.rect,
        rotated: frame.rotated,
        trim: frame.trim,
        source_size: frame.source_size,
        pivot: frame.pivot,
        time_ms: None,
    };
    let fingerprint =
        preview::frame_fingerprint(&file.info.blob_sha256, &version.version_id, &selected, None);
    let pixel_sha256 = sha256_hex(&canvas);
    let input_digest = ocr_digest_for(version, frame, provider_identity)
        .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?;
    let mut input = json!({
        "asset_id": version.asset_id,
        "version_id": version.version_id,
        "frame_key": frame.key,
        "input_digest": input_digest,
        "image_base64": image_base64,
        "mime": "image/png",
        "width": display.width,
        "height": display.height,
        "source_digest": file.info.blob_sha256,
        "frame": {
            "source_file": crate::assets::role_as_str(frame.source_file),
            "rect": serialize_value(&frame.rect).map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?,
            "rotated": frame.rotated.unwrap_or(false),
            "trim": frame.trim.map(|rect| serialize_value(&rect)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?,
            "source_size": frame.source_size.map(|size| serialize_value(&size)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?,
            "pivot": frame.pivot.map(|pivot| serialize_value(&pivot)).transpose().map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?,
            "empty": frame.empty,
            "fingerprint": fingerprint,
            "pixel_sha256": pixel_sha256,
        },
    });
    if frame.source_file_ordinal != 0
        && let Some(frame_object) = input.get_mut("frame").and_then(Value::as_object_mut)
    {
        frame_object.insert(
            "source_file_ordinal".to_string(),
            json!(frame.source_file_ordinal),
        );
    }
    Ok(PreparedRequest {
        body: input,
        semantic_frame_keys: None,
        semantic_target_frame_keys: None,
        ocr_frame: Some(OcrFrameContext {
            frame_key: frame.key.clone(),
            width: display.width,
            height: display.height,
        }),
        input_digest,
    })
}

fn prepare_request(
    state: &CoreState,
    reservation: &Reservation,
) -> Result<PreparedRequest, PrepError> {
    match reservation.task_kind {
        TaskKind::SemanticAnalysis => {
            let (asset, version) = {
                let conn = state.db.lock();
                let asset = assets::load_asset(&conn, &reservation.asset_id)
                    .map_err(|error| {
                        PrepError::NoCall(unit_error("input_unavailable", error.message))
                    })?
                    .ok_or_else(|| {
                        PrepError::Stale(unit_error(
                            "asset_not_active",
                            "asset is no longer active",
                        ))
                    })?;
                let version = assets::load_version(&conn, &reservation.version_id)
                    .map_err(|error| {
                        PrepError::NoCall(unit_error("input_unavailable", error.message))
                    })?
                    .ok_or_else(|| {
                        PrepError::Stale(unit_error("version_changed", "asset version changed"))
                    })?;
                (asset, version)
            };
            build_semantic_input(
                state,
                &asset,
                &version,
                &reservation.frame_key,
                &reservation.input_digest,
            )
        }
        TaskKind::TextEmbedding => {
            let conn = state.db.lock();
            let asset = assets::load_asset(&conn, &reservation.asset_id)
                .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?
                .ok_or_else(|| {
                    PrepError::Stale(unit_error("asset_not_active", "asset is no longer active"))
                })?;
            let version = assets::load_version(&conn, &reservation.version_id)
                .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))?
                .ok_or_else(|| {
                    PrepError::Stale(unit_error("version_changed", "asset version changed"))
                })?;
            build_text_input(&conn, &asset, &version)
                .map_err(|error| PrepError::NoCall(unit_error("input_unavailable", error.message)))
        }
        TaskKind::VisualEmbedding | TaskKind::Ocr => {
            let version = {
                let conn = state.db.lock();
                assets::load_version(&conn, &reservation.version_id)
                    .map_err(|error| {
                        PrepError::NoCall(unit_error("input_unavailable", error.message))
                    })?
                    .ok_or_else(|| {
                        PrepError::Stale(unit_error("version_changed", "asset version changed"))
                    })?
            };
            let identity = (
                reservation.provider.provider_id.clone(),
                reservation.provider.model.clone(),
                reservation.provider.version.clone(),
            );
            if reservation.task_kind == TaskKind::Ocr {
                build_ocr_input(state, &version, &reservation.frame_key, &identity)
            } else {
                build_visual_input(state, &version, &reservation.frame_key, &identity)
            }
        }
        TaskKind::QueryEmbedding | TaskKind::MultimodalRerank | TaskKind::Unknown => {
            Err(PrepError::NoCall(unit_error(
                "input_unavailable",
                "query embeddings are not background analysis units",
            )))
        }
    }
}

struct ParsedEndpoint {
    host: String,
    port: u16,
    authority: String,
    path: String,
}

fn parse_endpoint(endpoint: &str) -> Result<ParsedEndpoint, ()> {
    let rest = endpoint.strip_prefix("http://").ok_or(())?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, tail)) => (authority, format!("/{tail}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let Some((host, rest)) = stripped.split_once(']') else {
            return Err(());
        };
        let port = match rest.strip_prefix(':') {
            Some(port) => port.parse::<u16>().map_err(|_| ())?,
            None => 80,
        };
        (host.to_string(), port)
    } else if let Some((host, port)) = authority.split_once(':') {
        let port = port.parse::<u16>().map_err(|_| ())?;
        (host.to_string(), port)
    } else {
        (authority.to_string(), 80)
    };
    Ok(ParsedEndpoint {
        host,
        port,
        authority: authority.to_string(),
        path,
    })
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
    response_bytes: usize,
}

#[derive(Debug)]
enum HttpError {
    Unreachable,
    Timeout,
    ResponseTooLarge,
    Protocol,
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut output = Vec::new();
    loop {
        let Some(line_end) = data.windows(2).position(|w| w == b"\r\n") else {
            return Err(HttpError::Protocol);
        };
        let size_text = std::str::from_utf8(&data[..line_end]).map_err(|_| HttpError::Protocol)?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        if size_text.is_empty() {
            return Err(HttpError::Protocol);
        }
        let size = usize::from_str_radix(size_text, 16).map_err(|_| HttpError::Protocol)?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(output);
        }
        let Some(output_len) = output.len().checked_add(size) else {
            return Err(HttpError::ResponseTooLarge);
        };
        if output_len > MAX_RESPONSE_BYTES {
            return Err(HttpError::ResponseTooLarge);
        }
        let Some(chunk_end) = size.checked_add(2) else {
            return Err(HttpError::ResponseTooLarge);
        };
        if data.len() < chunk_end {
            return Err(HttpError::Protocol);
        }
        output.extend_from_slice(&data[..size]);
        if &data[size..chunk_end] != b"\r\n" {
            return Err(HttpError::Protocol);
        }
        data = &data[chunk_end..];
    }
}

fn remaining_before(deadline: Instant) -> Result<Duration, HttpError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(HttpError::Timeout);
    }
    Ok((deadline - now).max(Duration::from_millis(1)))
}

fn http_post(
    endpoint: &str,
    body: &[u8],
    authorization: Option<&str>,
) -> Result<HttpResponse, HttpError> {
    let parsed = parse_endpoint(endpoint).map_err(|_| HttpError::Protocol)?;
    let address_text = if parsed.host.contains(':') {
        format!("[{}]:{}", parsed.host, parsed.port)
    } else {
        format!("{}:{}", parsed.host, parsed.port)
    };
    let addresses: Vec<SocketAddr> = address_text
        .to_socket_addrs()
        .map_err(|_| HttpError::Unreachable)?
        .collect();
    let deadline = Instant::now() + http_timeout();
    let mut stream = None;
    let mut last_error = HttpError::Unreachable;
    for address in addresses {
        let remaining = remaining_before(deadline)?;
        match TcpStream::connect_timeout(&address, remaining) {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                last_error = HttpError::Timeout;
            }
            Err(_) => {
                last_error = HttpError::Unreachable;
            }
        }
    }
    let Some(mut stream) = stream else {
        return Err(last_error);
    };
    let _ = stream.set_read_timeout(Some(remaining_before(deadline)?));
    let _ = stream.set_write_timeout(Some(remaining_before(deadline)?));
    let mut head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        parsed.path,
        parsed.authority,
        body.len()
    );
    if let Some(token) = authorization {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.set_write_timeout(Some(remaining_before(deadline)?));
    stream.write_all(head.as_bytes()).map_err(|error| {
        if matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            HttpError::Timeout
        } else {
            HttpError::Unreachable
        }
    })?;
    let _ = stream.set_write_timeout(Some(remaining_before(deadline)?));
    stream.write_all(body).map_err(|error| {
        if matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            HttpError::Timeout
        } else {
            HttpError::Unreachable
        }
    })?;
    stream.flush().map_err(|error| {
        if matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            HttpError::Timeout
        } else {
            HttpError::Unreachable
        }
    })?;

    let max_raw = MAX_RESPONSE_BYTES + 64 * 1024;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut header_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    loop {
        let remaining = remaining_before(deadline)?;
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if raw.len() > max_raw {
                    return Err(HttpError::ResponseTooLarge);
                }
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    header_end = Some(end);
                    let head_text = String::from_utf8_lossy(&raw[..pos]);
                    for line in head_text.lines().skip(1) {
                        if let Some((name, value)) = line.split_once(':') {
                            let name = name.trim().to_ascii_lowercase();
                            let value = value.trim().to_ascii_lowercase();
                            if name == "content-length" {
                                let length =
                                    value.parse::<usize>().map_err(|_| HttpError::Protocol)?;
                                if length > MAX_RESPONSE_BYTES {
                                    return Err(HttpError::ResponseTooLarge);
                                }
                                content_length = Some(length);
                            } else if name == "transfer-encoding" && value.contains("chunked") {
                                chunked = true;
                            }
                        }
                    }
                }
                if let Some(end) = header_end
                    && !chunked
                    && let Some(length) = content_length
                {
                    let Some(total) = end.checked_add(length) else {
                        return Err(HttpError::Protocol);
                    };
                    if raw.len() >= total {
                        break;
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(HttpError::Timeout);
            }
            Err(_) => return Err(HttpError::Unreachable),
        }
    }
    if Instant::now() >= deadline {
        return Err(HttpError::Timeout);
    }
    let Some(end) = header_end else {
        return Err(HttpError::Protocol);
    };
    let head_text = String::from_utf8_lossy(&raw[..end - 4]);
    let mut lines = head_text.lines();
    let Some(status_line) = lines.next() else {
        return Err(HttpError::Protocol);
    };
    let mut parts = status_line.split_whitespace();
    let _version = parts.next().ok_or(HttpError::Protocol)?;
    let status = parts
        .next()
        .and_then(|text| text.parse::<u16>().ok())
        .ok_or(HttpError::Protocol)?;
    let raw_body = &raw[end..];
    let response_bytes = raw_body.len();
    let body = if chunked {
        decode_chunked(raw_body)?
    } else if let Some(length) = content_length {
        if raw_body.len() < length {
            return Err(HttpError::Protocol);
        }
        raw_body[..length].to_vec()
    } else {
        raw_body.to_vec()
    };
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(HttpError::ResponseTooLarge);
    }
    Ok(HttpResponse {
        status,
        body,
        response_bytes,
    })
}

fn schema_error(message: impl Into<String>) -> AnalysisUnitError {
    unit_error("provider_invalid_schema", message)
}

fn validate_string_list(
    value: &Value,
    field: &str,
    max_items: usize,
) -> Result<Vec<String>, AnalysisUnitError> {
    let Some(items) = value.as_array() else {
        return Err(schema_error(format!("{field} must be an array")));
    };
    if items.len() > max_items {
        return Err(schema_error(format!("{field} has too many items")));
    }
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(schema_error(format!("{field} items must be strings")));
        };
        if text.is_empty() || text.chars().count() > 128 {
            return Err(schema_error(format!("{field} items have invalid length")));
        }
        result.push(text.to_string());
    }
    Ok(result)
}

fn validate_embedding_response(value: &Value) -> Result<ValidatedOutput, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("response must be a JSON object"));
    };
    let Some(embedding) = object.get("embedding") else {
        return Err(schema_error("missing field `embedding`"));
    };
    let Some(items) = embedding.as_array() else {
        return Err(schema_error("embedding must be an array"));
    };
    if items.is_empty() || items.len() > MAX_EMBEDDING_DIMENSIONS {
        return Err(schema_error("embedding length is out of range"));
    }
    let mut vector = Vec::with_capacity(items.len());
    for item in items {
        let Some(number) = item.as_f64() else {
            return Err(schema_error("embedding values must be numbers"));
        };
        if !number.is_finite() {
            return Err(schema_error("embedding values must be finite"));
        }
        let as_f32 = number as f32;
        if !as_f32.is_finite() {
            return Err(schema_error("embedding values must be finite"));
        }
        vector.push(as_f32);
    }
    Ok(ValidatedOutput::Embedding(vector))
}

fn validate_semantic_frames_seen(
    value: Option<&Value>,
    frame_keys: &[String],
) -> Result<Vec<String>, AnalysisUnitError> {
    if frame_keys.len() > MAX_SEMANTIC_SEGMENT_FRAMES {
        return Err(schema_error("request frame_manifest exceeds 64 frames"));
    }
    let Some(value) = value else {
        return Ok(frame_keys.to_vec());
    };
    let Some(items) = value.as_array() else {
        return Err(schema_error("frames_seen must be an array"));
    };
    if items.is_empty() {
        return Err(schema_error("frames_seen must not be empty"));
    }
    if items.len() > MAX_SEMANTIC_SEGMENT_FRAMES {
        return Err(schema_error("frames_seen has too many items"));
    }
    let allowed: HashSet<&str> = frame_keys.iter().map(String::as_str).collect();
    let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let Some(key) = item.as_str() else {
            return Err(schema_error("frames_seen items must be strings"));
        };
        if key.is_empty() || key.chars().count() > 128 || key.chars().any(char::is_control) {
            return Err(schema_error("frames_seen items have invalid length"));
        }
        if !allowed.contains(key) {
            return Err(schema_error(
                "frames_seen must be a subset of the request frame_manifest",
            ));
        }
        if !seen.insert(key.to_string()) {
            return Err(schema_error("frames_seen must not contain duplicates"));
        }
        result.push(key.to_string());
    }
    Ok(result)
}

fn validate_semantic_response(
    value: &Value,
    frame_keys: &[String],
    target_frame_keys: &[String],
) -> Result<ValidatedOutput, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("response must be a JSON object"));
    };
    let Some(summary) = object.get("summary") else {
        return Err(schema_error("missing field `summary`"));
    };
    let Some(summary_text) = summary.as_str() else {
        return Err(schema_error("summary must be a string"));
    };
    if summary_text.chars().count() > 8192 {
        return Err(schema_error("summary is too long"));
    }
    let description = match object.get("description") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(schema_error("description must be a string")),
    };
    let tags = match object.get("tags") {
        None => Vec::new(),
        Some(value) => validate_string_list(value, "tags", 64)?,
    };
    let applicable_scenes = match object.get("applicable_scenes") {
        None => Vec::new(),
        Some(value) => validate_string_list(value, "applicable_scenes", 64)?,
    };
    let avoid_scenes = match object.get("avoid_scenes") {
        None => Vec::new(),
        Some(value) => validate_string_list(value, "avoid_scenes", 64)?,
    };
    let stage_hints = match object.get("stage_hints") {
        None => None,
        Some(Value::Object(hints)) => {
            for key in hints.keys() {
                if !matches!(key.as_str(), "start_frame" | "peak_frame" | "fade_frame") {
                    return Err(schema_error("unknown field in stage_hints"));
                }
            }
            for value in hints.values() {
                let valid = match value {
                    Value::String(text) => !text.is_empty() && text.chars().count() <= 128,
                    Value::Number(number) => number.as_u64().is_some(),
                    _ => false,
                };
                if !valid {
                    return Err(schema_error(
                        "stage_hints values must be frame keys or labels",
                    ));
                }
            }
            Some(Value::Object(hints.clone()))
        }
        Some(_) => return Err(schema_error("stage_hints must be an object")),
    };
    let stages = match object.get("stages") {
        None => None,
        Some(Value::Array(items)) => {
            if items.len() > 64 {
                return Err(schema_error("stages has too many items"));
            }
            for item in items {
                let Some(stage) = item.as_object() else {
                    return Err(schema_error("stages items must be objects"));
                };
                if stage.is_empty() {
                    return Err(schema_error("stages items must not be empty"));
                }
            }
            Some(Value::Array(items.clone()))
        }
        Some(_) => return Err(schema_error("stages must be an array")),
    };
    let confidence = match object.get("confidence") {
        None => None,
        Some(value) => {
            let Some(number) = value.as_f64() else {
                return Err(schema_error("confidence must be a number"));
            };
            if !number.is_finite() || !(0.0..=1.0).contains(&number) {
                return Err(schema_error("confidence must be between 0 and 1"));
            }
            Some(number)
        }
    };
    let frames_seen = validate_semantic_frames_seen(object.get("frames_seen"), frame_keys)?;
    let seen_set: HashSet<String> = frames_seen.iter().cloned().collect();
    let coverage_intervals = coverage_intervals_for(target_frame_keys, &seen_set);
    let coverage_intervals_value = serde_json::to_value(&coverage_intervals)
        .map_err(|error| schema_error(format!("coverage intervals encode failed: {error}")))?;
    let mut result = Map::new();
    result.insert(
        "summary".to_string(),
        Value::String(summary_text.to_string()),
    );
    if let Some(description) = description {
        result.insert("description".to_string(), Value::String(description));
    }
    result.insert(
        "tags".to_string(),
        Value::Array(tags.into_iter().map(Value::String).collect()),
    );
    result.insert(
        "applicable_scenes".to_string(),
        Value::Array(applicable_scenes.into_iter().map(Value::String).collect()),
    );
    result.insert(
        "avoid_scenes".to_string(),
        Value::Array(avoid_scenes.into_iter().map(Value::String).collect()),
    );
    if let Some(stage_hints) = stage_hints {
        result.insert("stage_hints".to_string(), stage_hints);
    }
    if let Some(stages) = stages {
        result.insert("stages".to_string(), stages);
    }
    if let Some(confidence) = confidence {
        result.insert("confidence".to_string(), Value::from(confidence));
    }
    result.insert(
        "frames_seen".to_string(),
        Value::Array(frames_seen.into_iter().map(Value::String).collect()),
    );
    result.insert("coverage_intervals".to_string(), coverage_intervals_value);
    Ok(ValidatedOutput::Semantic(Value::Object(result)))
}

fn validate_ocr_rect(
    value: &Value,
    image_width: u32,
    image_height: u32,
) -> Result<Rect, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("region must be an object"));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "x" | "y" | "width" | "height") {
            return Err(schema_error("unknown field in region"));
        }
    }
    let read_u32 = |field: &str| -> Result<u32, AnalysisUnitError> {
        let Some(value) = object.get(field) else {
            return Err(schema_error(format!("missing field `{field}` in region")));
        };
        let Some(number) = value.as_u64() else {
            return Err(schema_error(format!(
                "region {field} must be a non-negative integer"
            )));
        };
        u32::try_from(number).map_err(|_| schema_error(format!("region {field} is out of range")))
    };
    let x = read_u32("x")?;
    let y = read_u32("y")?;
    let width = read_u32("width")?;
    let height = read_u32("height")?;
    if width == 0 || height == 0 {
        return Err(schema_error("region width and height must be positive"));
    }
    let Some(right) = x.checked_add(width) else {
        return Err(schema_error("region exceeds image bounds"));
    };
    let Some(bottom) = y.checked_add(height) else {
        return Err(schema_error("region exceeds image bounds"));
    };
    if right > image_width || bottom > image_height {
        return Err(schema_error("region exceeds image bounds"));
    }
    Ok(Rect {
        x,
        y,
        width,
        height,
    })
}

fn validate_confidence(value: &Value, field: &str) -> Result<f64, AnalysisUnitError> {
    let Some(number) = value.as_f64() else {
        return Err(schema_error(format!("{field} must be a number")));
    };
    if !number.is_finite() || !(0.0..=1.0).contains(&number) {
        return Err(schema_error(format!("{field} must be between 0 and 1")));
    }
    Ok(number)
}

fn validate_ocr_response(
    value: &Value,
    context: &OcrFrameContext,
) -> Result<ValidatedOutput, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("response must be a JSON object"));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "frame_key" | "regions" | "confidence" | "frames_seen"
        ) {
            return Err(schema_error(format!("unknown field `{key}`")));
        }
    }
    if let Some(frame_key) = object.get("frame_key") {
        let Some(text) = frame_key.as_str() else {
            return Err(schema_error("frame_key must be a string"));
        };
        if text != context.frame_key {
            return Err(schema_error("frame_key does not match the unit frame"));
        }
    }
    let Some(regions) = object.get("regions") else {
        return Err(schema_error("missing field `regions`"));
    };
    let Some(items) = regions.as_array() else {
        return Err(schema_error("regions must be an array"));
    };
    if items.len() > MAX_OCR_REGIONS {
        return Err(schema_error("regions has too many items"));
    }
    let mut validated_regions = Vec::with_capacity(items.len());
    let mut total_chars = 0usize;
    for item in items {
        let Some(region_object) = item.as_object() else {
            return Err(schema_error("regions items must be objects"));
        };
        for key in region_object.keys() {
            if !matches!(key.as_str(), "text" | "region" | "confidence") {
                return Err(schema_error(format!(
                    "unknown field `{key}` in regions item"
                )));
            }
        }
        let Some(text) = region_object.get("text") else {
            return Err(schema_error("missing field `text` in regions item"));
        };
        let Some(text) = text.as_str() else {
            return Err(schema_error("region text must be a string"));
        };
        if text.trim().is_empty() {
            return Err(schema_error("region text must not be empty"));
        }
        if text
            .chars()
            .any(|ch| ch != '\n' && ch != '\r' && ch != '\t' && ch.is_control())
        {
            return Err(schema_error("region text contains control characters"));
        }
        let char_count = text.chars().count();
        if char_count > MAX_OCR_TEXT_CHARS {
            return Err(schema_error("region text is too long"));
        }
        total_chars = total_chars.saturating_add(char_count);
        if total_chars > MAX_OCR_TOTAL_CHARS {
            return Err(schema_error("total ocr text is too long"));
        }
        let Some(rect_value) = region_object.get("region") else {
            return Err(schema_error("missing field `region` in regions item"));
        };
        let rect = validate_ocr_rect(rect_value, context.width, context.height)?;
        let confidence = match region_object.get("confidence") {
            None => None,
            Some(value) => Some(validate_confidence(value, "confidence")?),
        };
        let mut stored = Map::new();
        stored.insert("text".to_string(), Value::String(text.to_string()));
        stored.insert(
            "region".to_string(),
            serialize_value(&rect).map_err(|error| schema_error(error.message))?,
        );
        if let Some(confidence) = confidence {
            stored.insert("confidence".to_string(), Value::from(confidence));
        }
        validated_regions.push(Value::Object(stored));
    }
    let frames_seen = match object.get("frames_seen") {
        None => vec![context.frame_key.clone()],
        Some(value) => {
            let keys = validate_string_list(value, "frames_seen", 64)?;
            if keys.is_empty() {
                return Err(schema_error("frames_seen must not be empty"));
            }
            if keys.iter().any(|key| key != &context.frame_key) {
                return Err(schema_error(
                    "frames_seen must contain only the unit frame_key",
                ));
            }
            keys
        }
    };
    let mut result = Map::new();
    result.insert(
        "frame_key".to_string(),
        Value::String(context.frame_key.clone()),
    );
    result.insert("regions".to_string(), Value::Array(validated_regions));
    result.insert(
        "frames_seen".to_string(),
        Value::Array(frames_seen.into_iter().map(Value::String).collect()),
    );
    if let Some(confidence) = object.get("confidence") {
        result.insert(
            "confidence".to_string(),
            Value::from(validate_confidence(confidence, "confidence")?),
        );
    }
    Ok(ValidatedOutput::Ocr(Value::Object(result)))
}

enum RecheckOutcome {
    Proceed,
    Stale(AnalysisUnitError),
    Requeue(Option<String>),
}

fn recheck_before_call(
    state: &CoreState,
    reservation: &Reservation,
) -> Result<RecheckOutcome, ApiError> {
    let conn = state.db.lock();
    let Some(asset) = assets::load_asset(&conn, &reservation.asset_id)? else {
        return Ok(RecheckOutcome::Stale(unit_error(
            "asset_not_active",
            "asset is no longer active",
        )));
    };
    if asset.lifecycle != shiori_api::LifecycleState::Active {
        return Ok(RecheckOutcome::Stale(unit_error(
            "asset_not_active",
            "asset is no longer active",
        )));
    }
    if asset.current_version_id.as_deref() != Some(reservation.version_id.as_str()) {
        return Ok(RecheckOutcome::Stale(unit_error(
            "version_changed",
            "asset version changed",
        )));
    }
    let Some(version) = assets::load_version(&conn, &reservation.version_id)? else {
        return Ok(RecheckOutcome::Stale(unit_error(
            "version_changed",
            "asset version changed",
        )));
    };
    let settings = load_settings(&conn)?;
    let policy = load_policy(&conn, reservation.task_kind)?;
    let paused = derived::analysis_paused_conn(&conn)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, local_minutes) = local_date_and_minutes(now_epoch(), offset);
    let provider_state = resolve_effective_provider(&conn, reservation.task_kind)?;
    if paused {
        return Ok(RecheckOutcome::Requeue(Some("derived_paused".to_string())));
    }
    if !policy.enabled {
        return Ok(RecheckOutcome::Requeue(Some("task_disabled".to_string())));
    }
    if !policy.outbound_authorized {
        return Ok(RecheckOutcome::Requeue(Some(
            "outbound_not_authorized".to_string(),
        )));
    }
    match provider_state.state {
        ProviderState::Missing => {
            return Ok(RecheckOutcome::Requeue(Some(
                "provider_missing".to_string(),
            )));
        }
        ProviderState::Disabled => {
            return Ok(RecheckOutcome::Requeue(Some(
                "provider_disabled".to_string(),
            )));
        }
        ProviderState::Ready => {}
    }
    let Some(current_provider) = provider_state.provider() else {
        return Ok(RecheckOutcome::Requeue(Some(
            "provider_missing".to_string(),
        )));
    };
    if !schedule_allows(&policy, local_minutes) {
        return Ok(RecheckOutcome::Requeue(Some(
            "outside_schedule".to_string(),
        )));
    }
    if current_provider.provider_id != reservation.provider.provider_id
        || current_provider.model != reservation.provider.model
        || current_provider.version != reservation.provider.version
        || current_provider.endpoint != reservation.provider.endpoint
        || current_provider.cost_cents_per_call != reservation.provider.cost_cents_per_call
        || current_provider.capabilities != reservation.provider.capabilities
        || current_provider.enabled != reservation.provider.enabled
    {
        return Ok(RecheckOutcome::Requeue(None));
    }
    let provider_eff = EffectiveProvider {
        state: ProviderState::Ready,
        provider: Some(current_provider.clone()),
    };
    let Some(digest) = current_unit_digest(
        &conn,
        reservation.task_kind,
        &asset,
        &version,
        &reservation.frame_key,
        &provider_eff,
    )?
    else {
        return Ok(RecheckOutcome::Stale(unit_error(
            "input_changed",
            "analysis input changed",
        )));
    };
    if digest != reservation.input_digest {
        return Ok(RecheckOutcome::Stale(unit_error(
            "input_changed",
            "analysis input changed",
        )));
    }
    let cost = reservation.provider.cost_cents_per_call;
    let (spent, reserved) = usage_totals(&conn, &day)?;
    if cost > 0 && spent.saturating_add(reserved) > settings.daily_budget_cents {
        return Ok(RecheckOutcome::Requeue(Some("waiting_budget".to_string())));
    }
    if active_reservation_count(&conn)? > settings.max_concurrency as u64 {
        return Ok(RecheckOutcome::Requeue(None));
    }
    Ok(RecheckOutcome::Proceed)
}

fn handle_recheck(outcome: RecheckOutcome) -> Option<CallOutcome> {
    match outcome {
        RecheckOutcome::Proceed => None,
        RecheckOutcome::Stale(error) => Some(CallOutcome::Stale { error }),
        RecheckOutcome::Requeue(wait_reason) => Some(CallOutcome::RetryLater { wait_reason }),
    }
}

fn analysis_call_worker(state: Arc<CoreState>, reservation: Reservation) {
    let outcome = match catch_unwind(AssertUnwindSafe(|| prepare_and_call(&state, &reservation))) {
        Ok(outcome) => outcome,
        Err(_) => CallOutcome::ProviderFailure {
            error: unit_error("result_unknown", "analysis worker terminated unexpectedly"),
            consume_budget: true,
            http_status: None,
            duration_ms: 0,
            request_bytes: 0,
            response_bytes: 0,
            attempted: false,
        },
    };
    if let Err(error) = settle_call(&state, &reservation, outcome) {
        log_analysis_error("settle", &error);
        if let Err(fallback_error) = settle_call_fallback(&state, &reservation) {
            log_analysis_error("settle_fallback", &fallback_error);
        }
    }
}

fn prepare_and_call(state: &CoreState, reservation: &Reservation) -> CallOutcome {
    let dispatch_delay = fault::analysis_dispatch_delay();
    if !dispatch_delay.is_zero() {
        thread::sleep(dispatch_delay);
    }
    if fault::analysis_worker_panic() {
        panic!("analysis worker test panic");
    }
    match recheck_before_call(state, reservation) {
        Ok(outcome) => {
            if let Some(call_outcome) = handle_recheck(outcome) {
                return call_outcome;
            }
        }
        Err(error) => {
            return CallOutcome::ProviderFailure {
                error: unit_error("input_unavailable", error.message),
                consume_budget: false,
                http_status: None,
                duration_ms: 0,
                request_bytes: 0,
                response_bytes: 0,
                attempted: false,
            };
        }
    }
    let prepare_delay = fault::analysis_prepare_delay();
    if !prepare_delay.is_zero() {
        thread::sleep(prepare_delay);
    }
    let prepared = match prepare_request(state, reservation) {
        Ok(prepared) => prepared,
        Err(PrepError::Stale(error)) => return CallOutcome::Stale { error },
        Err(PrepError::NoCall(error)) => {
            return CallOutcome::ProviderFailure {
                error,
                consume_budget: false,
                http_status: None,
                duration_ms: 0,
                request_bytes: 0,
                response_bytes: 0,
                attempted: false,
            };
        }
    };
    if prepared.input_digest != reservation.input_digest {
        return CallOutcome::Stale {
            error: unit_error("input_changed", "analysis input changed"),
        };
    }
    match recheck_before_call(state, reservation) {
        Ok(outcome) => {
            if let Some(call_outcome) = handle_recheck(outcome) {
                return call_outcome;
            }
        }
        Err(error) => {
            return CallOutcome::ProviderFailure {
                error: unit_error("input_unavailable", error.message),
                consume_budget: false,
                http_status: None,
                duration_ms: 0,
                request_bytes: 0,
                response_bytes: 0,
                attempted: false,
            };
        }
    }
    let authorization = match &reservation.provider.api_key_env {
        Some(env_name) => match std::env::var(env_name) {
            Ok(value) if !value.is_empty() => Some(value),
            _ => {
                return CallOutcome::ProviderFailure {
                    error: unit_error(
                        "api_key_missing",
                        "provider API key environment variable is missing",
                    ),
                    consume_budget: false,
                    http_status: None,
                    duration_ms: 0,
                    request_bytes: 0,
                    response_bytes: 0,
                    attempted: false,
                };
            }
        },
        None => None,
    };
    let mut unit_map = Map::new();
    unit_map.insert(
        "asset_id".to_string(),
        Value::String(reservation.asset_id.clone()),
    );
    unit_map.insert(
        "version_id".to_string(),
        Value::String(reservation.version_id.clone()),
    );
    if !reservation.frame_key.is_empty() {
        unit_map.insert(
            "frame_key".to_string(),
            Value::String(reservation.frame_key.clone()),
        );
    }
    unit_map.insert(
        "unit_kind".to_string(),
        Value::String(if reservation.frame_key.is_empty() {
            "asset".to_string()
        } else if reservation.task_kind == TaskKind::SemanticAnalysis {
            "segment".to_string()
        } else {
            "frame".to_string()
        }),
    );
    unit_map.insert(
        "input_digest".to_string(),
        Value::String(reservation.input_digest.clone()),
    );
    let request_body = json!({
        "task_kind": reservation.task_kind.as_str(),
        "model": reservation.provider.model,
        "version": reservation.provider.version,
        "unit": Value::Object(unit_map),
        "input": prepared.body,
    });
    let body_bytes = match serde_json::to_vec(&request_body) {
        Ok(bytes) => bytes,
        Err(error) => {
            return CallOutcome::ProviderFailure {
                error: unit_error(
                    "input_unavailable",
                    format!("request encode failed: {error}"),
                ),
                consume_budget: false,
                http_status: None,
                duration_ms: 0,
                request_bytes: 0,
                response_bytes: 0,
                attempted: false,
            };
        }
    };
    let request_bytes = body_bytes.len() as u64;
    let started = Instant::now();
    let response = http_post(
        &reservation.provider.endpoint,
        &body_bytes,
        authorization.as_deref(),
    );
    let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    match response {
        Err(error) => {
            let (reason, message) = match error {
                HttpError::Unreachable => ("provider_unreachable", "provider is unreachable"),
                HttpError::Timeout => ("provider_timeout", "provider request timed out"),
                HttpError::ResponseTooLarge => (
                    "provider_response_too_large",
                    "provider response exceeded size limit",
                ),
                HttpError::Protocol => (
                    "provider_unreachable",
                    "provider returned an invalid HTTP response",
                ),
            };
            CallOutcome::ProviderFailure {
                error: unit_error(reason, message),
                consume_budget: true,
                http_status: None,
                duration_ms,
                request_bytes,
                response_bytes: 0,
                attempted: true,
            }
        }
        Ok(response) => {
            let response_bytes = response.response_bytes as u64;
            if !(200..300).contains(&response.status) {
                return CallOutcome::ProviderFailure {
                    error: unit_error_with_status(
                        "provider_http_status",
                        "provider returned a non-2xx status",
                        response.status,
                    ),
                    consume_budget: true,
                    http_status: Some(response.status),
                    duration_ms,
                    request_bytes,
                    response_bytes,
                    attempted: true,
                };
            }
            if response.body.len() > MAX_RESPONSE_BYTES {
                return CallOutcome::ProviderFailure {
                    error: unit_error_with_status(
                        "provider_response_too_large",
                        "provider response exceeded size limit",
                        response.status,
                    ),
                    consume_budget: true,
                    http_status: Some(response.status),
                    duration_ms,
                    request_bytes,
                    response_bytes,
                    attempted: true,
                };
            }
            let value: Value = match serde_json::from_slice(&response.body) {
                Ok(value) => value,
                Err(_) => {
                    return CallOutcome::ProviderFailure {
                        error: unit_error_with_status(
                            "provider_invalid_json",
                            "provider response is not valid JSON",
                            response.status,
                        ),
                        consume_budget: true,
                        http_status: Some(response.status),
                        duration_ms,
                        request_bytes,
                        response_bytes,
                        attempted: true,
                    };
                }
            };
            let validated = match reservation.task_kind {
                TaskKind::SemanticAnalysis => {
                    let frame_keys = prepared.semantic_frame_keys.as_deref().unwrap_or(&[]);
                    let target_keys = prepared
                        .semantic_target_frame_keys
                        .as_deref()
                        .unwrap_or(frame_keys);
                    validate_semantic_response(&value, frame_keys, target_keys)
                }
                TaskKind::Ocr => match prepared.ocr_frame.as_ref() {
                    Some(context) => validate_ocr_response(&value, context),
                    None => Err(schema_error("missing ocr frame context")),
                },
                _ => validate_embedding_response(&value),
            };
            match validated {
                Ok(output) => CallOutcome::Success {
                    output,
                    http_status: response.status,
                    duration_ms,
                    request_bytes,
                    response_bytes,
                },
                Err(error) => CallOutcome::ProviderFailure {
                    error: AnalysisUnitError {
                        http_status: Some(response.status),
                        ..error
                    },
                    consume_budget: true,
                    http_status: Some(response.status),
                    duration_ms,
                    request_bytes,
                    response_bytes,
                    attempted: true,
                },
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Settlement, recovery and job reconciliation
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn unit_outcome(
    asset_id: &str,
    version_id: &str,
    frame_key: &str,
    unit_id: Option<i64>,
    status: &str,
    wait_reason: Option<&str>,
    error: Option<&AnalysisUnitError>,
    provider_id: Option<&str>,
    model: Option<&str>,
) -> Value {
    let outcome = AnalysisBatchUnitOutcome {
        asset_id: asset_id.to_string(),
        version_id: version_id.to_string(),
        frame_key: if frame_key.is_empty() {
            None
        } else {
            Some(frame_key.to_string())
        },
        unit_id: unit_id.map(|id| id.max(0) as u64),
        status: status.to_string(),
        wait_reason: wait_reason.map(str::to_string),
        error: error.cloned(),
        provider_id: provider_id.map(str::to_string),
        model: model.map(str::to_string),
    };
    serde_json::to_value(outcome).unwrap_or_else(|_| json!({ "status": status }))
}

#[allow(clippy::too_many_arguments)]
fn insert_provider_call_audit(
    conn: &Connection,
    at: &str,
    reservation: &Reservation,
    outcome: &str,
    usage_status: &str,
    error_reason: Option<&str>,
    http_status: Option<u16>,
    cost_cents: u64,
    duration_ms: u64,
    request_bytes: u64,
    response_bytes: u64,
) -> Result<(), ApiError> {
    let resource = format!("asset:{}", reservation.asset_id);
    let mut detail = Map::new();
    detail.insert(
        "task_kind".to_string(),
        Value::String(reservation.task_kind.as_str().to_string()),
    );
    detail.insert(
        "asset_id".to_string(),
        Value::String(reservation.asset_id.clone()),
    );
    detail.insert(
        "version_id".to_string(),
        Value::String(reservation.version_id.clone()),
    );
    if !reservation.frame_key.is_empty() {
        detail.insert(
            "frame_key".to_string(),
            Value::String(reservation.frame_key.clone()),
        );
    }
    if let Some(job_id) = &reservation.job_id {
        detail.insert("job_id".to_string(), Value::String(job_id.clone()));
    }
    detail.insert(
        "provider_id".to_string(),
        Value::String(reservation.provider.provider_id.clone()),
    );
    detail.insert(
        "model".to_string(),
        Value::String(reservation.provider.model.clone()),
    );
    detail.insert(
        "model_version".to_string(),
        Value::String(reservation.provider.version.clone()),
    );
    detail.insert(
        "input_digest".to_string(),
        Value::String(reservation.input_digest.clone()),
    );
    detail.insert("cost_cents".to_string(), Value::from(cost_cents));
    detail.insert("outcome".to_string(), Value::String(outcome.to_string()));
    detail.insert(
        "usage_status".to_string(),
        Value::String(usage_status.to_string()),
    );
    if let Some(reason) = error_reason {
        detail.insert(
            "failure_reason".to_string(),
            Value::String(reason.to_string()),
        );
    }
    if let Some(status) = http_status {
        detail.insert("http_status".to_string(), Value::from(status));
    }
    detail.insert("duration_ms".to_string(), Value::from(duration_ms));
    detail.insert("request_bytes".to_string(), Value::from(request_bytes));
    detail.insert("response_bytes".to_string(), Value::from(response_bytes));
    store::insert_audit(
        conn,
        &store::AuditRecord {
            at,
            principal_kind: Some("system"),
            principal_id: Some("core-analysis"),
            session_id: None,
            adapter: None,
            request_id: reservation.job_id.as_deref(),
            command: PROVIDER_CALL_COMMAND,
            resource: Some(&resource),
            result: outcome,
            error_code: None,
            detail: Value::Object(detail),
        },
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_outbound_log(
    conn: &Connection,
    at: &str,
    reservation: &Reservation,
    http_status: Option<u16>,
    outcome: &str,
    error_reason: Option<&str>,
    duration_ms: u64,
    request_bytes: u64,
    response_bytes: u64,
) -> Result<(), ApiError> {
    db::map_db(
        "analysis outbound log insert",
        conn.execute(
            "INSERT INTO analysis_outbound_log(
                at, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, endpoint,
                http_status, outcome, error_reason, duration_ms,
                request_bytes, response_bytes
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                       ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                at,
                reservation.job_id,
                reservation.unit_id,
                reservation.task_kind.as_str(),
                reservation.asset_id,
                reservation.version_id,
                reservation.frame_key,
                reservation.provider.provider_id,
                reservation.provider.model,
                reservation.provider.version,
                reservation.input_digest,
                reservation.provider.endpoint,
                http_status.map(|v| v as i64),
                outcome,
                error_reason,
                duration_ms.min(i64::MAX as u64) as i64,
                request_bytes.min(i64::MAX as u64) as i64,
                response_bytes.min(i64::MAX as u64) as i64,
            ],
        ),
    )?;
    Ok(())
}

fn update_usage(
    conn: &Connection,
    entry_id: i64,
    status: &str,
    at: &str,
    failure_reason: Option<&str>,
) -> Result<(), ApiError> {
    db::map_db(
        "analysis usage settle",
        conn.execute(
            "UPDATE analysis_usage
             SET status = ?1, settled_at = ?2, failure_reason = ?3
             WHERE entry_id = ?4 AND status = 'reserved'",
            params![status, at, failure_reason, entry_id],
        ),
    )?;
    Ok(())
}

fn authority_current_error(
    conn: &Connection,
    reservation: &Reservation,
) -> Result<Option<AnalysisUnitError>, ApiError> {
    let Some(asset) = assets::load_asset(conn, &reservation.asset_id)? else {
        return Ok(Some(unit_error(
            "asset_not_active",
            "asset is no longer active",
        )));
    };
    if asset.lifecycle != shiori_api::LifecycleState::Active {
        return Ok(Some(unit_error(
            "asset_not_active",
            "asset is no longer active",
        )));
    }
    if asset.current_version_id.as_deref() != Some(reservation.version_id.as_str()) {
        return Ok(Some(unit_error("version_changed", "asset version changed")));
    }
    let Some(version) = assets::load_version(conn, &reservation.version_id)? else {
        return Ok(Some(unit_error("version_changed", "asset version changed")));
    };
    let provider_eff = resolve_effective_provider(conn, reservation.task_kind)?;
    if provider_eff.state != ProviderState::Ready {
        return Ok(Some(unit_error("input_changed", "analysis input changed")));
    }
    let Some(current_provider) = provider_eff.provider() else {
        return Ok(Some(unit_error("input_changed", "analysis input changed")));
    };
    if current_provider.provider_id != reservation.provider.provider_id
        || current_provider.model != reservation.provider.model
        || current_provider.version != reservation.provider.version
    {
        return Ok(Some(unit_error("input_changed", "analysis input changed")));
    }
    let Some(digest) = current_unit_digest(
        conn,
        reservation.task_kind,
        &asset,
        &version,
        &reservation.frame_key,
        &provider_eff,
    )?
    else {
        return Ok(Some(unit_error("input_changed", "analysis input changed")));
    };
    if digest != reservation.input_digest {
        return Ok(Some(unit_error("input_changed", "analysis input changed")));
    }
    Ok(None)
}

fn settle_call(
    state: &CoreState,
    reservation: &Reservation,
    outcome: CallOutcome,
) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let cost = reservation.provider.cost_cents_per_call;
    let mut dirty_after = false;
    match outcome {
        CallOutcome::Success {
            output,
            http_status,
            duration_ms,
            request_bytes,
            response_bytes,
        } => {
            if matches!(
                reservation.task_kind,
                TaskKind::SemanticAnalysis | TaskKind::Ocr
            ) {
                dirty_after = true;
            }
            update_usage(&tx, reservation.entry_id, "succeeded", &now_text, None)?;
            insert_outbound_log(
                &tx,
                &now_text,
                reservation,
                Some(http_status),
                "succeeded",
                None,
                duration_ms,
                request_bytes,
                response_bytes,
            )?;
            insert_provider_call_audit(
                &tx,
                &now_text,
                reservation,
                "succeeded",
                "succeeded",
                None,
                Some(http_status),
                cost,
                duration_ms,
                request_bytes,
                response_bytes,
            )?;
            match &output {
                ValidatedOutput::Semantic(value) => {
                    let result_json = serde_json::to_string(value)
                        .map_err(|error| db::internal_error("semantic result encode", error))?;
                    db::map_db(
                        "semantic result insert",
                        tx.execute(
                            "INSERT INTO analysis_results(
                                task_kind, asset_id, version_id, frame_key, input_digest,
                                provider_id, model, model_version, result_json, created_at
                             ) VALUES ('semantic_analysis', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                             ON CONFLICT(task_kind, asset_id, version_id, frame_key, input_digest,
                                         provider_id, model, model_version)
                             DO UPDATE SET result_json = excluded.result_json,
                                           created_at = excluded.created_at",
                            params![
                                reservation.asset_id,
                                reservation.version_id,
                                reservation.frame_key,
                                reservation.input_digest,
                                reservation.provider.provider_id,
                                reservation.provider.model,
                                reservation.provider.version,
                                result_json,
                                now_text,
                            ],
                        ),
                    )?;
                }
                ValidatedOutput::Ocr(value) => {
                    let result_json = serde_json::to_string(value)
                        .map_err(|error| db::internal_error("ocr result encode", error))?;
                    db::map_db(
                        "ocr result insert",
                        tx.execute(
                            "INSERT INTO analysis_results(
                                task_kind, asset_id, version_id, frame_key, input_digest,
                                provider_id, model, model_version, result_json, created_at
                             ) VALUES ('ocr', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                             ON CONFLICT(task_kind, asset_id, version_id, frame_key, input_digest,
                                         provider_id, model, model_version)
                             DO UPDATE SET result_json = excluded.result_json,
                                           created_at = excluded.created_at",
                            params![
                                reservation.asset_id,
                                reservation.version_id,
                                reservation.frame_key,
                                reservation.input_digest,
                                reservation.provider.provider_id,
                                reservation.provider.model,
                                reservation.provider.version,
                                result_json,
                                now_text,
                            ],
                        ),
                    )?;
                }
                ValidatedOutput::Embedding(vector) => {
                    let vector_json = serde_json::to_string(vector)
                        .map_err(|error| db::internal_error("vector encode", error))?;
                    db::map_db(
                        "analysis vector insert",
                        tx.execute(
                            "INSERT INTO analysis_vectors(
                                task_kind, asset_id, version_id, frame_key, input_digest,
                                provider_id, model, model_version, dimensions,
                                vector_json, created_at
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                             ON CONFLICT(task_kind, asset_id, version_id, frame_key, input_digest,
                                         provider_id, model, model_version)
                             DO UPDATE SET dimensions = excluded.dimensions,
                                           vector_json = excluded.vector_json,
                                           created_at = excluded.created_at",
                            params![
                                reservation.task_kind.as_str(),
                                reservation.asset_id,
                                reservation.version_id,
                                reservation.frame_key,
                                reservation.input_digest,
                                reservation.provider.provider_id,
                                reservation.provider.model,
                                reservation.provider.version,
                                vector.len() as i64,
                                vector_json,
                                now_text,
                            ],
                        ),
                    )?;
                }
            }
            let stale = authority_current_error(&tx, reservation)?;
            match stale {
                None => {
                    db::map_db(
                        "analysis unit succeed",
                        tx.execute(
                            "UPDATE analysis_units
                             SET status = 'succeeded', wait_reason = NULL, error_json = NULL,
                                 provider_id = ?1, model = ?2, model_version = ?3,
                                 finished_at = ?4, updated_at = ?4
                             WHERE unit_id = ?5 AND status = 'running'",
                            params![
                                reservation.provider.provider_id,
                                reservation.provider.model,
                                reservation.provider.version,
                                now_text,
                                reservation.unit_id,
                            ],
                        ),
                    )?;
                    let outcome_value = unit_outcome(
                        &reservation.asset_id,
                        &reservation.version_id,
                        &reservation.frame_key,
                        Some(reservation.unit_id),
                        "succeeded",
                        None,
                        None,
                        Some(&reservation.provider.provider_id),
                        Some(&reservation.provider.model),
                    );
                    jobs::mark_items_for_unit(
                        &tx,
                        reservation.unit_id.max(0) as u64,
                        "succeeded",
                        &outcome_value,
                        &now_text,
                    )?;
                    store::bump_index_generation(&tx)?;
                    let feeds_search_and_text = matches!(
                        reservation.task_kind,
                        TaskKind::SemanticAnalysis | TaskKind::Ocr
                    );
                    if feeds_search_and_text {
                        store::insert_outbox(
                            &tx,
                            "derived.search_document",
                            &json!({
                                "asset_id": reservation.asset_id,
                                "version_id": reservation.version_id,
                            }),
                            &now_text,
                        )
                        .map_err(|error| db::internal_error("outbox insert", error))?;
                    }
                    if feeds_search_and_text
                        && let Some(asset) = assets::load_asset(&tx, &reservation.asset_id)?
                        && asset.lifecycle == shiori_api::LifecycleState::Active
                        && asset.current_version_id.as_deref()
                            == Some(reservation.version_id.as_str())
                        && let Some(version) = assets::load_version(&tx, &reservation.version_id)?
                    {
                        let promoted = if reservation.task_kind == TaskKind::SemanticAnalysis {
                            crate::tag_promotion::promote_after_semantic_tx(
                                &tx,
                                &reservation.asset_id,
                                &reservation.version_id,
                                reservation.job_id.as_deref(),
                                (
                                    &reservation.provider.provider_id,
                                    &reservation.provider.model,
                                    &reservation.provider.version,
                                ),
                                &now_text,
                            )?
                        } else {
                            false
                        };
                        // A promotion revision already enqueued auto text
                        // embedding from the fresh metadata inside the commit.
                        if !promoted {
                            enqueue_auto_task_tx(
                                &tx,
                                TaskKind::TextEmbedding,
                                &asset,
                                &version,
                                &now_text,
                            )?;
                        }
                    }
                }
                Some(stale_error) => {
                    db::map_db(
                        "analysis unit stale",
                        tx.execute(
                            "UPDATE analysis_units
                             SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                                 provider_id = ?2, model = ?3, model_version = ?4,
                                 finished_at = ?5, updated_at = ?5
                             WHERE unit_id = ?6 AND status = 'running'",
                            params![
                                unit_error_json(&stale_error),
                                reservation.provider.provider_id,
                                reservation.provider.model,
                                reservation.provider.version,
                                now_text,
                                reservation.unit_id,
                            ],
                        ),
                    )?;
                    let outcome_value = unit_outcome(
                        &reservation.asset_id,
                        &reservation.version_id,
                        &reservation.frame_key,
                        Some(reservation.unit_id),
                        "stale",
                        None,
                        Some(&stale_error),
                        Some(&reservation.provider.provider_id),
                        Some(&reservation.provider.model),
                    );
                    jobs::mark_items_for_unit(
                        &tx,
                        reservation.unit_id.max(0) as u64,
                        "failed",
                        &outcome_value,
                        &now_text,
                    )?;
                }
            }
        }
        CallOutcome::ProviderFailure {
            error,
            consume_budget,
            http_status,
            duration_ms,
            request_bytes,
            response_bytes,
            attempted,
        } => {
            let usage_status = if consume_budget {
                "failed"
            } else {
                "cancelled"
            };
            update_usage(
                &tx,
                reservation.entry_id,
                usage_status,
                &now_text,
                Some(&error.reason),
            )?;
            if attempted {
                insert_outbound_log(
                    &tx,
                    &now_text,
                    reservation,
                    http_status,
                    "failed",
                    Some(&error.reason),
                    duration_ms,
                    request_bytes,
                    response_bytes,
                )?;
            }
            insert_provider_call_audit(
                &tx,
                &now_text,
                reservation,
                "failed",
                usage_status,
                Some(&error.reason),
                http_status,
                if consume_budget { cost } else { 0 },
                duration_ms,
                request_bytes,
                response_bytes,
            )?;
            db::map_db(
                "analysis unit fail",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'failed', wait_reason = NULL, error_json = ?1,
                         provider_id = ?2, model = ?3, model_version = ?4,
                         finished_at = ?5, updated_at = ?5
                     WHERE unit_id = ?6 AND status = 'running'",
                    params![
                        unit_error_json(&error),
                        reservation.provider.provider_id,
                        reservation.provider.model,
                        reservation.provider.version,
                        now_text,
                        reservation.unit_id,
                    ],
                ),
            )?;
            let outcome_value = unit_outcome(
                &reservation.asset_id,
                &reservation.version_id,
                &reservation.frame_key,
                Some(reservation.unit_id),
                "failed",
                None,
                Some(&error),
                Some(&reservation.provider.provider_id),
                Some(&reservation.provider.model),
            );
            jobs::mark_items_for_unit(
                &tx,
                reservation.unit_id.max(0) as u64,
                "failed",
                &outcome_value,
                &now_text,
            )?;
        }
        CallOutcome::Stale { error } => {
            update_usage(
                &tx,
                reservation.entry_id,
                "cancelled",
                &now_text,
                Some(&error.reason),
            )?;
            insert_provider_call_audit(
                &tx,
                &now_text,
                reservation,
                "skipped",
                "cancelled",
                Some(&error.reason),
                None,
                0,
                0,
                0,
                0,
            )?;
            db::map_db(
                "analysis unit skipped",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                         provider_id = ?2, model = ?3, model_version = ?4,
                         finished_at = ?5, updated_at = ?5
                     WHERE unit_id = ?6 AND status = 'running'",
                    params![
                        unit_error_json(&error),
                        reservation.provider.provider_id,
                        reservation.provider.model,
                        reservation.provider.version,
                        now_text,
                        reservation.unit_id,
                    ],
                ),
            )?;
            let outcome_value = unit_outcome(
                &reservation.asset_id,
                &reservation.version_id,
                &reservation.frame_key,
                Some(reservation.unit_id),
                "stale",
                None,
                Some(&error),
                Some(&reservation.provider.provider_id),
                Some(&reservation.provider.model),
            );
            jobs::mark_items_for_unit(
                &tx,
                reservation.unit_id.max(0) as u64,
                "failed",
                &outcome_value,
                &now_text,
            )?;
        }
        CallOutcome::RetryLater { wait_reason } => {
            dirty_after = true;
            update_usage(
                &tx,
                reservation.entry_id,
                "cancelled",
                &now_text,
                wait_reason.as_deref(),
            )?;
            insert_provider_call_audit(
                &tx,
                &now_text,
                reservation,
                "requeued",
                "cancelled",
                wait_reason.as_deref(),
                None,
                0,
                0,
                0,
                0,
            )?;
            db::map_db(
                "analysis unit requeue",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'queued', wait_reason = ?1, error_json = NULL,
                         started_at = NULL, finished_at = NULL, updated_at = ?2
                     WHERE unit_id = ?3 AND status = 'running'",
                    params![wait_reason, now_text, reservation.unit_id],
                ),
            )?;
        }
    }
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if dirty_after {
        mark_analysis_dirty();
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Read-time search provider calls
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryModality {
    Text,
    Visual,
    Multimodal,
}

impl QueryModality {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            QueryModality::Text => "text",
            QueryModality::Visual => "visual",
            QueryModality::Multimodal => "multimodal",
        }
    }

    fn task(self) -> TaskKind {
        match self {
            Self::Text | Self::Visual => TaskKind::QueryEmbedding,
            Self::Multimodal => TaskKind::MultimodalRerank,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Text => "text vector query embedding",
            Self::Visual => "visual vector query embedding",
            Self::Multimodal => "multimodal rerank",
        }
    }

    fn policy_task(self) -> TaskKind {
        match self {
            QueryModality::Text => TaskKind::TextEmbedding,
            QueryModality::Visual | QueryModality::Multimodal => TaskKind::VisualEmbedding,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct QueryOutcome {
    pub values: Option<Vec<f32>>,
    pub note: Option<String>,
}

impl QueryOutcome {
    fn ok(vector: Vec<f32>) -> Self {
        Self {
            values: Some(vector),
            note: None,
        }
    }

    pub(crate) fn unavailable(modality: QueryModality, reason: &str) -> Self {
        Self {
            values: None,
            note: Some(format!("{} unavailable: {reason}", modality.label())),
        }
    }

    fn failed(modality: QueryModality, reason: &str) -> Self {
        Self {
            values: None,
            note: Some(format!("{} failed: {reason}", modality.label())),
        }
    }
}

pub(crate) struct RerankFrame<'a> {
    pub version: &'a VersionRow,
    pub metadata_revision: u64,
    pub key: &'a str,
}

struct QueryReservation {
    frame_refs: Vec<Value>,
    entry_id: i64,
    modality: QueryModality,
    input_digest: String,
    provider: ProviderRow,
}

enum QueryReserveOutcome {
    Reserved(Box<QueryReservation>),
    Unavailable(&'static str),
}

enum QueryCallOutcome {
    Success {
        vector: Vec<f32>,
        http_status: u16,
        duration_ms: u64,
        request_bytes: u64,
        response_bytes: u64,
    },
    Failed {
        reason: &'static str,
        consume_budget: bool,
        http_status: Option<u16>,
        duration_ms: u64,
        request_bytes: u64,
        response_bytes: u64,
        attempted: bool,
    },
}

fn query_input_digest(
    modality: QueryModality,
    text: &str,
    provider_id: &str,
    model: &str,
    model_version: &str,
    frames: &[Value],
) -> String {
    let mut payload = json!({
        "task_kind": modality.task(),
        "modality": modality.as_str(),
        "text": text,
        "provider_id": provider_id,
        "model": model,
        "model_version": model_version,
    });
    if !frames.is_empty() {
        payload["frame_digests"] = Value::Array(
            frames
                .iter()
                .map(|frame| frame["input_digest"].clone())
                .collect(),
        );
    }
    sha256_hex(store::canonical_json(&payload))
}

fn reserve_query_call(
    state: &CoreState,
    modality: QueryModality,
    query_text: &str,
    expected_provider: &ProviderIdentity,
    session_id: Option<&str>,
    targets: &[RerankFrame<'_>],
    frames: &[Value],
) -> Result<QueryReserveOutcome, ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    crate::dispatch::recheck_session(&tx, state.library_id(), session_id)?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, _) = local_date_and_minutes(now, offset);
    let policy = load_policy(&tx, modality.policy_task())?;
    if !policy.enabled {
        return Ok(QueryReserveOutcome::Unavailable("task_disabled"));
    }
    if !policy.outbound_authorized {
        return Ok(QueryReserveOutcome::Unavailable("outbound_not_authorized"));
    }
    let provider_state = resolve_effective_provider(&tx, modality.policy_task())?;
    let provider = match provider_state.state {
        ProviderState::Missing => {
            return Ok(QueryReserveOutcome::Unavailable("provider_missing"));
        }
        ProviderState::Disabled => {
            return Ok(QueryReserveOutcome::Unavailable("provider_disabled"));
        }
        ProviderState::Ready => match provider_state.provider() {
            Some(provider) => provider.clone(),
            None => return Ok(QueryReserveOutcome::Unavailable("provider_missing")),
        },
    };
    if &provider_state.identity() != expected_provider {
        return Ok(QueryReserveOutcome::Unavailable("provider_changed"));
    }
    if modality == QueryModality::Multimodal && !provider.supports(TaskKind::MultimodalRerank) {
        return Ok(QueryReserveOutcome::Unavailable("rerank_disabled"));
    }
    let mut frame_refs = Vec::with_capacity(targets.len());
    for target in targets {
        let version = target.version;
        let current = assets::load_asset(&tx, &version.asset_id)?;
        if !current.is_some_and(|asset| {
            asset.lifecycle == shiori_api::LifecycleState::Active
                && asset.current_version_id.as_ref() == Some(&version.version_id)
                && asset.metadata_revision == target.metadata_revision
        }) {
            return Ok(QueryReserveOutcome::Unavailable("input_changed"));
        }
        frame_refs.push(json!({
            "asset_id": version.asset_id, "version_id": version.version_id, "frame_key": target.key,
        }));
    }
    let active_slots = active_reservation_count(&tx)?;
    if active_slots >= settings.max_concurrency as u64 {
        return Ok(QueryReserveOutcome::Unavailable("concurrency_limit"));
    }
    let (spent, reserved) = usage_totals(&tx, &day)?;
    if !budget_allows(&settings, spent, reserved, provider.cost_cents_per_call) {
        return Ok(QueryReserveOutcome::Unavailable("budget_exhausted"));
    }
    let input_digest = query_input_digest(
        modality,
        query_text,
        &provider.provider_id,
        &provider.model,
        &provider.version,
        frames,
    );
    db::map_db(
        "query embedding usage reserve",
        tx.execute(
            "INSERT INTO analysis_usage(
                day, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, cost_cents,
                status, created_at, settled_at, failure_reason
             ) VALUES (?1, NULL, NULL, ?8, NULL, NULL, NULL,
                       ?2, ?3, ?4, ?5, ?6, 'reserved', ?7, NULL, NULL)",
            params![
                day,
                provider.provider_id,
                provider.model,
                provider.version,
                input_digest,
                provider.cost_cents_per_call.min(i64::MAX as u64) as i64,
                now_text,
                modality.task().as_str(),
            ],
        ),
    )?;
    let entry_id: i64 = db::map_db(
        "query embedding usage entry id",
        tx.query_row("SELECT last_insert_rowid()", [], |row| row.get(0)),
    )?;
    db::map_db("transaction commit", tx.commit())?;
    Ok(QueryReserveOutcome::Reserved(Box::new(QueryReservation {
        entry_id,
        frame_refs,
        modality,
        input_digest,
        provider,
    })))
}

fn settle_query_call(
    state: &CoreState,
    reservation: &QueryReservation,
    outcome: QueryCallOutcome,
) -> Result<Option<Vec<f32>>, ApiError> {
    let now_text = now_rfc3339();
    let cost = reservation.provider.cost_cents_per_call;
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let (
        usage_status,
        outcome_text,
        error_reason,
        http_status,
        duration_ms,
        request_bytes,
        response_bytes,
        attempted,
        vector,
    ) = match outcome {
        QueryCallOutcome::Success {
            vector,
            http_status,
            duration_ms,
            request_bytes,
            response_bytes,
        } => (
            "succeeded",
            "succeeded",
            None,
            Some(http_status),
            duration_ms,
            request_bytes,
            response_bytes,
            true,
            Some(vector),
        ),
        QueryCallOutcome::Failed {
            reason,
            consume_budget,
            http_status,
            duration_ms,
            request_bytes,
            response_bytes,
            attempted,
            ..
        } => (
            if consume_budget {
                "failed"
            } else {
                "cancelled"
            },
            "failed",
            Some(reason),
            http_status,
            duration_ms,
            request_bytes,
            response_bytes,
            attempted,
            None,
        ),
    };
    update_usage(
        &tx,
        reservation.entry_id,
        usage_status,
        &now_text,
        error_reason,
    )?;
    if attempted {
        db::map_db(
            "query outbound log insert",
            tx.execute(
                "INSERT INTO analysis_outbound_log(
                    at, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                    provider_id, model, model_version, input_digest, endpoint,
                    http_status, outcome, error_reason, duration_ms,
                    request_bytes, response_bytes
                 ) VALUES (?1, NULL, NULL, ?13, '', '', '', ?2, ?3, ?4,
                           ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    now_text,
                    reservation.provider.provider_id,
                    reservation.provider.model,
                    reservation.provider.version,
                    reservation.input_digest,
                    reservation.provider.endpoint,
                    http_status.map(|value| value as i64),
                    outcome_text,
                    error_reason,
                    duration_ms.min(i64::MAX as u64) as i64,
                    request_bytes.min(i64::MAX as u64) as i64,
                    response_bytes.min(i64::MAX as u64) as i64,
                    reservation.modality.task().as_str(),
                ],
            ),
        )?;
    }
    let mut detail = Map::new();
    detail.insert(
        "task_kind".to_string(),
        Value::String(reservation.modality.task().as_str().to_string()),
    );
    detail.insert(
        "modality".to_string(),
        Value::String(reservation.modality.as_str().to_string()),
    );
    detail.insert(
        "provider_id".to_string(),
        Value::String(reservation.provider.provider_id.clone()),
    );
    detail.insert(
        "model".to_string(),
        Value::String(reservation.provider.model.clone()),
    );
    detail.insert(
        "model_version".to_string(),
        Value::String(reservation.provider.version.clone()),
    );
    detail.insert(
        "input_digest".to_string(),
        Value::String(reservation.input_digest.clone()),
    );
    detail.insert(
        "cost_cents".to_string(),
        Value::from(if usage_status == "succeeded" || usage_status == "failed" {
            cost
        } else {
            0
        }),
    );
    detail.insert(
        "outcome".to_string(),
        Value::String(outcome_text.to_string()),
    );
    detail.insert(
        "usage_status".to_string(),
        Value::String(usage_status.to_string()),
    );
    if let Some(reason) = error_reason {
        detail.insert(
            "failure_reason".to_string(),
            Value::String(reason.to_string()),
        );
    }
    if let Some(status) = http_status {
        detail.insert("http_status".to_string(), Value::from(status));
    }
    detail.insert("duration_ms".to_string(), Value::from(duration_ms));
    detail.insert("request_bytes".to_string(), Value::from(request_bytes));
    detail.insert("response_bytes".to_string(), Value::from(response_bytes));
    if !reservation.frame_refs.is_empty() {
        detail.insert(
            "frames".to_owned(),
            Value::Array(reservation.frame_refs.clone()),
        );
    }
    let resource = format!("query:{}", reservation.input_digest);
    store::insert_audit(
        &tx,
        &store::AuditRecord {
            at: &now_text,
            principal_kind: Some("system"),
            principal_id: Some("core-search"),
            session_id: None,
            adapter: None,
            request_id: None,
            command: PROVIDER_CALL_COMMAND,
            resource: Some(&resource),
            result: outcome_text,
            error_code: None,
            detail: Value::Object(detail),
        },
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    db::map_db("transaction commit", tx.commit())?;
    Ok(vector)
}

fn query_response_values(value: &Value, frame_count: usize) -> Option<Vec<f32>> {
    if frame_count == 0 {
        return match validate_embedding_response(value).ok()? {
            ValidatedOutput::Embedding(vector) => Some(vector),
            _ => None,
        };
    }
    let scores = value.get("scores")?.as_array()?;
    if scores.len() != frame_count {
        return None;
    }
    scores
        .iter()
        .map(|item| {
            let score = item.as_f64()?;
            (0.0..=1.0).contains(&score).then_some(score as f32)
        })
        .collect()
}

fn query_provider_inner(
    state: &CoreState,
    modality: QueryModality,
    query_text: &str,
    expected_provider: &ProviderIdentity,
    session_id: Option<&str>,
    targets: &[RerankFrame<'_>],
) -> Result<QueryOutcome, ApiError> {
    // Decode outside the catalog transaction, before reserving any paid call.
    let mut frames = Vec::with_capacity(targets.len());
    let mut encoded_bytes = 0;
    for target in targets {
        let Ok(input) = build_visual_input(state, target.version, target.key, expected_provider)
        else {
            return Ok(QueryOutcome::unavailable(modality, "input_unavailable"));
        };
        encoded_bytes += input.body["image_base64"].as_str().map_or(0, str::len);
        if encoded_bytes > 4 * 1024 * 1024 {
            return Ok(QueryOutcome::unavailable(modality, "input_too_large"));
        }
        frames.push(input.body);
    }
    let reservation = match reserve_query_call(
        state,
        modality,
        query_text,
        expected_provider,
        session_id,
        targets,
        &frames,
    )? {
        QueryReserveOutcome::Reserved(reservation) => *reservation,
        QueryReserveOutcome::Unavailable(reason) => {
            return Ok(QueryOutcome::unavailable(modality, reason));
        }
    };
    let authorization = match &reservation.provider.api_key_env {
        Some(env_name) => match std::env::var(env_name) {
            Ok(value) if !value.is_empty() => Some(value),
            _ => {
                settle_query_call(
                    state,
                    &reservation,
                    QueryCallOutcome::Failed {
                        reason: "api_key_missing",
                        consume_budget: false,
                        http_status: None,
                        duration_ms: 0,
                        request_bytes: 0,
                        response_bytes: 0,
                        attempted: false,
                    },
                )?;
                return Ok(QueryOutcome::failed(modality, "api_key_missing"));
            }
        },
        None => None,
    };
    let mut request_body = json!({
        "task_kind": modality.task(),
        "model": reservation.provider.model,
        "version": reservation.provider.version,
        "unit": {
            "unit_kind": "query",
            "modality": reservation.modality.as_str(),
            "input_digest": reservation.input_digest,
        },
        "input": {
            "modality": reservation.modality.as_str(),
            "text": query_text,
            "input_digest": reservation.input_digest,
        },
    });
    if !frames.is_empty() {
        request_body["input"]["frames"] = Value::Array(frames);
    }
    let body_bytes = match serde_json::to_vec(&request_body) {
        Ok(bytes) => bytes,
        Err(_) => {
            settle_query_call(
                state,
                &reservation,
                QueryCallOutcome::Failed {
                    reason: "input_unavailable",
                    consume_budget: false,
                    http_status: None,
                    duration_ms: 0,
                    request_bytes: 0,
                    response_bytes: 0,
                    attempted: false,
                },
            )?;
            return Ok(QueryOutcome::failed(modality, "input_unavailable"));
        }
    };
    let request_bytes = body_bytes.len() as u64;
    let started = Instant::now();
    let response = match catch_unwind(AssertUnwindSafe(|| {
        http_post(
            &reservation.provider.endpoint,
            &body_bytes,
            authorization.as_deref(),
        )
    })) {
        Ok(response) => response,
        Err(_) => Err(HttpError::Protocol),
    };
    let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let outcome = match response {
        Err(error) => {
            let reason = match error {
                HttpError::Unreachable => "provider_unreachable",
                HttpError::Timeout => "provider_timeout",
                HttpError::ResponseTooLarge => "provider_response_too_large",
                HttpError::Protocol => "provider_unreachable",
            };
            QueryCallOutcome::Failed {
                reason,
                consume_budget: true,
                http_status: None,
                duration_ms,
                request_bytes,
                response_bytes: 0,
                attempted: true,
            }
        }
        Ok(response) => {
            let response_bytes = response.response_bytes as u64;
            if !(200..300).contains(&response.status) {
                QueryCallOutcome::Failed {
                    reason: "provider_http_status",
                    consume_budget: true,
                    http_status: Some(response.status),
                    duration_ms,
                    request_bytes,
                    response_bytes,
                    attempted: true,
                }
            } else if response.body.len() > MAX_RESPONSE_BYTES {
                QueryCallOutcome::Failed {
                    reason: "provider_response_too_large",
                    consume_budget: true,
                    http_status: Some(response.status),
                    duration_ms,
                    request_bytes,
                    response_bytes,
                    attempted: true,
                }
            } else {
                match serde_json::from_slice::<Value>(&response.body) {
                    Err(_) => QueryCallOutcome::Failed {
                        reason: "provider_invalid_json",
                        consume_budget: true,
                        http_status: Some(response.status),
                        duration_ms,
                        request_bytes,
                        response_bytes,
                        attempted: true,
                    },
                    Ok(value) => match query_response_values(&value, targets.len()) {
                        Some(vector) => QueryCallOutcome::Success {
                            vector,
                            http_status: response.status,
                            duration_ms,
                            request_bytes,
                            response_bytes,
                        },
                        None => QueryCallOutcome::Failed {
                            reason: "provider_invalid_schema",
                            consume_budget: true,
                            http_status: Some(response.status),
                            duration_ms,
                            request_bytes,
                            response_bytes,
                            attempted: true,
                        },
                    },
                }
            }
        }
    };
    let reason_for_note = match &outcome {
        QueryCallOutcome::Success { .. } => None,
        QueryCallOutcome::Failed { reason, .. } => Some(*reason),
    };
    let vector = settle_query_call(state, &reservation, outcome)?;
    match vector {
        Some(vector) => Ok(QueryOutcome::ok(vector)),
        None => Ok(QueryOutcome::failed(
            modality,
            reason_for_note.unwrap_or("unknown"),
        )),
    }
}

/// A provider failure must leave the other retrieval routes usable.
pub(crate) fn query_provider(
    state: &CoreState,
    modality: QueryModality,
    query_text: &str,
    expected_provider: &ProviderIdentity,
    session_id: Option<&str>,
    targets: &[RerankFrame<'_>],
) -> QueryOutcome {
    match catch_unwind(AssertUnwindSafe(|| {
        query_provider_inner(
            state,
            modality,
            query_text,
            expected_provider,
            session_id,
            targets,
        )
    })) {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(_)) | Err(_) => QueryOutcome::unavailable(modality, "internal"),
    }
}

fn settle_call_fallback(state: &CoreState, reservation: &Reservation) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let error = unit_error("result_unknown", "analysis settlement failed");
    db::map_db(
        "fallback usage settle",
        tx.execute(
            "UPDATE analysis_usage
             SET status = 'unknown', settled_at = ?1, failure_reason = 'result_unknown'
             WHERE entry_id = ?2 AND status = 'reserved'",
            params![now_text, reservation.entry_id],
        ),
    )?;
    db::map_db(
        "fallback unit fail",
        tx.execute(
            "UPDATE analysis_units
             SET status = 'failed', wait_reason = NULL, error_json = ?1,
                 provider_id = ?2, model = ?3, model_version = ?4,
                 finished_at = ?5, updated_at = ?5
             WHERE unit_id = ?6 AND status = 'running'",
            params![
                unit_error_json(&error),
                reservation.provider.provider_id,
                reservation.provider.model,
                reservation.provider.version,
                now_text,
                reservation.unit_id,
            ],
        ),
    )?;
    let outcome_value = unit_outcome(
        &reservation.asset_id,
        &reservation.version_id,
        &reservation.frame_key,
        Some(reservation.unit_id),
        "failed",
        None,
        Some(&error),
        Some(&reservation.provider.provider_id),
        Some(&reservation.provider.model),
    );
    jobs::mark_items_for_unit(
        &tx,
        reservation.unit_id.max(0) as u64,
        "failed",
        &outcome_value,
        &now_text,
    )?;
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

pub(crate) fn recover_analysis(state: &CoreState) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let running_ids: Vec<i64> = {
        let mut statement = db::map_db(
            "recover running units prepare",
            tx.prepare(
                "SELECT unit_id FROM analysis_units WHERE status = 'running' ORDER BY unit_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, i64>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("recover running units", rows)?
    };
    for unit_id in running_ids {
        let Some(unit) = load_unit_by_id(&tx, unit_id)? else {
            continue;
        };
        let error = unit_error(
            "result_unknown",
            "provider call result unknown after restart",
        );
        db::map_db(
            "recover unit fail",
            tx.execute(
                "UPDATE analysis_units
                 SET status = 'failed', wait_reason = NULL, error_json = ?1,
                     finished_at = ?2, updated_at = ?2
                 WHERE unit_id = ?3 AND status = 'running'",
                params![unit_error_json(&error), now_text, unit_id],
            ),
        )?;
        db::map_db(
            "recover usage unknown",
            tx.execute(
                "UPDATE analysis_usage
                 SET status = 'unknown', settled_at = ?1, failure_reason = 'result_unknown'
                 WHERE unit_id = ?2 AND status = 'reserved'",
                params![now_text, unit_id],
            ),
        )?;
        let outcome_value = unit_outcome(
            &unit.asset_id,
            &unit.version_id,
            &unit.frame_key,
            Some(unit.unit_id),
            "failed",
            None,
            Some(&error),
            unit.provider_id.as_deref(),
            unit.model.as_deref(),
        );
        jobs::mark_items_for_unit(
            &tx,
            unit.unit_id.max(0) as u64,
            "failed",
            &outcome_value,
            &now_text,
        )?;
    }
    db::map_db(
        "recover reserved usage",
        tx.execute(
            "UPDATE analysis_usage
             SET status = 'unknown', settled_at = ?1, failure_reason = 'result_unknown'
             WHERE status = 'reserved'",
            params![now_text],
        ),
    )?;
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn set_job_item_failed(
    conn: &Connection,
    job_id: &str,
    item_index: u32,
    outcome: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let result_json = serde_json::to_string(outcome)
        .map_err(|error| db::internal_error("job item result encode", error))?;
    let changed = db::map_db(
        "job item waiting update",
        conn.execute(
            "UPDATE job_items
             SET status = 'failed', result_json = ?1, updated_at = ?2
             WHERE job_id = ?3 AND item_index = ?4 AND status = 'pending'",
            params![result_json, now_text, job_id, item_index],
        ),
    )?;
    if changed > 0 {
        jobs::refresh_job_progress(conn, job_id, now_text)?;
    }
    Ok(())
}

fn build_analysis_job_result(
    conn: &Connection,
    job_id: &str,
    payload: &Value,
) -> Result<Value, ApiError> {
    let task_kind = payload
        .get("task_kind")
        .and_then(Value::as_str)
        .and_then(parse_task_kind)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "analysis job payload is invalid"))?;
    let reused = payload
        .get("reused_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut statement = db::map_db(
        "analysis job items prepare",
        conn.prepare(
            "SELECT item_index, payload_json, status, result_json FROM job_items
             WHERE job_id = ?1 ORDER BY item_index ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![job_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("analysis job items", rows)?;
    drop(statement);
    let mut outcomes: Vec<AnalysisBatchUnitOutcome> = Vec::with_capacity(rows.len());
    for (index, payload_text, status, result_text) in rows {
        let item_payload: Value = serde_json::from_str(&payload_text).unwrap_or(Value::Null);
        let outcome = match result_text {
            Some(text) => serde_json::from_str::<AnalysisBatchUnitOutcome>(&text).ok(),
            None => None,
        };
        let outcome = outcome.unwrap_or_else(|| AnalysisBatchUnitOutcome {
            asset_id: item_payload
                .get("asset_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            version_id: item_payload
                .get("version_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            frame_key: item_payload
                .get("frame_key")
                .and_then(Value::as_str)
                .filter(|key| !key.is_empty())
                .map(str::to_string),
            unit_id: item_payload.get("unit_id").and_then(Value::as_u64),
            status: if status == "succeeded" {
                "succeeded".to_string()
            } else {
                "failed".to_string()
            },
            wait_reason: None,
            error: Some(unit_error(
                "result_missing",
                format!("job item {index} has no recorded outcome"),
            )),
            provider_id: None,
            model: None,
        });
        outcomes.push(outcome);
    }
    outcomes.sort_by(|a, b| {
        a.asset_id
            .cmp(&b.asset_id)
            .then_with(|| a.version_id.cmp(&b.version_id))
            .then_with(|| a.frame_key.cmp(&b.frame_key))
            .then_with(|| a.unit_id.cmp(&b.unit_id))
    });
    let total = outcomes.len() as u64;
    let succeeded = outcomes
        .iter()
        .filter(|outcome| outcome.status == "succeeded")
        .count() as u64;
    let waiting = outcomes
        .iter()
        .filter(|outcome| outcome.status == "waiting")
        .count() as u64;
    let failed = total.saturating_sub(succeeded).saturating_sub(waiting);
    let items_truncated = outcomes.len() > JOB_RESULT_MAX_ITEMS;
    if items_truncated {
        outcomes.truncate(JOB_RESULT_MAX_ITEMS);
    }
    let job_result = AnalysisBatchJobResult {
        task_kind,
        counts: AnalysisBatchCounts {
            total,
            succeeded,
            failed,
            waiting,
            reused,
        },
        items: outcomes,
        items_truncated,
    };
    serde_json::to_value(JobResult::AnalysisBatch(job_result))
        .map_err(|error| db::internal_error("job result encode", error))
}

fn finalize_analysis_job(
    conn: &Connection,
    job_id: &str,
    payload: &Value,
    now_text: &str,
    cancelled: bool,
) -> Result<(), ApiError> {
    let result_value = build_analysis_job_result(conn, job_id, payload)?;
    if cancelled {
        jobs::mark_job_cancelled(conn, job_id, Some(&result_value), now_text)?;
    } else {
        jobs::finish_job(conn, job_id, Some(&result_value), None, now_text)?;
    }
    Ok(())
}

/// Closes a cancelled analysis job: queued units become skipped and pending
/// job items become failed (`job_cancelled`) before the result summary is
/// built from all persisted item outcomes (including prior successes).
pub(crate) fn finalize_cancelled_analysis_job_tx(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<Value, ApiError> {
    jobs::cancel_queued_analysis_units(conn, job_id, now_text)?;
    let cancel_error = unit_error("job_cancelled", "job cancelled");
    jobs::fail_pending_items_quiet(conn, job_id, now_text, |_item_index, payload| {
        let outcome = unit_outcome(
            payload
                .get("asset_id")
                .and_then(Value::as_str)
                .unwrap_or(""),
            payload
                .get("version_id")
                .and_then(Value::as_str)
                .unwrap_or(""),
            payload
                .get("frame_key")
                .and_then(Value::as_str)
                .unwrap_or(""),
            payload.get("unit_id").and_then(Value::as_i64),
            "failed",
            None,
            Some(&cancel_error),
            None,
            None,
        );
        serde_json::to_value(&outcome)
            .map_err(|error| db::internal_error("job item result encode", error))
    })?;
    let payload_json: Option<String> = db::map_db(
        "analysis job payload read",
        conn.query_row(
            "SELECT payload_json FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(payload_json) = payload_json else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    let payload: Value = serde_json::from_str(&payload_json)
        .map_err(|error| db::internal_error("job payload decode", error))?;
    build_analysis_job_result(conn, job_id, &payload)
}

fn reconcile_jobs(state: &CoreState) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let jobs_list: Vec<(String, String, String, i64, i64, Option<String>)> = {
        let mut statement = db::map_db(
            "analysis jobs reconcile prepare",
            tx.prepare(
                "SELECT job_id, status, payload_json, progress_completed, progress_total,
                        cancel_requested_at
                 FROM jobs
                 WHERE kind = 'analysis_batch' AND status IN ('queued', 'running')
                 ORDER BY created_at ASC, rowid ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("analysis jobs reconcile", rows)?
    };
    for (job_id, status, payload_text, completed, total, cancel_requested_at) in jobs_list {
        let payload: Value = serde_json::from_str(&payload_text).unwrap_or(Value::Null);
        let cancel_requested = cancel_requested_at.is_some();
        if status == "queued" {
            if cancel_requested {
                let result_value = finalize_cancelled_analysis_job_tx(&tx, &job_id, &now_text)?;
                jobs::mark_job_cancelled(&tx, &job_id, Some(&result_value), &now_text)?;
                continue;
            }
            db::map_db(
                "analysis job promote",
                tx.execute(
                    "UPDATE jobs
                     SET status = 'running', started_at = COALESCE(started_at, ?1),
                         attempts = attempts + 1, updated_at = ?1
                     WHERE job_id = ?2 AND status = 'queued'",
                    params![now_text, job_id],
                ),
            )?;
            let attempt: i64 = db::map_db(
                "analysis job attempt read",
                tx.query_row(
                    "SELECT attempts FROM jobs WHERE job_id = ?1",
                    params![job_id],
                    |row| row.get(0),
                ),
            )?;
            jobs::record_job_history(
                &tx,
                &job_id,
                &now_text,
                "started",
                &json!({ "attempt": attempt.max(0) }),
            )?;
            store::insert_event(
                &tx,
                "job.updated",
                &now_text,
                &json!({
                    "job_id": job_id,
                    "status": "running",
                    "progress": { "completed": completed.max(0), "total": total.max(0) },
                }),
            )
            .map_err(|error| db::internal_error("event insert", error))?;
        }
        let pending_before = jobs::pending_job_items(&tx, &job_id)?;
        let mut had_unstarted = false;
        for (_, _, unit_id) in &pending_before {
            match unit_id {
                None => had_unstarted = true,
                Some(unit_id) => {
                    if let Some(unit) = load_unit_by_id(&tx, *unit_id as i64)?
                        && unit.status == "queued"
                    {
                        had_unstarted = true;
                    }
                }
            }
        }
        let cancel_skipped_before: i64 = db::map_db(
            "analysis cancel skipped count",
            tx.query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE job_id = ?1 AND status = 'skipped'
                   AND error_json LIKE '%job_cancelled%'",
                params![job_id],
                |row| row.get(0),
            ),
        )?;
        if cancel_requested {
            jobs::cancel_queued_analysis_units(&tx, &job_id, &now_text)?;
        }
        let pending = jobs::pending_job_items(&tx, &job_id)?;
        for (item_index, _payload, unit_id) in pending {
            let Some(unit_id) = unit_id else {
                let outcome = unit_outcome(
                    "",
                    "",
                    "",
                    None,
                    "failed",
                    None,
                    Some(&unit_error("unit_missing", "analysis unit is missing")),
                    None,
                    None,
                );
                set_job_item_failed(&tx, &job_id, item_index, &outcome, &now_text)?;
                continue;
            };
            let Some(unit) = load_unit_by_id(&tx, unit_id as i64)? else {
                let outcome = unit_outcome(
                    "",
                    "",
                    "",
                    Some(unit_id as i64),
                    "failed",
                    None,
                    Some(&unit_error("unit_missing", "analysis unit is missing")),
                    None,
                    None,
                );
                set_job_item_failed(&tx, &job_id, item_index, &outcome, &now_text)?;
                continue;
            };
            if cancel_requested
                && unit.status == "skipped"
                && unit
                    .error_json
                    .as_deref()
                    .is_some_and(|text| text.contains("job_cancelled"))
            {
                let error = unit_error("job_cancelled", "job cancelled");
                let outcome = unit_outcome(
                    &unit.asset_id,
                    &unit.version_id,
                    &unit.frame_key,
                    Some(unit.unit_id),
                    "failed",
                    None,
                    Some(&error),
                    unit.provider_id.as_deref(),
                    unit.model.as_deref(),
                );
                set_job_item_failed(&tx, &job_id, item_index, &outcome, &now_text)?;
                continue;
            }
            match unit.status.as_str() {
                "succeeded" => {
                    let outcome = unit_outcome(
                        &unit.asset_id,
                        &unit.version_id,
                        &unit.frame_key,
                        Some(unit.unit_id),
                        "succeeded",
                        None,
                        None,
                        unit.provider_id.as_deref(),
                        unit.model.as_deref(),
                    );
                    jobs::mark_items_for_unit(
                        &tx,
                        unit.unit_id.max(0) as u64,
                        "succeeded",
                        &outcome,
                        &now_text,
                    )?;
                }
                "failed" | "unknown" => {
                    let error = decode_unit_error(unit.error_json.as_deref())
                        .unwrap_or_else(|| unit_error("result_unknown", "analysis unit failed"));
                    let outcome = unit_outcome(
                        &unit.asset_id,
                        &unit.version_id,
                        &unit.frame_key,
                        Some(unit.unit_id),
                        "failed",
                        None,
                        Some(&error),
                        unit.provider_id.as_deref(),
                        unit.model.as_deref(),
                    );
                    jobs::mark_items_for_unit(
                        &tx,
                        unit.unit_id.max(0) as u64,
                        "failed",
                        &outcome,
                        &now_text,
                    )?;
                }
                "skipped" => {
                    let error = decode_unit_error(unit.error_json.as_deref())
                        .unwrap_or_else(|| unit_error("input_changed", "analysis input changed"));
                    let outcome = unit_outcome(
                        &unit.asset_id,
                        &unit.version_id,
                        &unit.frame_key,
                        Some(unit.unit_id),
                        "stale",
                        None,
                        Some(&error),
                        unit.provider_id.as_deref(),
                        unit.model.as_deref(),
                    );
                    jobs::mark_items_for_unit(
                        &tx,
                        unit.unit_id.max(0) as u64,
                        "failed",
                        &outcome,
                        &now_text,
                    )?;
                }
                "queued" | "running" => {}
                _ => {}
            }
        }
        let remaining = jobs::pending_job_items(&tx, &job_id)?;
        if remaining.is_empty() {
            let cancel_skipped_now: i64 = db::map_db(
                "analysis cancel skipped count final",
                tx.query_row(
                    "SELECT COUNT(*) FROM analysis_units
                     WHERE job_id = ?1 AND error_json LIKE '%job_cancelled%'",
                    params![job_id],
                    |row| row.get(0),
                ),
            )?;
            let should_cancel = cancel_requested
                && (had_unstarted || cancel_skipped_before > 0 || cancel_skipped_now > 0);
            finalize_analysis_job(&tx, &job_id, &payload, &now_text, should_cancel)?;
            continue;
        }
        let mut waiting_outcomes: Vec<(u32, Value)> = Vec::new();
        let mut all_waiting = true;
        for (item_index, _payload, unit_id) in &remaining {
            let Some(unit_id) = unit_id else {
                all_waiting = false;
                break;
            };
            let Some(unit) = load_unit_by_id(&tx, *unit_id as i64)? else {
                all_waiting = false;
                break;
            };
            if unit.status == "queued"
                && let Some(reason) = unit.wait_reason.as_deref()
            {
                let outcome = unit_outcome(
                    &unit.asset_id,
                    &unit.version_id,
                    &unit.frame_key,
                    Some(unit.unit_id),
                    "waiting",
                    Some(reason),
                    None,
                    unit.provider_id.as_deref(),
                    unit.model.as_deref(),
                );
                waiting_outcomes.push((*item_index, outcome));
            } else {
                all_waiting = false;
                break;
            }
        }
        if all_waiting {
            for (item_index, outcome) in waiting_outcomes {
                set_job_item_failed(&tx, &job_id, item_index, &outcome, &now_text)?;
            }
            finalize_analysis_job(&tx, &job_id, &payload, &now_text, false)?;
        }
    }
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rusqlite::{Connection, params};
    use shiori_api::{
        ActorKind, ActorRef, AssetClass, FieldSource, FieldSourceKind, FileRole, FrameMapView,
        FrameStructureMode, FrameStructureSummary, FrameView, MetadataFields, Rect, TaskKind,
        TechnicalFacts,
    };

    use super::{
        HttpError, MAX_RESPONSE_BYTES, QUEUED_SCAN_BATCH, decode_chunked, semantic_plan,
        try_reserve_next,
    };
    use crate::assets;
    use crate::library::Library;
    use crate::quota::QuotaTracker;
    use crate::shutdown::Shutdown;
    use crate::state::CoreState;
    use crate::time::now_rfc3339;

    fn assert_protocol(result: Result<Vec<u8>, HttpError>, label: &str) {
        match result {
            Err(HttpError::Protocol) => {}
            other => panic!("{label}: expected Protocol, got {other:?}"),
        }
    }

    fn assert_too_large(result: Result<Vec<u8>, HttpError>, label: &str) {
        match result {
            Err(HttpError::ResponseTooLarge) => {}
            other => panic!("{label}: expected ResponseTooLarge, got {other:?}"),
        }
    }

    #[test]
    fn decode_chunked_accepts_valid_chunks_and_rejects_malicious_input() {
        assert_eq!(
            decode_chunked(b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n").unwrap(),
            b"Wikipedia"
        );
        assert_eq!(decode_chunked(b"0\r\n\r\n").unwrap(), b"");

        assert_protocol(decode_chunked(b""), "empty");
        assert_protocol(decode_chunked(b"zz\r\nabc\r\n"), "invalid hex");
        assert_protocol(decode_chunked(b"5\r\nab\r\n"), "truncated chunk data");
        assert_protocol(decode_chunked(b"5\r\nabcdeX\r\n"), "missing chunk CRLF");
        assert_protocol(decode_chunked(b"4\r\nabcd"), "missing terminator");
        assert_too_large(
            decode_chunked(b"ffffffffffffffff\r\n"),
            "chunk size overflow",
        );
        let oversized = format!("{:x}\r\n", MAX_RESPONSE_BYTES + 1);
        assert_too_large(
            decode_chunked(oversized.as_bytes()),
            "chunk larger than response limit",
        );
    }

    fn insert_synthetic_version(
        conn: &Connection,
        asset_id: &str,
        version_id: &str,
        frame_count: u32,
        frame_size: u32,
        now_text: &str,
    ) {
        let frames: Vec<FrameView> = (0..frame_count)
            .map(|index| FrameView {
                key: format!("f{index:05}"),
                index,
                source_file: FileRole::Primary,
                source_file_ordinal: 0,
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: frame_size,
                    height: frame_size,
                },
                empty: false,
                rotated: None,
                trim: None,
                source_size: None,
                pivot: None,
            })
            .collect();
        let frame_map = FrameMapView {
            mode: FrameStructureMode::Explicit,
            grid: None,
            frames,
        };
        let summary = FrameStructureSummary {
            mode: FrameStructureMode::Explicit,
            slot_count: frame_count,
            empty_slot_count: 0,
            cell_width: Some(frame_size),
            cell_height: Some(frame_size),
            playback_frame_count: None,
            fps: None,
            frame_durations_ms: None,
            total_duration_ms: None,
            loop_play: None,
            default_sequence: None,
        };
        let technical_facts = TechnicalFacts {
            mime: "image/png".to_string(),
            size_bytes: 0,
            sha256: "0".repeat(64),
            source_width: frame_size,
            source_height: frame_size,
            has_alpha_channel: false,
            total_pixel_count: u64::from(frame_size) * u64::from(frame_size),
            transparent_pixel_count: 0,
            is_fully_opaque: true,
        };
        let created_by = ActorRef {
            kind: ActorKind::System,
            principal_id: None,
            session_id: None,
        };
        let field_source = FieldSource {
            kind: FieldSourceKind::Import,
            principal_id: None,
            session_id: None,
            adapter: None,
            written_at: now_text.to_string(),
            based_on_version_id: None,
            review_status: None,
            reviewed_at: None,
            reviewer_id: None,
            policy: None,
            promotion_batch: None,
        };
        assets::insert_initial_asset(
            conn,
            asset_id,
            version_id,
            AssetClass::FrameSequence,
            "/",
            &MetadataFields::default(),
            now_text,
            &created_by,
            &[],
            &technical_facts,
            &frame_map,
            &[],
            None,
            &summary,
            &field_source,
        )
        .expect("insert synthetic asset");
    }

    fn insert_queued_semantic_unit(
        conn: &Connection,
        asset_id: &str,
        version_id: &str,
        frame_key: &str,
        now_text: &str,
    ) {
        conn.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json,
                provider_id, model, model_version, job_id,
                created_at, updated_at, started_at, finished_at
             ) VALUES ('semantic_analysis', ?1, ?2, ?3, 'pending-digest',
                       'manual', 'queued', NULL, 0, NULL,
                       'stub', 'stub-model', 'stub-v1', NULL,
                       ?4, ?4, NULL, NULL)",
            params![asset_id, version_id, frame_key, now_text],
        )
        .expect("insert queued semantic unit");
    }

    #[test]
    fn dispatch_scan_skips_blocked_semantic_segments_beyond_first_page() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library_dir = tmp.path().join("library");
        let (library, database) =
            Library::open_or_init(&library_dir).expect("open temporary library");
        let state = CoreState {
            library,
            db: database,
            runtime_dir: tmp.path().join("runtime"),
            admin_token: String::new(),
            started_at: now_rfc3339(),
            shutdown: Arc::new(Shutdown::default()),
            quota: QuotaTracker::default(),
        };
        let now_text = now_rfc3339();
        let blocked_version_asset = "asset-blocked";
        let blocked_version_id = "version-blocked";
        let ready_asset = "asset-ready";
        let ready_version_id = "version-ready";
        let blocked_count = {
            let conn = state.db.lock();
            // Large source frames force one frame per semantic segment, so a
            // few hundred frames are enough to exceed the scan page size.
            insert_synthetic_version(
                &conn,
                blocked_version_asset,
                blocked_version_id,
                203,
                4000,
                &now_text,
            );
            insert_synthetic_version(&conn, ready_asset, ready_version_id, 1, 16, &now_text);
            conn.execute(
                "INSERT INTO analysis_providers(
                    provider_id, kind, endpoint, model, version, capabilities_json,
                    cost_cents_per_call, api_key_env, enabled, created_at, updated_at
                 ) VALUES (
                    'stub', 'http_json', 'http://127.0.0.1:9', 'stub-model', 'stub-v1',
                    '[\"semantic_analysis\"]', 0, NULL, 1, ?1, ?1
                 )",
                params![now_text],
            )
            .expect("insert provider");
            conn.execute(
                "UPDATE analysis_policies
                 SET enabled = 1, trigger = 'manual', windows_json = NULL,
                     provider_id = 'stub', outbound_authorized = 1, updated_at = ?1
                 WHERE task_kind = 'semantic_analysis'",
                params![now_text],
            )
            .expect("enable semantic policy");
            conn.execute(
                "UPDATE analysis_settings
                 SET max_concurrency = 2, daily_budget_cents = 1000, updated_at = ?1
                 WHERE id = 1",
                params![now_text],
            )
            .expect("configure analysis settings");
            let blocked_row = assets::load_version(&conn, blocked_version_id)
                .expect("load blocked version")
                .expect("blocked version row");
            let plan = semantic_plan(&blocked_row).expect("blocked semantic plan");
            let blocked_keys: Vec<String> = plan
                .segments
                .iter()
                .skip(1)
                .map(|segment| segment.key.clone())
                .collect();
            assert!(
                blocked_keys.len() > QUEUED_SCAN_BATCH as usize,
                "expected more than one scan page of blocked segments, got {}",
                blocked_keys.len()
            );
            for key in &blocked_keys {
                insert_queued_semantic_unit(
                    &conn,
                    blocked_version_asset,
                    blocked_version_id,
                    key,
                    &now_text,
                );
            }
            insert_queued_semantic_unit(&conn, ready_asset, ready_version_id, "", &now_text);
            blocked_keys.len()
        };

        let reservation = try_reserve_next(&state)
            .expect("reserve next unit")
            .expect("dispatchable unit behind blocked page must be reserved");
        assert_eq!(reservation.asset_id, ready_asset);
        assert_eq!(reservation.version_id, ready_version_id);
        assert_eq!(reservation.frame_key, "");
        assert_eq!(reservation.task_kind, TaskKind::SemanticAnalysis);

        let second = try_reserve_next(&state).expect("second reserve scan");
        assert!(second.is_none(), "blocked units must remain undispatchable");

        let conn = state.db.lock();
        let (queued_blocked, waited_blocked): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COUNT(wait_reason)
                 FROM analysis_units
                 WHERE asset_id = ?1 AND status = 'queued'",
                params![blocked_version_asset],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("count blocked units");
        assert_eq!(queued_blocked as usize, blocked_count);
        assert_eq!(waited_blocked, 0, "blocked units keep wait_reason NULL");
        let ready_status: String = conn
            .query_row(
                "SELECT status FROM analysis_units WHERE asset_id = ?1",
                params![ready_asset],
                |row| row.get(0),
            )
            .expect("ready unit status");
        assert_eq!(ready_status, "running");
        let (reserved_ready, reserved_blocked): (i64, i64) = conn
            .query_row(
                "SELECT
                    COALESCE(SUM(CASE WHEN asset_id = ?1 THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN asset_id = ?2 THEN 1 ELSE 0 END), 0)
                 FROM analysis_usage WHERE status = 'reserved'",
                params![ready_asset, blocked_version_asset],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("reserved usage counts");
        assert_eq!(reserved_ready, 1);
        assert_eq!(reserved_blocked, 0);
    }
}
