//! Analysis batch scope resolution, selection, preview and submission (`admin.analysis.batch.*`).

use std::collections::HashSet;

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    AnalysisBatchExcluded, AnalysisBatchParams, AnalysisBatchPreviewResult,
    AnalysisBatchSubmitResult, ApiError, IDEMPOTENCY_RETENTION_SECONDS, JobKind, JobOwnerKind,
    JobStatus, TaskKind,
};

use super::index_head::{
    EffectiveProvider, ProviderState, effective_provider_locality, resolve_effective_provider,
};
use super::policy::{PolicyRow, is_configurable_task, load_policy, parse_task_kind};
use super::unit_queue::{
    latest_unit_for_scope, matching_cancelled_unit, matching_failed_unit, matching_inflight_unit,
    merge_unit_into, queued_unit_for_scope, upsert_queued_for_spec,
};
use super::units::{
    ScopeAsset, UnitSpec, asset_unit_specs, load_active_asset_version, result_is_valid,
};
use super::{invalid, mark_analysis_dirty};
use crate::assets::{self};
use crate::jobs::{JobItemInput, NewJob};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Batch preview / submit
// ---------------------------------------------------------------------------
pub(super) fn collection_active_asset_ids(
    conn: &Connection,
    collection_id: &str,
) -> Result<Vec<String>, ApiError> {
    let mut statement = crate::storage::db::map_db(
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
    crate::storage::db::map_db("analysis collection scope query", ids)
}

fn parse_batch_params(conn: &Connection, values: &Value) -> Result<AnalysisBatchParams, ApiError> {
    crate::process::params::check_known_keys(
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
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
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
    let mut parsed: AnalysisBatchParams = crate::process::params::deserialize(values)?;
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
            "task_kind must be semantic_analysis, text_embedding, visual_embedding, ocr or transcription",
        ));
    }
    Ok(parsed)
}

