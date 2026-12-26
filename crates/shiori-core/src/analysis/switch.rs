//! Index generation switch preview and submission (`admin.analysis.switch.preview|submit`).

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    AnalysisBatchParams, AnalysisBatchSubmitResult, AnalysisSwitchParams,
    AnalysisSwitchPreviewResult, AnalysisSwitchSubmitResult, AnalysisSwitchSummary,
    AnalysisSwitchTarget, AnalysisSwitchTargetPreview, AnalysisSwitchTargetSubmit, ApiError,
    ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, JobKind, JobOwnerKind, JobStatus, TaskKind,
};

use super::batch::{
    BatchSelection, active_asset_ids, collection_active_asset_ids, job_covers_units,
    request_covered, select_batch,
};
use super::index_head::{EffectiveProvider, load_index_head, target_effective_provider};
use super::policy::{is_configurable_task, load_policy};
use super::providers::{ProviderRow, load_provider, space_id_for_provider, validate_provider_id};
use super::unit_queue::{merge_unit_into, queued_unit_for_scope, upsert_queued_for_spec};
use super::{invalid, mark_analysis_dirty};
use crate::jobs::{JobItemInput, NewJob};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Index heads, model switching and frozen-sample comparison
// ---------------------------------------------------------------------------
struct ParsedSwitch {
    targets: Vec<AnalysisSwitchTarget>,
    asset_ids: Option<Vec<String>>,
    retry_failed: bool,
}

fn parse_switch_params(conn: &Connection, values: &Value) -> Result<ParsedSwitch, ApiError> {
    crate::process::params::check_known_keys(
        values,
        &[
            "targets",
            "asset_ids",
            "asset_class",
            "collection_id",
            "retry_failed",
        ],
        "analysis switch params",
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
    let mut parsed: AnalysisSwitchParams = crate::process::params::deserialize(values)?;
    if parsed.targets.is_empty() || parsed.targets.len() > 4 {
        return Err(invalid(
            "targets",
            "out_of_range",
            "targets must contain 1-4 entries",
        ));
    }
    let mut seen_tasks = Vec::new();
    for target in &parsed.targets {
        if !is_configurable_task(target.task_kind) {
            return Err(invalid(
                "task_kind",
                "invalid_value",
                "task_kind must be semantic_analysis, text_embedding, visual_embedding, ocr or transcription",
            ));
        }
        if !matches!(
            target.task_kind,
            TaskKind::TextEmbedding | TaskKind::VisualEmbedding
        ) {
            return Err(invalid(
                "task_kind",
                "unsupported_task",
                "only text_embedding and visual_embedding tasks support index switch",
            ));
        }
        if seen_tasks.contains(&target.task_kind) {
            return Err(invalid(
                "targets",
                "duplicate_target",
                "each target task_kind may appear only once",
            ));
        }
        seen_tasks.push(target.task_kind);
        validate_provider_id(&target.provider_id)?;
    }
    if let Some(class) = parsed.asset_class.take() {
        parsed.asset_ids = Some(active_asset_ids(conn, Some(class))?);
    }
    if let Some(collection_id) = parsed.collection_id.take() {
        parsed.asset_ids = Some(collection_active_asset_ids(conn, &collection_id)?);
    }
    Ok(ParsedSwitch {
        targets: parsed.targets,
        asset_ids: parsed.asset_ids,
        retry_failed: parsed.retry_failed.unwrap_or(false),
    })
}

pub(super) struct SwitchTargetContext {
    pub(super) task_kind: TaskKind,
    pub(super) provider: ProviderRow,
    pub(super) space_id: String,
    local: bool,
    effective: EffectiveProvider,
    current_generation: Option<u32>,
}

pub(super) fn resolve_switch_target(
    conn: &Connection,
    target: &AnalysisSwitchTarget,
) -> Result<SwitchTargetContext, ApiError> {
    let Some(provider) = load_provider(conn, &target.provider_id)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
            .with_detail("reason", "provider_missing")
            .with_detail("provider_id", target.provider_id.clone()));
    };
    let space_id = space_id_for_provider(target.task_kind, &provider);
    let local = provider.is_local(target.task_kind);
    let current_generation = load_index_head(conn, target.task_kind)?.map(|head| head.generation);
    let effective = target_effective_provider(provider.clone(), target.task_kind);
    Ok(SwitchTargetContext {
        task_kind: target.task_kind,
        provider,
        space_id,
        local,
        effective,
        current_generation,
    })
}

