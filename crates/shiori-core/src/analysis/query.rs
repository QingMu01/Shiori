//! Query-time provider calls (embeddings, rerank) with their own reservation and settlement.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

use rusqlite::params;
use serde_json::{Map, Value, json};
use shiori_api::{ApiError, TaskKind};

use super::http::{HttpError, MAX_RESPONSE_BYTES, http_post};
use super::index_head::{ProviderState, resolve_effective_provider};
use super::policy::{load_policy, local_date_and_minutes, parse_timezone_offset};
use super::prepare::build_visual_input;
use super::providers::{ProviderRow, load_provider, load_settings, space_id_for_provider};
use super::scheduler::{Reservation, active_reservation_count, budget_allows, usage_totals};
use super::settle::{PROVIDER_CALL_COMMAND, unit_outcome, update_usage};
use super::validate::{ValidatedOutput, validate_embedding_response};
use super::{ProviderIdentity, unit_error, unit_error_json};
use crate::assets::{self, VersionRow};
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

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
    pub provider_calls: u64,
    pub cost_cents: u64,
}

impl QueryOutcome {
    fn ok(vector: Vec<f32>) -> Self {
        Self {
            values: Some(vector),
            note: None,
            provider_calls: 0,
            cost_cents: 0,
        }
    }

    pub(crate) fn unavailable(modality: QueryModality, reason: &str) -> Self {
        Self {
            values: None,
            note: Some(format!("{} unavailable: {reason}", modality.label())),
            provider_calls: 0,
            cost_cents: 0,
        }
    }

    fn failed(modality: QueryModality, reason: &str) -> Self {
        Self {
            values: None,
            note: Some(format!("{} failed: {reason}", modality.label())),
            provider_calls: 0,
            cost_cents: 0,
        }
    }