pub(super) fn active_asset_ids(
    conn: &Connection,
    class: Option<shiori_api::AssetClass>,
) -> Result<Vec<String>, ApiError> {
    let mut statement = crate::storage::db::map_db(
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
    crate::storage::db::map_db("analysis scope query", ids)
}

pub(super) fn resolve_batch_scope(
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
    local: bool,
) -> Option<&'static str> {
    if derived_paused {
        return Some("derived_paused");
    }
    if !policy.enabled {
        return Some("task_disabled");
    }
    if !local && !policy.outbound_authorized {
        return Some("outbound_not_authorized");
    }
    match provider.state {
        ProviderState::Missing => Some("provider_missing"),
        ProviderState::Disabled | ProviderState::Mismatch => Some("provider_disabled"),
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

pub(super) struct BatchCandidate {
    pub(super) spec: UnitSpec,
    pub(super) wait_reason: Option<String>,
    pub(super) retry_unit: Option<i64>,
}

pub(super) struct BatchSelection {
    pub(super) asset_ids: Vec<String>,
    pub(super) reusable_units: u64,
    pub(super) pending_units: u64,
    pub(super) restricted_units: u64,
    pub(super) estimated_cost_cents: u64,
    pub(super) wait_reason: Option<String>,
    pub(super) excluded: Vec<AnalysisBatchExcluded>,
    pub(super) candidates: Vec<BatchCandidate>,
}

pub(super) fn select_batch(
    conn: &Connection,
    params: &AnalysisBatchParams,
    derived_paused: bool,
    policy: &PolicyRow,
    provider: &EffectiveProvider,
    local: bool,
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
                } else if let Some(cancelled_id) = matching_cancelled_unit(conn, &spec)? {
                    Some(cancelled_id)
                } else {
                    let Some(latest) = latest_unit_for_scope(conn, &spec)? else {
                        continue;
                    };
                    if latest.status != "failed" && latest.status != "unknown" {
                        if latest.is_cancelled_or_identity_skip() {
                            // The cancelled/identity-skipped row belongs to an
                            // older target; keep it and create a current unit.
                            None
                        } else {
                            continue;
                        }
                    } else {
                        // Changed digest or provider identity: keep the failed
                        // row and create a new unit for the current target.
                        None
                    }
                }
            } else {
                None
            };
            let wait_reason_for_candidate = if let Some(reason) =
                external_wait_reason(derived_paused, policy, provider, local)
            {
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
                && external_wait_reason(derived_paused, policy, provider, local).is_none()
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
        let paused = crate::jobs::derived::analysis_paused_conn(&conn)?;
        let policy = load_policy(&conn, params_parsed.task_kind)?;
        let provider = resolve_effective_provider(&conn, params_parsed.task_kind)?;
        let local = effective_provider_locality(&conn, params_parsed.task_kind)?;
        let selection = select_batch(&conn, &params_parsed, paused, &policy, &provider, local)?;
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
        serde_json::to_value(result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(super) fn request_covered(active_ids: &Value, requested_ids: &[String]) -> bool {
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

pub(super) fn job_covers_units(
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
    let mut statement = crate::storage::db::map_db(
        "analysis job units prepare",
        conn.prepare(
            "SELECT u.asset_id, u.version_id, u.frame_key, u.input_digest,
                    u.provider_id, u.model, u.model_version, u.provider_pinned
             FROM job_items i JOIN analysis_units u ON u.unit_id = i.unit_id
             WHERE i.job_id = ?1 AND u.task_kind = ?2",
        ),
    )?;
    let rows = crate::storage::db::map_db(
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
                provider_pinned: row.get::<_, i64>(7)? != 0,
            })
        }),
    )?;
    for row in rows {
        missing.remove(&crate::storage::db::map_db("analysis job unit", row)?);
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
    let mut statement = crate::storage::db::map_db(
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
    let rows = crate::storage::db::map_db("active analysis jobs", rows)?;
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
        if payload.get("switch").and_then(Value::as_bool) == Some(true) {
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
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok((replayed, false));
    }
    let params_parsed = parse_batch_params(&tx, values)?;
    let paused = crate::jobs::derived::analysis_paused_conn(&tx)?;
    let policy = load_policy(&tx, params_parsed.task_kind)?;
    let provider = resolve_effective_provider(&tx, params_parsed.task_kind)?;
    let local = effective_provider_locality(&tx, params_parsed.task_kind)?;
    let selection = select_batch(&tx, &params_parsed, paused, &policy, &provider, local)?;
    if let Some(covered) = find_covering_active_job(&tx, &params_parsed, &selection)? {
        if let Some(key) = idempotency_key {
            crate::storage::store::record_idempotency(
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
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok((covered, false));
    }
    let unit_count = selection.pending_units + selection.restricted_units;
    let reused_count = selection.reusable_units;
    let job_id = crate::jobs::new_job_id();
    let submit_result = AnalysisBatchSubmitResult {
        job_id: job_id.clone(),
        task_kind: params_parsed.task_kind,
        status: JobStatus::Queued,
        unit_count,
        reused_count,
        estimated_cost_cents: selection.estimated_cost_cents,
    };
    let submit_value = serde_json::to_value(&submit_result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
            crate::storage::db::map_db(
                "analysis unit retry requeue",
                tx.execute(
                    "UPDATE analysis_units
                     SET status = 'queued', trigger = 'manual', wait_reason = ?1,
                         error_json = NULL, job_id = ?2, input_digest = ?3,
                         provider_id = ?4, model = ?5, model_version = ?6,
                         provider_pinned = ?9,
                         started_at = NULL, finished_at = NULL, updated_at = ?7
                     WHERE unit_id = ?8
                       AND (status IN ('failed', 'unknown')
                            OR (status = 'skipped'
                                AND (error_json LIKE '%job_cancelled%'
                                     OR error_json LIKE '%provider_changed%')))",
                    params![
                        wait_reason,
                        job_id,
                        effective_spec.input_digest,
                        provider_id,
                        model,
                        model_version,
                        now_text,
                        retry_id,
                        i64::from(effective_spec.provider_pinned),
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
    crate::jobs::insert_job(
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
                "job_id": job_id,
                "task_kind": params_parsed.task_kind,
                "unit_count": unit_count,
                "reused_count": reused_count,
                "estimated_cost_cents": selection.estimated_cost_cents,
                "restricted_units": selection.restricted_units,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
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
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    mark_analysis_dirty();
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok((submit_value, true))
}
