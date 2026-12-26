//! Pre-call recheck, provider execution and outcome classification.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::{self};
use std::time::Instant;

use serde_json::{Map, Value, json};
use shiori_api::{AnalysisUnitError, ApiError, TaskKind};

use super::http::{HttpError, MAX_RESPONSE_BYTES, http_post};
use super::index_head::{
    EffectiveProvider, ProviderState, resolve_effective_provider, resolve_pinned_provider,
};
use super::policy::{load_policy, local_date_and_minutes, parse_timezone_offset};
use super::prepare::{CallOutcome, PrepError, prepare_request};
use super::providers::load_settings;
use super::query::settle_call_fallback;
use super::scheduler::{
    Reservation, active_reservation_count, log_analysis_error, schedule_allows, usage_totals,
};
use super::settle::settle_call;
use super::unit_snapshot::current_unit_digest;
use super::validate::{
    schema_error, validate_embedding_response, validate_ocr_response, validate_semantic_response,
    validate_transcription_response,
};
use super::{unit_error, unit_error_with_status};
use crate::assets::{self};
use crate::process::state::CoreState;
use crate::storage::time::now_epoch;

enum RecheckOutcome {
    Proceed,
    Stale(AnalysisUnitError),
    Failed(AnalysisUnitError),
    Requeue(Option<String>),
}

fn recheck_before_call(
    state: &CoreState,
    reservation: &mut Reservation,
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
    let paused = crate::jobs::derived::analysis_paused_conn(&conn)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, local_minutes) = local_date_and_minutes(now_epoch(), offset);
    let provider_state = if reservation.provider_pinned {
        resolve_pinned_provider(
            &conn,
            reservation.task_kind,
            Some(&reservation.provider.provider_id),
            Some(&reservation.provider.model),
            Some(&reservation.provider.version),
        )?
    } else {
        resolve_effective_provider(&conn, reservation.task_kind)?
    };
    if paused {
        return Ok(RecheckOutcome::Requeue(Some("derived_paused".to_string())));
    }
    if !policy.enabled {
        return Ok(RecheckOutcome::Requeue(Some("task_disabled".to_string())));
    }
    if reservation.provider_pinned {
        // A pinned unit reports its target state before authorization so a
        // missing/changed target is not masked as an external authorization
        // wait; a ready external target still requires outbound authorization.
        match provider_state.state {
            ProviderState::Missing => {
                return Ok(RecheckOutcome::Requeue(Some(
                    "provider_missing".to_string(),
                )));
            }
            ProviderState::Disabled => {
                if let Some(row) = provider_state.provider() {
                    reservation.external = !row.is_local(reservation.task_kind);
                }
                return Ok(RecheckOutcome::Requeue(Some(
                    "provider_disabled".to_string(),
                )));
            }
            ProviderState::Mismatch => {
                return Ok(RecheckOutcome::Failed(unit_error(
                    "provider_changed",
                    "pinned provider identity changed",
                )));
            }
            ProviderState::Ready => {}
        }
    }
    let current_external = match provider_state.provider() {
        Some(row) => !row.is_local(reservation.task_kind),
        None => reservation.external,
    };
    reservation.external = current_external;
    if current_external && !policy.outbound_authorized {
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
        ProviderState::Mismatch => {
            if reservation.provider_pinned {
                return Ok(RecheckOutcome::Failed(unit_error(
                    "provider_changed",
                    "pinned provider identity changed",
                )));
            }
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
    reservation.external = !current_provider.is_local(reservation.task_kind);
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
        || current_provider.deployment != reservation.provider.deployment
        || current_provider.local_capabilities != reservation.provider.local_capabilities
        || current_provider.api_key_env != reservation.provider.api_key_env
        || current_provider.shared_image_text_space != reservation.provider.shared_image_text_space
    {
        return Ok(RecheckOutcome::Requeue(None));
    }
    let provider_eff = EffectiveProvider {
        state: ProviderState::Ready,
        provider: Some(current_provider.clone()),
        head: None,
        pinned: reservation.provider_pinned,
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
        RecheckOutcome::Failed(error) => Some(CallOutcome::ProviderFailure {
            error,
            consume_budget: false,
            http_status: None,
            duration_ms: 0,
            request_bytes: 0,
            response_bytes: 0,
            attempted: false,
        }),
        RecheckOutcome::Requeue(wait_reason) => Some(CallOutcome::RetryLater { wait_reason }),
    }
}

pub(super) fn analysis_call_worker(state: Arc<CoreState>, reservation: Reservation) {
    let mut reservation = reservation;
    let outcome = match catch_unwind(AssertUnwindSafe(|| {
        prepare_and_call(&state, &mut reservation)
    })) {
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

fn prepare_and_call(state: &CoreState, reservation: &mut Reservation) -> CallOutcome {
    let dispatch_delay = crate::process::fault::analysis_dispatch_delay();
    if !dispatch_delay.is_zero() {
        thread::sleep(dispatch_delay);
    }
    if crate::process::fault::analysis_worker_panic() {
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
    let prepare_delay = crate::process::fault::analysis_prepare_delay();
    if !prepare_delay.is_zero() {
        thread::sleep(prepare_delay);
    }
    let prepared = match prepare_request(state, &*reservation) {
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
        } else if reservation.task_kind == TaskKind::Transcription {
            "audio_segment".to_string()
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
                TaskKind::Transcription => match prepared.transcription.as_ref() {
                    Some(context) => validate_transcription_response(&value, context),
                    None => Err(schema_error("missing transcription context")),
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
