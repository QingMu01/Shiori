//! Frozen-sample comparison query over a selected index space.

use std::collections::HashSet;

use shiori_api::{ApiError, ErrorCode, SearchFilters, SearchResult, SearchResultLevel, TaskKind};

use super::cursor::SearchCursor;
use super::filter_match::evaluate_filters;
use super::pipeline::search_snapshot;
use super::request::ParsedSearch;
use super::scoring::SearchCalls;
use super::snapshot::{
    CompareSpaceOverride, SnapshotOverrides, load_snapshot_with_overrides, snapshot_state_matches,
};
use crate::process::state::CoreState;

pub(crate) struct CompareQueryOutput {
    pub(crate) asset_ids: Vec<String>,
    pub(crate) provider_calls: u64,
    pub(crate) cost_cents: u64,
    pub(crate) notes: Vec<String>,
    pub(crate) hard_constraint_violations: u64,
}

/// Runs the normal retrieval pipeline with one embedding space overridden for
/// frozen-sample index comparison. The active index head is never modified.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_compare_query(
    state: &CoreState,
    task_kind: TaskKind,
    space: &CompareSpaceOverride,
    query: Option<&str>,
    filters: &SearchFilters,
    limit: u32,
    must_exclude: &[String],
) -> Result<CompareQueryOutput, ApiError> {
    let overrides = SnapshotOverrides {
        text: (task_kind == TaskKind::TextEmbedding).then_some(space.clone()),
        visual: (task_kind == TaskKind::VisualEmbedding).then_some(space.clone()),
    };
    let parsed = ParsedSearch {
        query: query.map(str::to_string),
        filters: filters.clone(),
        limit,
        cursor: None,
        preview: None,
        result_level: SearchResultLevel::Asset,
    };
    let mut calls = SearchCalls {
        session_id: None,
        ..Default::default()
    };
    for _ in 0..3 {
        let mut snapshot = {
            let conn = state.db.lock();
            load_snapshot_with_overrides(&conn, Some(&overrides))?
        };
        let result = search_snapshot(
            state,
            &parsed,
            &SearchCursor::default(),
            &mut snapshot,
            &mut calls,
        );
        let stable = {
            let conn = state.db.lock();
            snapshot_state_matches(&conn, &snapshot, Some(&overrides))?
        };
        if !stable {
            continue;
        }
        let value = result?;
        let result: SearchResult = serde_json::from_value(value)
            .map_err(|error| crate::storage::db::internal_error("compare decode", error))?;
        let must_exclude: HashSet<&str> = must_exclude.iter().map(String::as_str).collect();
        let mut asset_ids = Vec::with_capacity(result.items.len());
        let mut violations = 0u64;
        for card in &result.items {
            asset_ids.push(card.asset_id.clone());
            let forbidden = must_exclude.contains(card.asset_id.as_str());
            let filter_violation = match snapshot
                .candidates
                .iter()
                .find(|candidate| candidate.asset_id == card.asset_id)
            {
                Some(candidate) => {
                    !evaluate_filters(
                        candidate,
                        &result.interpretation.effective_filters,
                        &snapshot.normalizer,
                    )
                    .matched
                }
                None => true,
            };
            if forbidden || filter_violation {
                violations += 1;
            }
        }
        return Ok(CompareQueryOutput {
            asset_ids,
            provider_calls: calls.provider_calls,
            cost_cents: calls.cost_cents,
            notes: result.retrieval.notes,
            hard_constraint_violations: violations,
        });
    }
    Err(
        ApiError::new(ErrorCode::Conflict, "catalog changed during compare query")
            .with_detail("reason", "search_snapshot_changed"),
    )
}