    fn with_usage(mut self, provider_calls: u64, cost_cents: u64) -> Self {
        self.provider_calls = provider_calls;
        self.cost_cents = cost_cents;
        self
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
    space_id: String,
    head_generation: Option<u32>,
    external: bool,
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

#[allow(clippy::too_many_arguments)]
fn query_input_digest(
    modality: QueryModality,
    text: &str,
    provider_id: &str,
    model: &str,
    model_version: &str,
    space_id: &str,
    head_generation: Option<u32>,
    frames: &[Value],
) -> String {
    let mut payload = json!({
        "task_kind": modality.task(),
        "modality": modality.as_str(),
        "text": text,
        "provider_id": provider_id,
        "model": model,
        "model_version": model_version,
        "space_id": space_id,
        "head_generation": head_generation,
    });
    if !frames.is_empty() {
        payload["frame_digests"] = Value::Array(
            frames
                .iter()
                .map(|frame| frame["input_digest"].clone())
                .collect(),
        );
    }
    sha256_hex(crate::storage::store::canonical_json(&payload))
}

#[allow(clippy::too_many_arguments)]
fn reserve_query_call(
    state: &CoreState,
    modality: QueryModality,
    query_text: &str,
    expected_provider: &ProviderIdentity,
    space_id: Option<&str>,
    head_generation: Option<u32>,
    explicit: bool,
    session_id: Option<&str>,
    targets: &[RerankFrame<'_>],
    frames: &[Value],
) -> Result<QueryReserveOutcome, ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    crate::process::dispatch::recheck_session(&tx, state.library_id(), session_id)?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, _) = local_date_and_minutes(now, offset);
    let policy_task = modality.policy_task();
    let policy = load_policy(&tx, policy_task)?;
    if !policy.enabled {
        return Ok(QueryReserveOutcome::Unavailable("task_disabled"));
    }
    let provider = if explicit {
        let Some(row) = load_provider(&tx, &expected_provider.0)? else {
            return Ok(QueryReserveOutcome::Unavailable("provider_missing"));
        };
        if row.model != expected_provider.1 || row.version != expected_provider.2 {
            return Ok(QueryReserveOutcome::Unavailable("provider_changed"));
        }
        if !row.enabled || !row.supports(policy_task) {
            return Ok(QueryReserveOutcome::Unavailable("provider_disabled"));
        }
        row
    } else {
        let provider_state = resolve_effective_provider(&tx, policy_task)?;
        match provider_state.state {
            ProviderState::Missing => {
                return Ok(QueryReserveOutcome::Unavailable("provider_missing"));
            }
            ProviderState::Disabled => {
                return Ok(QueryReserveOutcome::Unavailable("provider_disabled"));
            }
            ProviderState::Mismatch => {
                return Ok(QueryReserveOutcome::Unavailable("provider_changed"));
            }
            ProviderState::Ready => match provider_state.provider() {
                Some(provider) => provider.clone(),
                None => return Ok(QueryReserveOutcome::Unavailable("provider_missing")),
            },
        }
    };
    if (
        provider.provider_id.as_str(),
        provider.model.as_str(),
        provider.version.as_str(),
    ) != (
        expected_provider.0.as_str(),
        expected_provider.1.as_str(),
        expected_provider.2.as_str(),
    ) {
        return Ok(QueryReserveOutcome::Unavailable("provider_changed"));
    }
    let local = provider.is_local(policy_task);
    if !local && !policy.outbound_authorized {
        return Ok(QueryReserveOutcome::Unavailable("outbound_not_authorized"));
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
    let resolved_space_id = space_id
        .map(str::to_string)
        .unwrap_or_else(|| space_id_for_provider(policy_task, &provider));
    let input_digest = query_input_digest(
        modality,
        query_text,
        &provider.provider_id,
        &provider.model,
        &provider.version,
        &resolved_space_id,
        head_generation,
        frames,
    );
    let external = !local;
    crate::storage::db::map_db(
        "query embedding usage reserve",
        tx.execute(
            "INSERT INTO analysis_usage(
                day, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, cost_cents,
                status, created_at, settled_at, failure_reason, external
             ) VALUES (?1, NULL, NULL, ?8, NULL, NULL, NULL,
                       ?2, ?3, ?4, ?5, ?6, 'reserved', ?7, NULL, NULL, ?9)",
            params![
                day,
                provider.provider_id,
                provider.model,
                provider.version,
                input_digest,
                provider.cost_cents_per_call.min(i64::MAX as u64) as i64,
                now_text,
                modality.task().as_str(),
                if external { 1i64 } else { 0i64 },
            ],
        ),
    )?;
    let entry_id: i64 = crate::storage::db::map_db(
        "query embedding usage entry id",
        tx.query_row("SELECT last_insert_rowid()", [], |row| row.get(0)),
    )?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(QueryReserveOutcome::Reserved(Box::new(QueryReservation {
        entry_id,
        frame_refs,
        modality,
        input_digest,
        provider,
        space_id: resolved_space_id,
        head_generation,
        external,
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
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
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
        crate::storage::db::map_db(
            "query outbound log insert",
            tx.execute(
                "INSERT INTO analysis_outbound_log(
                    at, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                    provider_id, model, model_version, input_digest, endpoint,
                    http_status, outcome, error_reason, duration_ms,
                    request_bytes, response_bytes, external
                 ) VALUES (?1, NULL, NULL, ?13, '', '', '', ?2, ?3, ?4,
                           ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?14)",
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
                    if reservation.external { 1i64 } else { 0i64 },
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
        "space_id".to_string(),
        Value::String(reservation.space_id.clone()),
    );
    detail.insert(
        "head_generation".to_string(),
        reservation
            .head_generation
            .map(Value::from)
            .unwrap_or(Value::Null),
    );
    detail.insert("external".to_string(), Value::from(reservation.external));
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
    crate::storage::store::insert_audit(
        &tx,
        &crate::storage::store::AuditRecord {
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
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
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

#[allow(clippy::too_many_arguments)]
fn query_provider_inner(
    state: &CoreState,
    modality: QueryModality,
    query_text: &str,
    expected_provider: &ProviderIdentity,
    space_id: Option<&str>,
    head_generation: Option<u32>,
    explicit: bool,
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
        space_id,
        head_generation,
        explicit,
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
    let cost = reservation.provider.cost_cents_per_call;
    let (provider_calls, cost_cents) = match &outcome {
        QueryCallOutcome::Success { .. } => (1u64, cost),
        QueryCallOutcome::Failed {
            consume_budget,
            attempted,
            ..
        } => {
            if *consume_budget {
                (1u64, cost)
            } else if *attempted {
                (1u64, 0)
            } else {
                (0u64, 0)
            }
        }
    };
    let vector = settle_query_call(state, &reservation, outcome)?;
    match vector {
        Some(vector) => Ok(QueryOutcome::ok(vector).with_usage(provider_calls, cost_cents)),
        None => Ok(
            QueryOutcome::failed(modality, reason_for_note.unwrap_or("unknown"))
                .with_usage(provider_calls, cost_cents),
        ),
    }
}

/// A provider failure must leave the other retrieval routes usable.
#[allow(clippy::too_many_arguments)]
pub(crate) fn query_provider(
    state: &CoreState,
    modality: QueryModality,
    query_text: &str,
    expected_provider: &ProviderIdentity,
    space_id: Option<&str>,
    head_generation: Option<u32>,
    explicit: bool,
    session_id: Option<&str>,
    targets: &[RerankFrame<'_>],
) -> QueryOutcome {
    match catch_unwind(AssertUnwindSafe(|| {
        query_provider_inner(
            state,
            modality,
            query_text,
            expected_provider,
            space_id,
            head_generation,
            explicit,
            session_id,
            targets,
        )
    })) {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(_)) | Err(_) => QueryOutcome::unavailable(modality, "internal"),
    }
}

pub(super) fn settle_call_fallback(
    state: &CoreState,
    reservation: &Reservation,
) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let error = unit_error("result_unknown", "analysis settlement failed");
    crate::storage::db::map_db(
        "fallback usage settle",
        tx.execute(
            "UPDATE analysis_usage
             SET status = 'unknown', settled_at = ?1, failure_reason = 'result_unknown'
             WHERE entry_id = ?2 AND status = 'reserved'",
            params![now_text, reservation.entry_id],
        ),
    )?;
    crate::storage::db::map_db(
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
    crate::jobs::mark_items_for_unit(
        &tx,
        reservation.unit_id.max(0) as u64,
        "failed",
        &outcome_value,
        &now_text,
    )?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}
