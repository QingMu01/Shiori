//! Frozen-sample comparison of two index generations (`admin.analysis.index.compare`).

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    AnalysisCompareDelta, AnalysisCompareMetrics, AnalysisCompareParams,
    AnalysisCompareQueryResult, AnalysisCompareSample, AnalysisCompareSelector,
    AnalysisCompareSpaceInfo, AnalysisHeadSelector, AnalysisIndexCompareResult, ApiError,
    ErrorCode, TaskKind,
};

use super::index_head::load_index_head;
use super::invalid;
use super::providers::{load_provider, space_id_for_provider, validate_provider_id};
use super::switch_apply::conflict_error;
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

struct ResolvedCompareSpace {
    info: AnalysisCompareSpaceInfo,
    space: crate::search::CompareSpaceOverride,
}

fn resolve_compare_selector(
    conn: &Connection,
    task: TaskKind,
    selector: &AnalysisCompareSelector,
    field: &str,
) -> Result<ResolvedCompareSpace, ApiError> {
    let provided = usize::from(selector.provider_id.is_some())
        + usize::from(selector.generation.is_some())
        + usize::from(selector.head.is_some());
    if provided != 1 {
        return Err(invalid(
            field,
            "invalid_selector",
            "selector must contain exactly one of provider_id, generation or head",
        ));
    }
    let head = load_index_head(conn, task)?;
    let selected = if let Some(provider_id) = &selector.provider_id {
        validate_provider_id(provider_id)?;
        let Some(provider) = load_provider(conn, provider_id)? else {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "provider_missing")
                .with_detail("provider_id", provider_id.clone()));
        };
        if !provider.supports(task) {
            return Err(conflict_error(
                "provider_capability_missing",
                "provider lacks the comparison task capability",
            )
            .with_detail("provider_id", provider_id.clone())
            .with_detail("task_kind", task.as_str()));
        }
        let space_id = space_id_for_provider(task, &provider);
        (
            (provider.provider_id, provider.model, provider.version),
            space_id,
            None,
        )
    } else if let Some(head_selector) = selector.head {
        let Some(head) = head.as_ref() else {
            return Err(conflict_error(
                "no_index_head",
                "no index head configured for task",
            ));
        };
        match head_selector {
            AnalysisHeadSelector::Active => (
                (
                    head.provider_id.clone(),
                    head.model.clone(),
                    head.model_version.clone(),
                ),
                head.space_id.clone(),
                Some(head.generation),
            ),
            AnalysisHeadSelector::Previous => {
                let Some(previous) = head.previous_target() else {
                    return Err(conflict_error(
                        "no_previous_head",
                        "index head has no previous generation",
                    ));
                };
                (
                    (previous.provider_id, previous.model, previous.model_version),
                    previous.space_id,
                    Some(previous.generation),
                )
            }
        }
    } else {
        let generation = selector.generation.unwrap_or(0);
        if generation == 0 {
            return Err(invalid(
                field,
                "out_of_range",
                "generation must be positive",
            ));
        }
        let Some(head) = head.as_ref() else {
            return Err(conflict_error(
                "no_index_head",
                "no index head configured for task",
            ));
        };
        if head.generation == generation {
            (
                (
                    head.provider_id.clone(),
                    head.model.clone(),
                    head.model_version.clone(),
                ),
                head.space_id.clone(),
                Some(head.generation),
            )
        } else if let Some(previous) = head.previous_target()
            && previous.generation == generation
        {
            (
                (previous.provider_id, previous.model, previous.model_version),
                previous.space_id,
                Some(previous.generation),
            )
        } else {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "generation_not_found")
                .with_detail("generation", generation));
        }
    };
    let (identity, space_id, generation) = selected;
    let info = AnalysisCompareSpaceInfo {
        provider_id: identity.0.clone(),
        model: identity.1.clone(),
        model_version: identity.2.clone(),
        space_id: space_id.clone(),
        generation,
    };
    let space = crate::search::CompareSpaceOverride {
        identity,
        space_id,
        head_generation: generation,
    };
    Ok(ResolvedCompareSpace { info, space })
}

