//! Activating and rolling back an index generation switch (`admin.analysis.switch.activate|rollback`).

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    AnalysisProviderDeployment, AnalysisSwitchActivateParams, AnalysisSwitchRollbackParams,
    AnalysisSwitchRollbackResult, AnalysisSwitchTarget, ApiError, ErrorCode,
    IDEMPOTENCY_RETENTION_SECONDS, IndexSpaceCoverage, TaskKind,
};

use super::batch::active_asset_ids;
use super::index_head::{
    EffectiveProvider, ProviderState, load_index_head, resolve_effective_provider,
};
use super::policy::is_configurable_task;
use super::providers::{ProviderRow, validate_provider_id};
use super::settle::unit_outcome;
use super::switch::{find_switch_job, resolve_switch_target};
use super::units::{asset_unit_specs, load_active_asset_version, result_is_valid_identity};
use super::{ProviderIdentity, invalid, mark_analysis_dirty, unit_error, unit_error_json};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub(super) fn conflict_error(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

fn identity_provider_row(identity: &ProviderIdentity, task: TaskKind) -> ProviderRow {
    ProviderRow {
        provider_id: identity.0.clone(),
        endpoint: String::new(),
        model: identity.1.clone(),
        version: identity.2.clone(),
        capabilities: vec![task],
        cost_cents_per_call: 0,
        api_key_env: None,
        enabled: true,
        updated_at: String::new(),
        deployment: AnalysisProviderDeployment::External,
        local_capabilities: Vec::new(),
        shared_image_text_space: false,
    }
}

pub(super) fn space_coverage_for_identity(
    conn: &Connection,
    task: TaskKind,
    identity: &ProviderIdentity,
) -> Result<IndexSpaceCoverage, ApiError> {
    let provider_row = identity_provider_row(identity, task);
    let effective = EffectiveProvider {
        state: ProviderState::Ready,
        provider: Some(provider_row),
        head: None,
        pinned: false,
    };
    let mut total_active = 0u64;
    let mut applicable_assets = 0u64;
    let mut covered_assets = 0u64;
    let mut partial_assets = 0u64;
    for asset_id in active_asset_ids(conn, None)? {
        let Some(scope_asset) = load_active_asset_version(conn, &asset_id)? else {
            continue;
        };
        total_active += 1;
        let specs = asset_unit_specs(
            conn,
            task,
            &scope_asset.asset,
            &scope_asset.version,
            &effective,
        )?;
        if specs.is_empty() {
            continue;
        }
        applicable_assets += 1;
        let mut valid = 0u64;
        for spec in &specs {
            if result_is_valid_identity(conn, spec, identity)? {
                valid += 1;
            }
        }
        if valid == specs.len() as u64 {
            covered_assets += 1;
        } else if valid > 0 {
            partial_assets += 1;
        }
    }
    let pending_assets = applicable_assets
        .saturating_sub(covered_assets)
        .saturating_sub(partial_assets);
    Ok(IndexSpaceCoverage {
        total_active,
        applicable_assets,
        covered_assets,
        partial_assets,
        pending_assets,
    })
}

pub(super) fn count_assets_with_any_valid_spec(
    conn: &Connection,
    task: TaskKind,
    identity: &ProviderIdentity,
) -> Result<u64, ApiError> {
    let provider_row = identity_provider_row(identity, task);
    let effective = EffectiveProvider {
        state: ProviderState::Ready,
        provider: Some(provider_row),
        head: None,
        pinned: false,
    };
    let mut count = 0u64;
    for asset_id in active_asset_ids(conn, None)? {
        let Some(scope_asset) = load_active_asset_version(conn, &asset_id)? else {
            continue;
        };
        let specs = asset_unit_specs(
            conn,
            task,
            &scope_asset.asset,
            &scope_asset.version,
            &effective,
        )?;
        let mut any = false;
        for spec in &specs {
            if result_is_valid_identity(conn, spec, identity)? {
                any = true;
                break;
            }
        }
        if any {
            count += 1;
        }
    }
    Ok(count)
}

#[allow(clippy::type_complexity)]
fn skip_stale_pinned_units(
    conn: &Connection,
    task: TaskKind,
    active_identity: Option<&ProviderIdentity>,
    now_text: &str,
) -> Result<u64, ApiError> {
    let rows: Vec<(
        i64,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = {
        let mut statement = crate::storage::db::map_db(
            "stale pinned units prepare",
            conn.prepare(
                "SELECT unit_id, asset_id, version_id, frame_key, provider_id, model, model_version
                 FROM analysis_units
                 WHERE task_kind = ?1 AND status = 'queued' AND provider_pinned = 1
                 ORDER BY unit_id ASC",
            ),
        )?;
        let mapped = statement
            .query_map(params![task.as_str()], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("stale pinned units query", mapped)?
    };
    let error = unit_error("index_head_changed", "superseded by active index head");
    let error_json = unit_error_json(&error);
    let mut skipped = 0u64;
    for (unit_id, asset_id, version_id, frame_key, provider_id, model, model_version) in rows {
        let identity = (
            provider_id.clone().unwrap_or_default(),
            model.clone().unwrap_or_default(),
            model_version.clone().unwrap_or_default(),
        );
        if active_identity.is_some_and(|active| {
            active.0 == identity.0 && active.1 == identity.1 && active.2 == identity.2
        }) {
            continue;
        }
        let changed = crate::storage::db::map_db(
            "stale pinned unit skip",
            conn.execute(
                "UPDATE analysis_units
                 SET status = 'skipped', wait_reason = NULL, error_json = ?1,
                     finished_at = ?2, updated_at = ?2
                 WHERE unit_id = ?3 AND status = 'queued'",
                params![error_json, now_text, unit_id],
            ),
        )?;
        if changed == 0 {
            continue;
        }
        let outcome = unit_outcome(
            &asset_id,
            &version_id,
            &frame_key,
            Some(unit_id),
            "stale",
            None,
            Some(&error),
            provider_id.as_deref(),
            model.as_deref(),
        );
        crate::jobs::mark_items_for_unit(
            conn,
            unit_id.max(0) as u64,
            "failed",
            &outcome,
            now_text,
        )?;
        skipped += 1;
    }
    Ok(skipped)
}

pub(crate) fn switch_activate(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match switch_activate_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn switch_activate_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.analysis.switch.activate";
    crate::process::params::check_known_keys(
        values,
        &[
            "task_kind",
            "provider_id",
            "expected_generation",
            "allow_partial",
        ],
        "switch activate params",
    )?;
    let parsed: AnalysisSwitchActivateParams = crate::process::params::deserialize(values)?;
    if !is_configurable_task(parsed.task_kind) {
        return Err(invalid(
            "task_kind",
            "invalid_value",
            "task_kind must be semantic_analysis, text_embedding, visual_embedding, ocr or transcription",
        ));
    }
    if !matches!(
        parsed.task_kind,
        TaskKind::TextEmbedding | TaskKind::VisualEmbedding
    ) {
        return Err(invalid(
            "task_kind",
            "unsupported_task",
            "only text_embedding and visual_embedding tasks support index switch",
        ));
    }
    validate_provider_id(&parsed.provider_id)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let allow_partial = parsed.allow_partial.unwrap_or(false);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let target = AnalysisSwitchTarget {
        task_kind: parsed.task_kind,
        provider_id: parsed.provider_id.clone(),
    };
    let ctx = resolve_switch_target(&tx, &target)?;
    if !ctx.provider.enabled {
        return Err(conflict_error("provider_disabled", "provider is disabled")
            .with_detail("provider_id", ctx.provider.provider_id.clone()));
    }
    if !ctx.provider.supports(ctx.task_kind) {
        return Err(conflict_error(
            "provider_capability_missing",
            "provider lacks the target task capability",
        )
        .with_detail("provider_id", ctx.provider.provider_id.clone())
        .with_detail("task_kind", ctx.task_kind.as_str()));
    }
    let current_head = load_index_head(&tx, ctx.task_kind)?;
    if let Some(expected) = parsed.expected_generation {
        let current_generation = current_head.as_ref().map(|head| head.generation);
        if current_generation != Some(expected) {
            return Err(
                conflict_error("stale_generation", "expected_generation does not match")
                    .with_detail(
                        "current_generation",
                        current_generation.map(Value::from).unwrap_or(Value::Null),
                    ),
            );
        }
    }
    let identity: ProviderIdentity = (
        ctx.provider.provider_id.clone(),
        ctx.provider.model.clone(),
        ctx.provider.version.clone(),
    );
    if let Some(head) = &current_head
        && head.provider_id == ctx.provider.provider_id
        && head.model == ctx.provider.model
        && head.model_version == ctx.provider.version
        && head.space_id == ctx.space_id
    {
        let value = serde_json::to_value(head.view())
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
        return Ok(value);
    }
    let active_job = find_switch_job(&tx, &ctx, true)?;
    let coverage = space_coverage_for_identity(&tx, ctx.task_kind, &identity)?;
    if !allow_partial {
        let coverage_json = serde_json::to_value(&coverage)
            .map_err(|error| crate::storage::db::internal_error("coverage encode", error))?;
        if let Some(job) = &active_job {
            return Err(conflict_error(
                "switch_build_incomplete",
                "switch build job is still active",
            )
            .with_detail("job_id", job.job_id.clone())
            .with_detail("coverage", coverage_json));
        }
        if coverage.covered_assets < coverage.applicable_assets {
            return Err(conflict_error(
                "switch_build_incomplete",
                "target space coverage is incomplete",
            )
            .with_detail("coverage", coverage_json));
        }
    }
    let latest_job = match active_job {
        Some(job) => Some(job),
        None => find_switch_job(&tx, &ctx, false)?,
    };
    let switch_job_id = latest_job.map(|job| job.job_id);
    let next_generation = current_head
        .as_ref()
        .map(|head| head.generation.saturating_add(1))
        .unwrap_or(1);
    let (
        prev_provider_id,
        prev_model,
        prev_model_version,
        prev_generation,
        prev_space_id,
        prev_activated_at,
    ) = match &current_head {
        Some(head) => (
            Some(head.provider_id.clone()),
            Some(head.model.clone()),
            Some(head.model_version.clone()),
            Some(head.generation),
            Some(head.space_id.clone()),
            Some(head.activated_at.clone()),
        ),
        None => (None, None, None, None, None, None),
    };
    crate::storage::db::map_db(
        "analysis index head activate",
        tx.execute(
            "INSERT INTO analysis_index_heads(
                task_kind, provider_id, model, model_version, generation, space_id,
                switch_job_id, activated_at,
                prev_provider_id, prev_model, prev_model_version, prev_generation,
                prev_space_id, prev_activated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(task_kind) DO UPDATE SET
                provider_id = excluded.provider_id,
                model = excluded.model,
                model_version = excluded.model_version,
                generation = excluded.generation,
                space_id = excluded.space_id,
                switch_job_id = excluded.switch_job_id,
                activated_at = excluded.activated_at,
                prev_provider_id = excluded.prev_provider_id,
                prev_model = excluded.prev_model,
                prev_model_version = excluded.prev_model_version,
                prev_generation = excluded.prev_generation,
                prev_space_id = excluded.prev_space_id,
                prev_activated_at = excluded.prev_activated_at",
            params![
                ctx.task_kind.as_str(),
                ctx.provider.provider_id,
                ctx.provider.model,
                ctx.provider.version,
                next_generation as i64,
                ctx.space_id,
                switch_job_id,
                now_text,
                prev_provider_id,
                prev_model,
                prev_model_version,
                prev_generation.map(|generation| generation as i64),
                prev_space_id,
                prev_activated_at,
            ],
        ),
    )?;
    crate::storage::store::bump_index_generation(&tx)?;
    let event_detail = json!({
        "action": "activate",
        "task_kind": ctx.task_kind,
        "provider_id": ctx.provider.provider_id,
        "model": ctx.provider.model,
        "model_version": ctx.provider.version,
        "generation": next_generation,
        "previous_generation": current_head.as_ref().map(|head| head.generation),
        "space_id": ctx.space_id,
        "previous_space_id": current_head.as_ref().map(|head| head.space_id.clone()),
        "switch_job_id": switch_job_id,
        "allow_partial": allow_partial,
    });
    crate::storage::store::insert_event(
        &tx,
        "analysis.index_head_changed",
        &now_text,
        &event_detail,
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    let resource = format!("analysis:index_head:{}", ctx.task_kind.as_str());
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            event_detail,
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    skip_stale_pinned_units(&tx, ctx.task_kind, Some(&identity), &now_text)?;
    let head = load_index_head(&tx, ctx.task_kind)?
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "index head disappeared"))?;
    let value = serde_json::to_value(head.view())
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

pub(crate) fn switch_rollback(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match switch_rollback_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn switch_rollback_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.analysis.switch.rollback";
    crate::process::params::check_known_keys(
        values,
        &["task_kind", "expected_generation"],
        "switch rollback params",
    )?;
    let parsed: AnalysisSwitchRollbackParams = crate::process::params::deserialize(values)?;
    if !is_configurable_task(parsed.task_kind) {
        return Err(invalid(
            "task_kind",
            "invalid_value",
            "task_kind must be semantic_analysis, text_embedding, visual_embedding, ocr or transcription",
        ));
    }
    if !matches!(
        parsed.task_kind,
        TaskKind::TextEmbedding | TaskKind::VisualEmbedding
    ) {
        return Err(invalid(
            "task_kind",
            "unsupported_task",
            "only text_embedding and visual_embedding tasks support index switch",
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
    let Some(head) = load_index_head(&tx, parsed.task_kind)? else {
        return Err(conflict_error(
            "no_index_head",
            "no active index head to roll back",
        ));
    };
    if let Some(expected) = parsed.expected_generation
        && expected != head.generation
    {
        return Err(
            conflict_error("stale_generation", "expected_generation does not match")
                .with_detail("current_generation", Value::from(head.generation)),
        );
    }
    let old_active = head.active_target();
    let (result, restored_identity, event_detail) = if let Some(previous) = head.previous_target() {
        let next_generation = head.generation.saturating_add(1);
        let restored_identity = Some((
            previous.provider_id.clone(),
            previous.model.clone(),
            previous.model_version.clone(),
        ));
        crate::storage::db::map_db(
            "analysis index head rollback",
            tx.execute(
                "UPDATE analysis_index_heads
                 SET provider_id = ?1, model = ?2, model_version = ?3,
                     generation = ?4, space_id = ?5, switch_job_id = NULL,
                     activated_at = ?6,
                     prev_provider_id = ?7, prev_model = ?8, prev_model_version = ?9,
                     prev_generation = ?10, prev_space_id = ?11, prev_activated_at = ?12
                 WHERE task_kind = ?13",
                params![
                    previous.provider_id,
                    previous.model,
                    previous.model_version,
                    next_generation as i64,
                    previous.space_id,
                    now_text,
                    old_active.provider_id,
                    old_active.model,
                    old_active.model_version,
                    old_active.generation as i64,
                    old_active.space_id,
                    old_active.activated_at,
                    parsed.task_kind.as_str(),
                ],
            ),
        )?;
        let updated = load_index_head(&tx, parsed.task_kind)?
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "index head disappeared"))?;
        let detail = json!({
            "action": "rollback",
            "task_kind": parsed.task_kind,
            "provider_id": previous.provider_id,
            "model": previous.model,
            "model_version": previous.model_version,
            "generation": next_generation,
            "previous_generation": head.generation,
            "space_id": previous.space_id,
            "previous_space_id": old_active.space_id,
            "fallback_to_policy": false,
        });
        (
            AnalysisSwitchRollbackResult {
                task_kind: parsed.task_kind,
                head: Some(updated.view()),
                fallback_to_policy: false,
            },
            restored_identity,
            detail,
        )
    } else {
        crate::storage::db::map_db(
            "analysis index head remove",
            tx.execute(
                "DELETE FROM analysis_index_heads WHERE task_kind = ?1",
                params![parsed.task_kind.as_str()],
            ),
        )?;
        let policy_provider = resolve_effective_provider(&tx, parsed.task_kind)?;
        let restored_identity = policy_provider.provider().map(|row| {
            (
                row.provider_id.clone(),
                row.model.clone(),
                row.version.clone(),
            )
        });
        let detail = json!({
            "action": "rollback",
            "task_kind": parsed.task_kind,
            "provider_id": old_active.provider_id,
            "model": old_active.model,
            "model_version": old_active.model_version,
            "generation": Value::Null,
            "previous_generation": head.generation,
            "space_id": Value::Null,
            "previous_space_id": old_active.space_id,
            "fallback_to_policy": true,
        });
        (
            AnalysisSwitchRollbackResult {
                task_kind: parsed.task_kind,
                head: None,
                fallback_to_policy: true,
            },
            restored_identity,
            detail,
        )
    };
    crate::storage::store::bump_index_generation(&tx)?;
    crate::storage::store::insert_event(
        &tx,
        "analysis.index_head_changed",
        &now_text,
        &event_detail,
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    let resource = format!("analysis:index_head:{}", parsed.task_kind.as_str());
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            event_detail,
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    skip_stale_pinned_units(&tx, parsed.task_kind, restored_identity.as_ref(), &now_text)?;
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
