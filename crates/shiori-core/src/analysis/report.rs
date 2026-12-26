//! Usage and coverage reporting (`admin.analysis.usage|coverage`).

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Connection, params};
use serde_json::Value;
use shiori_api::{
    AnalysisCoverageParams, AnalysisCoverageResult, AnalysisTaskCoverage, AnalysisUsageEntry,
    AnalysisUsageParams, AnalysisUsageProviderSummary, AnalysisUsageResult, ApiError,
    CoverageFraction, ErrorCode, OcrPartialSequence, SemanticPartialSequence, SuggestionCoverage,
    TaskKind, VisualPartialSequence,
};

use super::batch::{collection_active_asset_ids, resolve_batch_scope};
use super::index_head::{ProviderState, resolve_effective_provider};
use super::invalid;
use super::policy::{
    local_date_and_minutes, parse_timezone_offset, parse_usage_task_kind, task_kind_order,
};
use super::providers::load_settings;
use super::semantic::{SemanticCoverageSummary, semantic_asset_coverage};
use super::unit_queue::unit_row_id;
use super::units::{asset_unit_specs, result_is_valid};
use crate::assets::AssetRow;
use crate::process::state::CoreState;
use crate::storage::time::now_epoch;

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
        crate::process::params::check_known_keys(values, &["day"], "usage params")?;
        let parsed: AnalysisUsageParams = crate::process::params::deserialize(values)?;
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
            let mut statement = crate::storage::db::map_db(
                "analysis usage prepare",
                conn.prepare(
                    "SELECT job_id, task_kind, asset_id, version_id, frame_key,
                            provider_id, model, model_version, cost_cents, status,
                            created_at, settled_at, failure_reason, external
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
                        row.get::<_, i64>(13)?,
                    ))
                })
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
            crate::storage::db::map_db("analysis usage query", mapped)?
        };
        let mut spent = 0u64;
        let mut reserved = 0u64;
        let mut external_calls = 0u64;
        let mut external_spent = 0u64;
        let mut local_calls = 0u64;
        let mut local_spent = 0u64;
        let mut provider_totals: BTreeMap<(String, String, String), AnalysisUsageProviderSummary> =
            BTreeMap::new();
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
            external_flag,
        ) in rows
        {
            let Some(task_kind) = parse_usage_task_kind(&task_kind_text) else {
                continue;
            };
            let cost = cost_cents.max(0) as u64;
            let external = external_flag != 0;
            let summary = provider_totals
                .entry((provider_id.clone(), model.clone(), model_version.clone()))
                .or_insert_with(|| AnalysisUsageProviderSummary {
                    provider_id: provider_id.clone(),
                    model: model.clone(),
                    model_version: model_version.clone(),
                    external_calls: 0,
                    local_calls: 0,
                    external_spent_cents: 0,
                    local_spent_cents: 0,
                    reserved_cents: 0,
                });
            match status.as_str() {
                "succeeded" | "failed" | "unknown" => {
                    spent = spent.saturating_add(cost);
                    if external {
                        external_calls = external_calls.saturating_add(1);
                        external_spent = external_spent.saturating_add(cost);
                        summary.external_calls = summary.external_calls.saturating_add(1);
                        summary.external_spent_cents =
                            summary.external_spent_cents.saturating_add(cost);
                    } else {
                        local_calls = local_calls.saturating_add(1);
                        local_spent = local_spent.saturating_add(cost);
                        summary.local_calls = summary.local_calls.saturating_add(1);
                        summary.local_spent_cents = summary.local_spent_cents.saturating_add(cost);
                    }
                }
                "reserved" => {
                    reserved = reserved.saturating_add(cost);
                    summary.reserved_cents = summary.reserved_cents.saturating_add(cost);
                }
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
                external,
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
            external_calls,
            external_spent_cents: external_spent,
            local_calls,
            local_spent_cents: local_spent,
            providers: provider_totals.into_values().collect(),
            entries,
        };
        serde_json::to_value(result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

// ---------------------------------------------------------------------------
// Coverage
// ---------------------------------------------------------------------------
pub(crate) fn coverage(
    state: &CoreState,
    auth: &crate::process::dispatch::AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(
            values,
            &["asset_ids", "collection_id"],
            "coverage params",
        )?;
        let parsed: AnalysisCoverageParams = crate::process::params::deserialize(values)?;
        let conn = state.db.lock();
        crate::process::dispatch::recheck_session(
            &conn,
            state.library_id(),
            auth.session().map(|session| session.session_id.as_str()),
        )?;
        let access = crate::access::AccessScope::load(&conn, auth)?;
        let result = compute_coverage(&conn, &parsed, &access)?;
        serde_json::to_value(result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(super) fn compute_coverage(
    conn: &Connection,
    parsed: &AnalysisCoverageParams,
    access: &crate::access::AccessScope,
) -> Result<AnalysisCoverageResult, ApiError> {
    let (mut scope, _excluded) = resolve_batch_scope(conn, parsed.asset_ids.as_deref())?;
    if let Some(collection_id) = &parsed.collection_id {
        if access.is_restricted() && !access.can_read_collection(collection_id) {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        let members: HashSet<String> = collection_active_asset_ids(conn, collection_id)?
            .into_iter()
            .collect();
        scope.retain(|scope_asset| members.contains(&scope_asset.asset.asset_id));
    }
    if access.is_restricted() {
        scope.retain(|scope_asset| {
            access.can_read_asset(
                &scope_asset.asset.asset_id,
                &scope_asset.asset.placement_path,
            )
        });
    }
    let field_readable = |asset: &AssetRow, field: &str| -> bool {
        access.is_unrestricted()
            || access.can_read_field(&asset.asset_id, &asset.placement_path, field)
    };
    let total_active = scope.len() as u64;
    let mut description_total = 0u64;
    let mut description_covered = 0u64;
    let mut tags_total = 0u64;
    let mut tags_covered = 0u64;
    for scope_asset in &scope {
        if field_readable(&scope_asset.asset, "description") {
            description_total += 1;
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
        }
        if field_readable(&scope_asset.asset, "tags") {
            tags_total += 1;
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
    }
    let semantic_total = scope
        .iter()
        .filter(|scope_asset| field_readable(&scope_asset.asset, "machine_suggestions"))
        .count() as u64;
    let semantic_provider = resolve_effective_provider(conn, TaskKind::SemanticAnalysis)?;
    let mut suggestions_covered = 0u64;
    let mut semantic_summaries: BTreeMap<String, SemanticCoverageSummary> = BTreeMap::new();
    if let Some(provider) = semantic_provider.provider() {
        for scope_asset in &scope {
            if !field_readable(&scope_asset.asset, "machine_suggestions") {
                continue;
            }
            if let Some(summary) = semantic_asset_coverage(
                conn,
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
        let provider = resolve_effective_provider(conn, task)?;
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
            if task == TaskKind::SemanticAnalysis
                && !field_readable(&scope_asset.asset, "machine_suggestions")
            {
                continue;
            }
            if task == TaskKind::Ocr && !field_readable(&scope_asset.asset, "ocr") {
                continue;
            }
            let specs = asset_unit_specs(
                conn,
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
            let semantic_summary_opt =
                if task == TaskKind::SemanticAnalysis && provider.state == ProviderState::Ready {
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
                            result_is_valid(conn, spec, provider_row)?
                        }
                        _ => false,
                    }
                };
                if valid {
                    processed += 1;
                }
                if let Some((_, status, wait_reason, _)) = unit_row_id(conn, spec)? {
                    units_total += 1;
                    match status.as_str() {
                        "queued" => {
                            units_queued += 1;
                            if let Some(reason) = wait_reason.filter(|reason| !reason.is_empty()) {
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
            total: description_total,
        },
        authoritative_tags: CoverageFraction {
            covered: tags_covered,
            total: tags_total,
        },
        machine_suggestions: SuggestionCoverage {
            assets_with_suggestions: suggestions_covered,
            total: semantic_total,
        },
        tasks,
        collection_id: parsed.collection_id.clone(),
        visual_partial_sequences,
        ocr_partial_sequences,
        semantic_partial_sequences,
    };
    Ok(result)
}