fn validate_compare_params(parsed: &AnalysisCompareParams) -> Result<u32, ApiError> {
    if !matches!(
        parsed.task_kind,
        TaskKind::TextEmbedding | TaskKind::VisualEmbedding
    ) {
        return Err(invalid(
            "task_kind",
            "invalid_value",
            "index compare supports text_embedding or visual_embedding",
        ));
    }
    if parsed.samples.is_empty() || parsed.samples.len() > 100 {
        return Err(invalid(
            "samples",
            "out_of_range",
            "samples must contain 1-100 entries",
        ));
    }
    let k = parsed.limit.unwrap_or(10);
    if !(1..=50).contains(&k) {
        return Err(invalid(
            "limit",
            "out_of_range",
            "limit must be between 1 and 50",
        ));
    }
    for (index, sample) in parsed.samples.iter().enumerate() {
        if let Some(id) = &sample.id
            && (id.is_empty() || id.chars().count() > 128)
        {
            return Err(invalid(
                &format!("samples[{index}].id"),
                "invalid_value",
                "sample id must be 1-128 characters",
            ));
        }
        let filters_empty = serde_json::to_value(&sample.filters)
            .ok()
            .and_then(|value| value.as_object().cloned())
            .is_none_or(|object| object.is_empty());
        if sample.query.trim().is_empty() && filters_empty {
            return Err(invalid(
                &format!("samples[{index}].query"),
                "invalid_value",
                "sample query or filters are required",
            ));
        }
        let no_result = sample.no_result.unwrap_or(false);
        for (field, ids) in [
            ("expected_asset_ids", &sample.expected_asset_ids),
            ("must_exclude_asset_ids", &sample.must_exclude_asset_ids),
        ] {
            if let Some(ids) = ids {
                for id in ids {
                    if uuid::Uuid::parse_str(id).is_err() {
                        return Err(invalid(
                            &format!("samples[{index}].{field}"),
                            "invalid_value",
                            "asset IDs must be UUID strings",
                        ));
                    }
                }
            }
        }
        if no_result
            && sample
                .expected_asset_ids
                .as_ref()
                .is_some_and(|ids| !ids.is_empty())
        {
            return Err(invalid(
                &format!("samples[{index}].no_result"),
                "invalid_value",
                "no_result samples must not declare expected_asset_ids",
            ));
        }
    }
    Ok(k)
}

fn build_compare_query_result(
    sample: &AnalysisCompareSample,
    output: crate::search::CompareQueryOutput,
    k: u32,
) -> AnalysisCompareQueryResult {
    let result_ids: Vec<String> = output.asset_ids.into_iter().take(k as usize).collect();
    let expected_set: HashSet<&str> = sample
        .expected_asset_ids
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(String::as_str)
        .collect();
    let has_expected = !expected_set.is_empty();
    let (recall_at_k, mrr, ndcg_at_k) = if has_expected {
        let hits = result_ids
            .iter()
            .filter(|id| expected_set.contains(id.as_str()))
            .count();
        let recall = hits as f64 / expected_set.len() as f64;
        let rank = result_ids
            .iter()
            .position(|id| expected_set.contains(id.as_str()))
            .map(|position| position + 1);
        let reciprocal = rank.map(|rank| 1.0 / rank as f64).unwrap_or(0.0);
        let mut dcg = 0.0f64;
        for (index, id) in result_ids.iter().enumerate() {
            if expected_set.contains(id.as_str()) {
                dcg += 1.0 / ((index as f64) + 2.0).log2();
            }
        }
        let ideal_count = expected_set.len().min(k as usize);
        let mut idcg = 0.0f64;
        for index in 0..ideal_count {
            idcg += 1.0 / ((index as f64) + 2.0).log2();
        }
        let ndcg = if idcg > 0.0 {
            Some((dcg / idcg).clamp(0.0, 1.0))
        } else {
            None
        };
        (Some(recall), reciprocal, ndcg)
    } else {
        (None, 0.0, None)
    };
    let no_result = sample.no_result.unwrap_or(false);
    let no_result_correct = no_result.then_some(result_ids.is_empty());
    AnalysisCompareQueryResult {
        id: sample.id.clone(),
        query: sample.query.clone(),
        result_asset_ids: result_ids,
        recall_at_k,
        mrr,
        ndcg_at_k,
        no_result,
        no_result_correct,
        hard_constraint_violations: output.hard_constraint_violations,
        provider_calls: output.provider_calls,
        cost_cents: output.cost_cents,
        notes: output.notes,
    }
}

