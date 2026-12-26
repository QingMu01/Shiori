//! Background scheduler: prerequisites, reservation and dispatch of queued units.

use rusqlite::OptionalExtension;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{AnalysisSettings, AnalysisTrigger, ApiError, TaskKind};

use super::batch::resolve_batch_scope;
use super::call::analysis_call_worker;
use super::http::http_timeout;
use super::index_head::{ProviderState, effective_provider_locality, resolve_effective_provider};
use super::jobs::reconcile_jobs;
use super::policy::{
    PolicyRow, load_policy, local_date_and_minutes, parse_local_hhmm, parse_timezone_offset,
    task_kind_order,
};
use super::prepare::TranscriptionContext;
use super::providers::{ProviderRow, load_settings};
use super::semantic::{SemanticPlan, semantic_plan, semantic_segment_blocked};
use super::settle::unit_outcome;
use super::timed_units::parse_transcription_frame_key;
use super::unit_queue::{
    latest_unit_for_scope, matching_active_exact_excluding, matching_inflight_unit,
    merge_unit_into, queued_unit_for_scope_excluding, upsert_queued_for_spec,
};
use super::unit_snapshot::{
    UnitSnapshot, current_unit_digest, fail_pinned_provider_changed, load_unit_by_id,
    resolve_snapshot_provider,
};
use super::units::{UnitSpec, asset_unit_specs, result_is_valid};
use super::{mark_analysis_dirty, take_analysis_dirty, unit_error, unit_error_json};
use crate::assets::{self};
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub(super) fn schedule_allows(policy: &PolicyRow, local_minutes: u32) -> bool {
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
pub(super) fn reschedule_queued_units_tx(
    conn: &Connection,
    policy: &PolicyRow,
    local_minutes: u32,
    now_text: &str,
) -> Result<(), ApiError> {
    if policy.trigger == AnalysisTrigger::Scheduled {
        if schedule_allows(policy, local_minutes) {
            crate::storage::db::map_db(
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
            crate::storage::db::map_db(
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
        crate::storage::db::map_db(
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
    crate::storage::db::map_db(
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
    crate::storage::db::map_db(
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
    let provider = resolve_snapshot_provider(conn, unit)?;
    let local = match provider.provider() {
        Some(row) => row.is_local(unit.task_kind),
        None if unit.provider_pinned => false,
        None => effective_provider_locality(conn, unit.task_kind)?,
    };
    if derived_paused {
        return Ok(Some((Some("derived_paused".to_string()), provider.state)));
    }
    if !policy.enabled {
        return Ok(Some((Some("task_disabled".to_string()), provider.state)));
    }
    if unit.provider_pinned {
        // A pinned target reports its own missing/changed/disabled state before
        // authorization so default policies do not mask the target condition.
        match provider.state {
            ProviderState::Missing => {
                return Ok(Some((Some("provider_missing".to_string()), provider.state)));
            }
            ProviderState::Disabled | ProviderState::Mismatch => {
                return Ok(Some((
                    Some("provider_disabled".to_string()),
                    provider.state,
                )));
            }
            ProviderState::Ready => {}
        }
    }
    if !local && !policy.outbound_authorized {
        return Ok(Some((
            Some("outbound_not_authorized".to_string()),
            provider.state,
        )));
    }
    if !unit.provider_pinned {
        match provider.state {
            ProviderState::Missing => {
                return Ok(Some((Some("provider_missing".to_string()), provider.state)));
            }
            ProviderState::Disabled | ProviderState::Mismatch => {
                return Ok(Some((
                    Some("provider_disabled".to_string()),
                    provider.state,
                )));
            }
            ProviderState::Ready => {}
        }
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
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (_, local_minutes) = local_date_and_minutes(now, offset);
    let paused = crate::jobs::derived::analysis_paused_conn(&tx)?;
    let queued_ids: Vec<i64> = {
        let mut statement = crate::storage::db::map_db(
            "queued analysis units prepare",
            tx.prepare(
                "SELECT unit_id FROM analysis_units WHERE status = 'queued' ORDER BY unit_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, i64>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("queued analysis units", rows)?
    };
    for unit_id in queued_ids {
        let Some(unit) = load_unit_by_id(&tx, unit_id)? else {
            continue;
        };
        if unit.status != "queued" {
            continue;
        }
        let Some(asset) = assets::load_asset(&tx, &unit.asset_id)? else {
            crate::storage::db::map_db(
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
            crate::storage::db::map_db(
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
            crate::storage::db::map_db(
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
        let provider = resolve_snapshot_provider(&tx, &unit)?;
        if unit.provider_pinned && provider.state == ProviderState::Mismatch {
            fail_pinned_provider_changed(&tx, &unit, &now_text)?;
            continue;
        }
        if unit.provider_pinned && provider.state != ProviderState::Ready {
            let wait_reason =
                match prerequisite_wait_reason(&tx, &unit, &settings, paused, local_minutes)? {
                    Some((reason, _)) => reason,
                    None => Some("provider_missing".to_string()),
                };
            if unit.wait_reason != wait_reason {
                crate::storage::db::map_db(
                    "pinned queued unit wait refresh",
                    tx.execute(
                        "UPDATE analysis_units
                         SET wait_reason = ?1, updated_at = ?2
                         WHERE unit_id = ?3 AND status = 'queued'",
                        params![wait_reason, now_text, unit_id],
                    ),
                )?;
            }
            continue;
        }
        let digest = current_unit_digest(
            &tx,
            unit.task_kind,
            &asset,
            &version,
            &unit.frame_key,
            &provider,
        )?;
        let Some(digest) = digest else {
            crate::storage::db::map_db(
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
        let (provider_id, model, model_version) = if unit.provider_pinned {
            (
                unit.provider_id.clone(),
                unit.model.clone(),
                unit.model_version.clone(),
            )
        } else if provider.state == ProviderState::Ready && provider.provider().is_some() {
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
            provider_pinned: updated_unit.provider_pinned,
        };
        if let Some((other_id, _status)) =
            matching_active_exact_excluding(&tx, &candidate_spec, Some(unit_id))?
        {
            merge_unit_into(&tx, unit_id, other_id, &now_text)?;
            continue;
        }
        let merged_conflict = if let Some(conflict_id) =
            queued_unit_for_scope_excluding(&tx, &candidate_spec, Some(unit_id))?
        {
            merge_unit_into(&tx, unit_id, conflict_id, &now_text)?;
            Some(conflict_id)
        } else {
            None
        };
        let unit_id = merged_conflict.unwrap_or(unit_id);
        if provider.state == ProviderState::Ready
            && let Some(provider_row) = provider.provider()
            && result_is_valid(&tx, &candidate_spec, provider_row)?
        {
            crate::storage::db::map_db(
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
                Some(unit_id),
                "succeeded",
                None,
                None,
                provider_id.as_deref(),
                model.as_deref(),
            );
            crate::jobs::mark_items_for_unit(
                &tx,
                unit_id.max(0) as u64,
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
        if merged_conflict.is_some()
            || unit.input_digest != digest
            || unit.provider_id != provider_id
            || unit.model != model
            || unit.model_version != model_version
            || unit.wait_reason != wait_reason
        {
            crate::storage::db::map_db(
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn scheduled_scan(state: &CoreState) -> Result<(), ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (_, local_minutes) = local_date_and_minutes(now, offset);
    for task in task_kind_order() {
        let policy = load_policy(&tx, task)?;
        if policy.trigger != AnalysisTrigger::Scheduled
            || !policy.enabled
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
        if !provider_row.is_local(task) && !policy.outbound_authorized {
            continue;
        }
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

#[derive(Clone)]
pub(super) struct Reservation {
    pub(super) unit_id: i64,
    pub(super) entry_id: i64,
    pub(super) task_kind: TaskKind,
    pub(super) asset_id: String,
    pub(super) version_id: String,
    pub(super) frame_key: String,
    pub(super) input_digest: String,
    pub(super) job_id: Option<String>,
    pub(super) provider: ProviderRow,
    pub(super) provider_pinned: bool,
    /// True when the call leaves the machine (external deployment/capability).
    pub(super) external: bool,
    /// Parsed transcription segment range for `transcription` units.
    pub(super) transcription_context: Option<TranscriptionContext>,
}

pub(super) const QUEUED_SCAN_BATCH: i64 = 200;

fn queued_unit_ids_after(conn: &Connection, after_unit_id: i64) -> Result<Vec<i64>, ApiError> {
    let mut statement = crate::storage::db::map_db(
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
    crate::storage::db::map_db("queued units for dispatch", rows)
}

pub(super) fn try_reserve_next(state: &CoreState) -> Result<Option<Reservation>, ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let settings = load_settings(&tx)?;
    let offset = parse_timezone_offset(&settings.timezone)?;
    let (day, local_minutes) = local_date_and_minutes(now, offset);
    let paused = crate::jobs::derived::analysis_paused_conn(&tx)?;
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
                && let Some(cancelled) = crate::storage::db::map_db(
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
                .map_err(|error| {
                    crate::storage::db::internal_error("analysis cancel error encode", error)
                })?;
                crate::storage::db::map_db(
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
            let provider_state = resolve_snapshot_provider(&tx, &unit)?;
            if unit.provider_pinned && provider_state.state == ProviderState::Mismatch {
                fail_pinned_provider_changed(&tx, &unit, &now_text)?;
                continue;
            }
            let wait = prerequisite_wait_reason(&tx, &unit, &settings, paused, local_minutes)?;
            if let Some((reason, _)) = wait {
                crate::storage::db::map_db(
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
                crate::storage::db::map_db(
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
                crate::storage::db::map_db(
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
                crate::storage::db::map_db(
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
                crate::storage::db::map_db(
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
                provider_pinned: unit.provider_pinned,
            };
            if let Some((other_id, _status)) =
                matching_active_exact_excluding(&tx, &claim_spec, Some(unit_id))?
            {
                merge_unit_into(&tx, unit_id, other_id, &now_text)?;
                continue;
            }
            let claimed = crate::storage::db::map_db(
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
            let external = !provider.is_local(unit.task_kind);
            crate::storage::db::map_db(
                "analysis usage reserve",
                tx.execute(
                    "INSERT INTO analysis_usage(
                    day, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                    provider_id, model, model_version, input_digest, cost_cents,
                    status, created_at, settled_at, failure_reason, external
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                           'reserved', ?13, NULL, NULL, ?14)",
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
                        if external { 1i64 } else { 0i64 },
                    ],
                ),
            )?;
            let entry_id: i64 = crate::storage::db::map_db(
                "analysis usage entry id",
                tx.query_row("SELECT last_insert_rowid()", [], |row| row.get(0)),
            )?;
            let transcription_context = if unit.task_kind == TaskKind::Transcription {
                parse_transcription_frame_key(&unit.frame_key)
            } else {
                None
            };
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
                provider_pinned: unit.provider_pinned,
                external,
                transcription_context,
            });
            break 'scan;
        }
        if slots_full {
            break;
        }
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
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
    scheduled_in_window: [bool; 5],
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
        if !crate::jobs::worker::sleep_interruptible(Duration::from_millis(50), &state.shutdown) {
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
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    crate::storage::db::map_db(
        "reservation rollback usage",
        tx.execute(
            "UPDATE analysis_usage
             SET status = 'cancelled', settled_at = ?1, failure_reason = NULL
             WHERE entry_id = ?2 AND status = 'reserved'",
            params![now_text, reservation.entry_id],
        ),
    )?;
    crate::storage::db::map_db(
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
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
        if crate::process::fault::analysis_spawn_fail() {
            rollback_reservation(state, &reservation)?;
            log_analysis_error(
                "spawn",
                &crate::storage::db::internal_error(
                    "analysis call spawn",
                    "simulated spawn failure",
                ),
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
                log_analysis_error(
                    "spawn",
                    &crate::storage::db::internal_error("analysis call spawn", error),
                );
                break;
            }
        };
        handles.push(handle);
    }
    reconcile_jobs(state)?;
    Ok(())
}

pub(super) fn log_analysis_error(context: &str, error: &ApiError) {
    crate::process::log::error(
        "analysis_error",
        &[
            ("context", Value::String(context.to_string())),
            ("error_code", Value::String(error.code.as_str().to_string())),
            ("detail", Value::String(error.to_string())),
        ],
    );
}