fn analysis_batch_params_for_switch(
    parsed: &ParsedSwitch,
    task_kind: TaskKind,
) -> AnalysisBatchParams {
    AnalysisBatchParams {
        task_kind,
        asset_ids: parsed.asset_ids.clone(),
        asset_class: None,
        collection_id: None,
        retry_failed: Some(parsed.retry_failed),
    }
}

pub(crate) fn switch_preview(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        let conn = state.db.lock();
        let parsed = parse_switch_params(&conn, values)?;
        let paused = crate::jobs::derived::analysis_paused_conn(&conn)?;
        let mut target_results = Vec::with_capacity(parsed.targets.len());
        let mut summary = AnalysisSwitchSummary {
            targets: parsed.targets.len() as u64,
            eligible_assets: 0,
            pending_units: 0,
            reusable_units: 0,
            restricted_units: 0,
            estimated_calls: 0,
            estimated_cost_cents: 0,
            external_calls: 0,
            local_calls: 0,
        };
        for target in &parsed.targets {
            let ctx = resolve_switch_target(&conn, target)?;
            let policy = load_policy(&conn, ctx.task_kind)?;
            let batch_params = analysis_batch_params_for_switch(&parsed, ctx.task_kind);
            let selection = select_batch(
                &conn,
                &batch_params,
                paused,
                &policy,
                &ctx.effective,
                ctx.local,
            )?;
            let pending = selection.pending_units;
            let external_calls = if ctx.local { 0 } else { pending };
            let local_calls = if ctx.local { pending } else { 0 };
            summary.eligible_assets = summary
                .eligible_assets
                .saturating_add(selection.asset_ids.len() as u64);
            summary.pending_units = summary.pending_units.saturating_add(pending);
            summary.reusable_units = summary
                .reusable_units
                .saturating_add(selection.reusable_units);
            summary.restricted_units = summary
                .restricted_units
                .saturating_add(selection.restricted_units);
            summary.estimated_calls = summary.estimated_calls.saturating_add(pending);
            summary.estimated_cost_cents = summary
                .estimated_cost_cents
                .saturating_add(selection.estimated_cost_cents);
            summary.external_calls = summary.external_calls.saturating_add(external_calls);
            summary.local_calls = summary.local_calls.saturating_add(local_calls);
            target_results.push(AnalysisSwitchTargetPreview {
                task_kind: ctx.task_kind,
                provider_id: ctx.provider.provider_id.clone(),
                model: ctx.provider.model.clone(),
                model_version: ctx.provider.version.clone(),
                space_id: ctx.space_id.clone(),
                current_generation: ctx.current_generation,
                eligible_assets: selection.asset_ids.len() as u64,
                pending_units: pending,
                reusable_units: selection.reusable_units,
                restricted_units: selection.restricted_units,
                estimated_calls: pending,
                estimated_cost_cents: selection.estimated_cost_cents,
                external_calls,
                local_calls,
                wait_reason: selection.wait_reason,
                excluded: selection.excluded,
            });
        }
        let result = AnalysisSwitchPreviewResult {
            targets: target_results,
            summary,
        };
        serde_json::to_value(result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(super) fn switch_payload_matches_target(
    payload: &Value,
    task_kind: TaskKind,
    provider_id: &str,
    model: &str,
    model_version: &str,
    space_id: &str,
) -> bool {
    if payload.get("switch").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    if payload.get("task_kind").and_then(Value::as_str) != Some(task_kind.as_str()) {
        return false;
    }
    let Some(targets) = payload.get("switch_targets").and_then(Value::as_array) else {
        return false;
    };
    targets.iter().any(|target| {
        target.get("task_kind").and_then(Value::as_str) == Some(task_kind.as_str())
            && target.get("provider_id").and_then(Value::as_str) == Some(provider_id)
            && target.get("model").and_then(Value::as_str) == Some(model)
            && target.get("model_version").and_then(Value::as_str) == Some(model_version)
            && target.get("space_id").and_then(Value::as_str) == Some(space_id)
    })
}

#[derive(Debug, Clone)]
pub(super) struct SwitchJobRecord {
    pub(super) job_id: String,
    pub(super) status: JobStatus,
    pub(super) completed: u32,
    pub(super) total: u32,
    pub(super) payload: Value,
}

pub(super) fn list_switch_jobs(conn: &Connection) -> Result<Vec<SwitchJobRecord>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "switch jobs prepare",
        conn.prepare(
            "SELECT job_id, status, progress_completed, progress_total, payload_json
             FROM jobs WHERE kind = 'analysis_batch'
             ORDER BY created_at DESC, rowid DESC",
        ),
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("switch jobs query", rows)?;
    drop(statement);
    let mut jobs = Vec::new();
    for (job_id, status_text, completed, total, payload_text) in rows {
        let Ok(payload) = serde_json::from_str::<Value>(&payload_text) else {
            continue;
        };
        if payload.get("switch").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(status) = crate::jobs::parse_status(&status_text) else {
            continue;
        };
        jobs.push(SwitchJobRecord {
            job_id,
            status,
            completed: completed.max(0) as u32,
            total: total.max(0) as u32,
            payload,
        });
    }
    Ok(jobs)
}

pub(super) fn find_switch_job(
    conn: &Connection,
    ctx: &SwitchTargetContext,
    only_active: bool,
) -> Result<Option<SwitchJobRecord>, ApiError> {
    for job in list_switch_jobs(conn)? {
        if only_active && !matches!(job.status, JobStatus::Queued | JobStatus::Running) {
            continue;
        }
        if switch_payload_matches_target(
            &job.payload,
            ctx.task_kind,
            &ctx.provider.provider_id,
            &ctx.provider.model,
            &ctx.provider.version,
            &ctx.space_id,
        ) {
            return Ok(Some(job));
        }
    }
    Ok(None)
}

fn find_covering_switch_job(
    conn: &Connection,
    ctx: &SwitchTargetContext,
    parsed: &ParsedSwitch,
    selection: &BatchSelection,
) -> Result<Option<AnalysisBatchSubmitResult>, ApiError> {
    for job in list_switch_jobs(conn)? {
        if !matches!(job.status, JobStatus::Queued | JobStatus::Running) {
            continue;
        }
        if !switch_payload_matches_target(
            &job.payload,
            ctx.task_kind,
            &ctx.provider.provider_id,
            &ctx.provider.model,
            &ctx.provider.version,
            &ctx.space_id,
        ) {
            continue;
        }
        let retry_matches = job
            .payload
            .get("retry_failed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            == parsed.retry_failed;
        if !retry_matches {
            continue;
        }
        if request_covered(&job.payload["asset_ids"], &selection.asset_ids)
            && job_covers_units(conn, &job.job_id, ctx.task_kind, &selection.candidates)?
            && let Some(raw) = job.payload.get("submit_result")
            && let Ok(submit) = serde_json::from_value::<AnalysisBatchSubmitResult>(raw.clone())
        {
            return Ok(Some(submit));
        }
    }
    Ok(None)
}

pub(crate) fn switch_submit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match switch_submit_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn switch_submit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.analysis.switch.submit";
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
    let parsed = parse_switch_params(&tx, values)?;
    let paused = crate::jobs::derived::analysis_paused_conn(&tx)?;
    let mut target_results = Vec::with_capacity(parsed.targets.len());
    let mut created_jobs = Vec::new();
    let mut audit_targets = Vec::new();
    let mut total_units = 0u64;
    let mut total_cost = 0u64;
    let mut total_reused = 0u64;
    for target in &parsed.targets {
        let ctx = resolve_switch_target(&tx, target)?;
        let policy = load_policy(&tx, ctx.task_kind)?;
        let batch_params = analysis_batch_params_for_switch(&parsed, ctx.task_kind);
        let selection = select_batch(
            &tx,
            &batch_params,
            paused,
            &policy,
            &ctx.effective,
            ctx.local,
        )?;
        if let Some(submit) = find_covering_switch_job(&tx, &ctx, &parsed, &selection)? {
            target_results.push(AnalysisSwitchTargetSubmit {
                task_kind: ctx.task_kind,
                provider_id: ctx.provider.provider_id.clone(),
                model: ctx.provider.model.clone(),
                model_version: ctx.provider.version.clone(),
                space_id: ctx.space_id.clone(),
                submit,
            });
            continue;
        }
        let unit_count = selection.pending_units + selection.restricted_units;
        let reused_count = selection.reusable_units;
        let job_id = crate::jobs::new_job_id();
        let submit_result = AnalysisBatchSubmitResult {
            job_id: job_id.clone(),
            task_kind: ctx.task_kind,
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
            let effective_spec = spec.clone();
            let unit_id: i64 = if let Some(retry_id) = candidate.retry_unit {
                let queued_before = queued_unit_for_scope(&tx, &effective_spec)?;
                if let Some(queued_id) = queued_before
                    && queued_id != retry_id
                {
                    merge_unit_into(&tx, queued_id, retry_id, &now_text)?;
                }
                crate::storage::db::map_db(
                    "switch pinned unit retry requeue",
                    tx.execute(
                        "UPDATE analysis_units
                         SET status = 'queued', trigger = 'manual', wait_reason = ?1,
                             error_json = NULL, job_id = ?2, input_digest = ?3,
                             provider_id = ?4, model = ?5, model_version = ?6,
                             provider_pinned = 1,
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
                            effective_spec.provider_id,
                            effective_spec.model,
                            effective_spec.model_version,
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
            if let Some(provider_id) = &spec.provider_id {
                item_payload.insert(
                    "provider_id".to_string(),
                    Value::String(provider_id.clone()),
                );
            }
            if let Some(model) = &spec.model {
                item_payload.insert("model".to_string(), Value::String(model.clone()));
            }
            job_items.push(JobItemInput {
                index: index as u32,
                payload: Value::Object(item_payload),
            });
        }
        let job_payload = json!({
            "task_kind": ctx.task_kind,
            "asset_ids": selection.asset_ids,
            "retry_failed": parsed.retry_failed,
            "reused_count": reused_count,
            "estimated_cost_cents": selection.estimated_cost_cents,
            "submit_result": submit_value,
            "switch": true,
            "switch_targets": [{
                "task_kind": ctx.task_kind,
                "provider_id": ctx.provider.provider_id,
                "model": ctx.provider.model,
                "model_version": ctx.provider.version,
                "space_id": ctx.space_id,
            }],
            "space_ids": [ctx.space_id],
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
        created_jobs.push(job_id.clone());
        audit_targets.push(json!({
            "task_kind": ctx.task_kind,
            "provider_id": ctx.provider.provider_id,
            "model": ctx.provider.model,
            "model_version": ctx.provider.version,
            "space_id": ctx.space_id,
            "job_id": job_id,
            "unit_count": unit_count,
            "reused_count": reused_count,
            "estimated_cost_cents": selection.estimated_cost_cents,
            "restricted_units": selection.restricted_units,
        }));
        total_units = total_units.saturating_add(unit_count);
        total_cost = total_cost.saturating_add(selection.estimated_cost_cents);
        total_reused = total_reused.saturating_add(reused_count);
        target_results.push(AnalysisSwitchTargetSubmit {
            task_kind: ctx.task_kind,
            provider_id: ctx.provider.provider_id.clone(),
            model: ctx.provider.model.clone(),
            model_version: ctx.provider.version.clone(),
            space_id: ctx.space_id.clone(),
            submit: submit_result,
        });
    }
    let result = AnalysisSwitchSubmitResult {
        targets: target_results,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if !created_jobs.is_empty() {
        let resource = format!("analysis_switch:{}", created_jobs.join(","));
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
                    "job_ids": created_jobs,
                    "targets": audit_targets,
                    "unit_count": total_units,
                    "reused_count": total_reused,
                    "estimated_cost_cents": total_cost,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    }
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