fn aggregate_compare_metrics(results: &[AnalysisCompareQueryResult]) -> AnalysisCompareMetrics {
    let queries = results.len() as u64;
    let recall_values: Vec<f64> = results
        .iter()
        .filter_map(|result| result.recall_at_k)
        .collect();
    let recall_at_k = if recall_values.is_empty() {
        None
    } else {
        Some(recall_values.iter().sum::<f64>() / recall_values.len() as f64)
    };
    let mrr = if recall_values.is_empty() {
        0.0
    } else {
        results.iter().map(|result| result.mrr).sum::<f64>() / recall_values.len() as f64
    };
    let ndcg_values: Vec<f64> = results
        .iter()
        .filter_map(|result| result.ndcg_at_k)
        .collect();
    let ndcg_at_k = if ndcg_values.is_empty() {
        None
    } else {
        Some(ndcg_values.iter().sum::<f64>() / ndcg_values.len() as f64)
    };
    let no_result_results: Vec<&AnalysisCompareQueryResult> =
        results.iter().filter(|result| result.no_result).collect();
    let no_result_accuracy = if no_result_results.is_empty() {
        1.0
    } else {
        let correct = no_result_results
            .iter()
            .filter(|result| result.no_result_correct == Some(true))
            .count();
        correct as f64 / no_result_results.len() as f64
    };
    AnalysisCompareMetrics {
        queries,
        recall_at_k,
        mrr,
        ndcg_at_k,
        no_result_accuracy,
        hard_constraint_violations: results
            .iter()
            .map(|result| result.hard_constraint_violations)
            .sum(),
        provider_calls: results.iter().map(|result| result.provider_calls).sum(),
        cost_cents: results.iter().map(|result| result.cost_cents).sum(),
        per_query: results.to_vec(),
    }
}

fn compare_delta(
    from: &AnalysisCompareMetrics,
    to: &AnalysisCompareMetrics,
) -> AnalysisCompareDelta {
    let recall_at_k = match (from.recall_at_k, to.recall_at_k) {
        (Some(from), Some(to)) => Some(to - from),
        _ => None,
    };
    let ndcg_at_k = match (from.ndcg_at_k, to.ndcg_at_k) {
        (Some(from), Some(to)) => Some(to - from),
        _ => None,
    };
    AnalysisCompareDelta {
        recall_at_k,
        mrr: to.mrr - from.mrr,
        ndcg_at_k,
        no_result_accuracy: to.no_result_accuracy - from.no_result_accuracy,
        hard_constraint_violations: to.hard_constraint_violations as i64
            - from.hard_constraint_violations as i64,
        provider_calls: to.provider_calls as i64 - from.provider_calls as i64,
        cost_cents: to.cost_cents as i64 - from.cost_cents as i64,
    }
}

