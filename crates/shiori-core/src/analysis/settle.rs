//! Settling a provider call: usage, audit, outbound log and derived writes.

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use shiori_api::{AnalysisBatchUnitOutcome, AnalysisUnitError, ApiError, FileRole, TaskKind};

use super::auto_enqueue::enqueue_auto_task_tx;
use super::index_head::{ProviderState, resolve_effective_provider, resolve_pinned_provider};
use super::prepare::{CallOutcome, TranscriptionContext};
use super::scheduler::Reservation;
use super::timed_units::split_timed_analysis_frame_key;
use super::unit_snapshot::current_unit_digest;
use super::validate::ValidatedOutput;
use super::{mark_analysis_dirty, unit_error, unit_error_json};
use crate::assets::{self};
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

pub(super) const PROVIDER_CALL_COMMAND: &str = "analysis.provider.call";

// ---------------------------------------------------------------------------
// Settlement, recovery and job reconciliation
// ---------------------------------------------------------------------------
#[allow(clippy::too_many_arguments)]
pub(super) fn unit_outcome(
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
    detail.insert("external".to_string(), Value::from(reservation.external));
    crate::storage::store::insert_audit(
        conn,
        &crate::storage::store::AuditRecord {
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
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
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
    crate::storage::db::map_db(
        "analysis outbound log insert",
        conn.execute(
            "INSERT INTO analysis_outbound_log(
                at, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, endpoint,
                http_status, outcome, error_reason, duration_ms,
                request_bytes, response_bytes, external
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                       ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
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
                if reservation.external { 1i64 } else { 0i64 },
            ],
        ),
    )?;
    Ok(())
}

pub(super) fn update_usage(
    conn: &Connection,
    entry_id: i64,
    status: &str,
    at: &str,
    failure_reason: Option<&str>,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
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
    if reservation.provider_pinned {
        let provider_eff = resolve_pinned_provider(
            conn,
            reservation.task_kind,
            Some(&reservation.provider.provider_id),
            Some(&reservation.provider.model),
            Some(&reservation.provider.version),
        )?;
        if provider_eff.state == ProviderState::Mismatch {
            return Ok(Some(unit_error(
                "provider_changed",
                "pinned provider identity changed",
            )));
        }
        if provider_eff.state != ProviderState::Ready {
            return Ok(Some(unit_error(
                "provider_changed",
                "pinned provider is unavailable",
            )));
        }
        let Some(current_provider) = provider_eff.provider() else {
            return Ok(Some(unit_error(
                "provider_changed",
                "pinned provider is unavailable",
            )));
        };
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
        let _ = current_provider;
        return Ok(None);
    }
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

fn timed_frame_timing_tx(
    conn: &Connection,
    version_id: &str,
    frame_key: &str,
) -> Result<Option<(String, String, u64, u64)>, ApiError> {
    let Some((track_id, raw_frame_key)) = split_timed_analysis_frame_key(frame_key) else {
        return Ok(None);
    };
    let Some(track) = crate::timed::load_timed_tracks(conn, version_id)?
        .into_iter()
        .find(|track| track.track_id == track_id)
    else {
        return Ok(None);
    };
    let frames = crate::timed::load_media_frames(conn, version_id, track_id)?;
    let index = crate::timed::TimedFrameIndex::new(&track, &frames);
    let Some(frame) = frames.iter().find(|frame| frame.frame_key == raw_frame_key) else {
        return Ok(None);
    };
    let Some((start_ms, end_ms)) = index.range_for(frame) else {
        return Ok(None);
    };
    Ok(Some((
        track_id.to_string(),
        raw_frame_key.to_string(),
        start_ms,
        end_ms,
    )))
}

fn sync_timed_ocr_units_tx(
    conn: &Connection,
    reservation: &Reservation,
    result: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let Some((track_id, raw_frame_key, start_ms, end_ms)) =
        timed_frame_timing_tx(conn, &reservation.version_id, &reservation.frame_key)?
    else {
        return Ok(());
    };
    let regions = result
        .get("regions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let text = regions
        .iter()
        .filter_map(|region| region.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let units = if text.trim().is_empty() {
        Vec::new()
    } else {
        vec![crate::content::TimedUnitInput {
            kind: "ocr_frame".to_string(),
            file_role: FileRole::Primary,
            ordinal: 0,
            relative_path: None,
            locator: json!({
                "kind": "ocr_frame",
                "frame_key": raw_frame_key,
                "track_id": track_id,
                "start_ms": start_ms,
                "end_ms": end_ms,
                "regions": regions,
            }),
            text: Some(text),
            metadata: json!({
                "source": "ocr",
                "provider_id": reservation.provider.provider_id,
                "model": reservation.provider.model,
                "model_version": reservation.provider.version,
                "input_digest": reservation.input_digest,
            }),
            track_id: Some(track_id.clone()),
            start_ms: Some(start_ms),
            end_ms: Some(end_ms),
        }]
    };
    crate::content::replace_timed_units_tx(
        conn,
        &reservation.version_id,
        &reservation.asset_id,
        "ocr_frame",
        Some(&track_id),
        Some(("frame_key", &json!(raw_frame_key))),
        &units,
        now_text,
    )
}

fn sync_transcription_units_tx(
    conn: &Connection,
    reservation: &Reservation,
    context: &TranscriptionContext,
    result: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let chunk_key = format!(
        "{}:{}-{}",
        context.track_id, context.start_ms, context.end_ms
    );
    let language = result
        .get("language")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut units = Vec::new();
    if let Some(segments) = result.get("segments").and_then(Value::as_array) {
        for (index, segment) in segments.iter().enumerate() {
            let Some(start_ms) = segment.get("start_ms").and_then(Value::as_u64) else {
                continue;
            };
            let Some(end_ms) = segment.get("end_ms").and_then(Value::as_u64) else {
                continue;
            };
            let Some(text) = segment.get("text").and_then(Value::as_str) else {
                continue;
            };
            let mut locator = json!({
                "kind": "transcript_segment",
                "chunk_key": chunk_key,
                "track_id": context.track_id,
                "start_ms": start_ms,
                "end_ms": end_ms,
                "index": index,
            });
            if let Some(language) = &language {
                locator["language"] = json!(language);
            }
            let mut metadata = json!({
                "source": "transcription",
                "chunk_key": chunk_key,
                "provider_id": reservation.provider.provider_id,
                "model": reservation.provider.model,
                "model_version": reservation.provider.version,
                "input_digest": reservation.input_digest,
            });
            if let Some(language) = &language {
                metadata["language"] = json!(language);
            }
            units.push(crate::content::TimedUnitInput {
                kind: "transcript_segment".to_string(),
                file_role: FileRole::Primary,
                ordinal: 0,
                relative_path: None,
                locator,
                text: Some(text.to_string()),
                metadata,
                track_id: Some(context.track_id.clone()),
                start_ms: Some(start_ms),
                end_ms: Some(end_ms),
            });
        }
    }
    crate::content::replace_timed_units_tx(
        conn,
        &reservation.version_id,
        &reservation.asset_id,
        "transcript_segment",
        Some(&context.track_id),
        Some(("chunk_key", &json!(chunk_key))),
        &units,
        now_text,
    )
}

pub(super) fn settle_call(
    state: &CoreState,
    reservation: &Reservation,
    outcome: CallOutcome,
) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    crate::storage::db::map_db(
        "analysis usage external sync",
        tx.execute(
            "UPDATE analysis_usage SET external = ?1 WHERE entry_id = ?2",
            params![
                if reservation.external { 1i64 } else { 0i64 },
                reservation.entry_id
            ],
        ),
    )?;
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
                TaskKind::SemanticAnalysis | TaskKind::Ocr | TaskKind::Transcription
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
                    let result_json = serde_json::to_string(value).map_err(|error| {
                        crate::storage::db::internal_error("semantic result encode", error)
                    })?;
                    crate::storage::db::map_db(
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
                    let result_json = serde_json::to_string(value).map_err(|error| {
                        crate::storage::db::internal_error("ocr result encode", error)
                    })?;
                    crate::storage::db::map_db(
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
                    sync_timed_ocr_units_tx(&tx, reservation, value, &now_text)?;
                }
                ValidatedOutput::Transcription(value) => {
                    let result_json = serde_json::to_string(value).map_err(|error| {
                        crate::storage::db::internal_error("transcription result encode", error)
                    })?;
                    crate::storage::db::map_db(
                        "transcription result insert",
                        tx.execute(
                            "INSERT INTO analysis_results(
                                task_kind, asset_id, version_id, frame_key, input_digest,
                                provider_id, model, model_version, result_json, created_at
                             ) VALUES ('transcription', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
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
                    if let Some(context) = &reservation.transcription_context {
                        sync_transcription_units_tx(&tx, reservation, context, value, &now_text)?;
                    }
                }
                ValidatedOutput::Embedding(vector) => {
                    let vector_json = serde_json::to_string(vector).map_err(|error| {
                        crate::storage::db::internal_error("vector encode", error)
                    })?;
                    crate::storage::db::map_db(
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
                    crate::storage::db::map_db(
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
                    crate::jobs::mark_items_for_unit(
                        &tx,
                        reservation.unit_id.max(0) as u64,
                        "succeeded",
                        &outcome_value,
                        &now_text,
                    )?;
                    crate::storage::store::bump_index_generation(&tx)?;
                    let feeds_search_and_text = matches!(
                        reservation.task_kind,
                        TaskKind::SemanticAnalysis | TaskKind::Ocr | TaskKind::Transcription
                    );
                    if feeds_search_and_text {
                        crate::storage::store::insert_outbox(
                            &tx,
                            "derived.search_document",
                            &json!({
                                "asset_id": reservation.asset_id,
                                "version_id": reservation.version_id,
                            }),
                            &now_text,
                        )
                        .map_err(|error| {
                            crate::storage::db::internal_error("outbox insert", error)
                        })?;
                    }
                    if feeds_search_and_text
                        && let Some(asset) = assets::load_asset(&tx, &reservation.asset_id)?
                        && asset.lifecycle == shiori_api::LifecycleState::Active
                        && asset.current_version_id.as_deref()
                            == Some(reservation.version_id.as_str())
                        && let Some(version) = assets::load_version(&tx, &reservation.version_id)?
                    {
                        let promoted = if reservation.task_kind == TaskKind::SemanticAnalysis {
                            crate::metadata::tag_promotion::promote_after_semantic_tx(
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
                    crate::storage::db::map_db(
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
                    crate::jobs::mark_items_for_unit(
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
            crate::storage::db::map_db(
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
            crate::jobs::mark_items_for_unit(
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
            crate::storage::db::map_db(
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
            crate::jobs::mark_items_for_unit(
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
            crate::storage::db::map_db(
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if dirty_after {
        mark_analysis_dirty();
    }
    Ok(())
}