pub(crate) fn index_compare(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    const METHOD: &str = "admin.analysis.index.compare";
    let result = (|| -> Result<Value, ApiError> {
        crate::process::params::check_known_keys(
            values,
            &["task_kind", "from", "to", "samples", "limit"],
            "index compare params",
        )?;
        let parsed: AnalysisCompareParams = crate::process::params::deserialize(values)?;
        let k = validate_compare_params(&parsed)?;
        let (from_space, to_space) = {
            let conn = state.db.lock();
            (
                resolve_compare_selector(&conn, parsed.task_kind, &parsed.from, "from")?,
                resolve_compare_selector(&conn, parsed.task_kind, &parsed.to, "to")?,
            )
        };
        let samples_value = serde_json::to_value(&parsed.samples)
            .map_err(|error| crate::storage::db::internal_error("samples encode", error))?;
        let sample_hash = sha256_hex(crate::storage::store::canonical_json(&samples_value));
        let mut from_results = Vec::with_capacity(parsed.samples.len());
        let mut to_results = Vec::with_capacity(parsed.samples.len());
        for sample in &parsed.samples {
            let query = if sample.query.trim().is_empty() {
                None
            } else {
                Some(sample.query.as_str())
            };
            let must_exclude = sample.must_exclude_asset_ids.clone().unwrap_or_default();
            let from_output = crate::search::run_compare_query(
                state,
                parsed.task_kind,
                &from_space.space,
                query,
                &sample.filters,
                k,
                &must_exclude,
            )?;
            from_results.push(build_compare_query_result(sample, from_output, k));
            let to_output = crate::search::run_compare_query(
                state,
                parsed.task_kind,
                &to_space.space,
                query,
                &sample.filters,
                k,
                &must_exclude,
            )?;
            to_results.push(build_compare_query_result(sample, to_output, k));
        }
        let from_metrics = aggregate_compare_metrics(&from_results);
        let to_metrics = aggregate_compare_metrics(&to_results);
        let delta = compare_delta(&from_metrics, &to_metrics);
        let notes = vec![format!(
            "frozen-sample compare overrides the {} space only; the active index head is unchanged",
            parsed.task_kind.as_str()
        )];
        let result = AnalysisIndexCompareResult {
            task_kind: parsed.task_kind,
            from: from_space.info,
            to: to_space.info,
            sample_hash: sample_hash.clone(),
            k,
            from_metrics,
            to_metrics,
            delta,
            notes,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
        let now_text = now_rfc3339();
        let conn = state.db.lock();
        let detail = json!({
            "task_kind": parsed.task_kind,
            "sample_hash": sample_hash,
            "sample_count": parsed.samples.len(),
            "k": k,
            "from": {
                "provider_id": result.from.provider_id,
                "model": result.from.model,
                "model_version": result.from.model_version,
                "space_id": result.from.space_id,
                "generation": result.from.generation,
            },
            "to": {
                "provider_id": result.to.provider_id,
                "model": result.to.model,
                "model_version": result.to.model_version,
                "space_id": result.to.space_id,
                "generation": result.to.generation,
            },
            "from_metrics": {
                "recall_at_k": result.from_metrics.recall_at_k,
                "mrr": result.from_metrics.mrr,
                "ndcg_at_k": result.from_metrics.ndcg_at_k,
                "no_result_accuracy": result.from_metrics.no_result_accuracy,
                "hard_constraint_violations": result.from_metrics.hard_constraint_violations,
                "provider_calls": result.from_metrics.provider_calls,
                "cost_cents": result.from_metrics.cost_cents,
            },
            "to_metrics": {
                "recall_at_k": result.to_metrics.recall_at_k,
                "mrr": result.to_metrics.mrr,
                "ndcg_at_k": result.to_metrics.ndcg_at_k,
                "no_result_accuracy": result.to_metrics.no_result_accuracy,
                "hard_constraint_violations": result.to_metrics.hard_constraint_violations,
                "provider_calls": result.to_metrics.provider_calls,
                "cost_cents": result.to_metrics.cost_cents,
            },
        });
        crate::storage::store::insert_audit(
            &conn,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some("analysis:index_compare"),
                "ok",
                None,
                detail,
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        Ok(value)
    })();
    let audit_written = result.is_ok();
    (result, audit_written)
}
