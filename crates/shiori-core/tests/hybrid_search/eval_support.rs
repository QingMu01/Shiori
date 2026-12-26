use super::corpus::*;
use super::provider_stub::*;
use super::support::*;
use super::*;

#[derive(Default, Debug, Clone)]
pub(crate) struct EvalBucket {
    pub(crate) queries: usize,
    pub(crate) recall_sum: f64,
    pub(crate) hit_sum: f64,
    pub(crate) mrr_sum: f64,
    pub(crate) ndcg_sum: f64,
    pub(crate) solved_empty: usize,
}

impl EvalBucket {
    pub(crate) fn finish(&self) -> (f64, f64, f64, f64) {
        if self.queries == 0 {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let n = self.queries as f64;
        (
            self.recall_sum / n,
            self.hit_sum / n,
            self.mrr_sum / n,
            self.ndcg_sum / n,
        )
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ExcludedHitDetail {
    pub(crate) query_id: String,
    pub(crate) key: String,
    pub(crate) position: usize,
    pub(crate) evidence: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct EvalQueryResult {
    pub(crate) id: String,
    pub(crate) keys: Vec<String>,
    pub(crate) latency_ms: f64,
    pub(crate) modes_used: Vec<String>,
}

#[derive(Default, Debug, Clone)]
pub(crate) struct EvalMetrics {
    pub(crate) label: &'static str,
    pub(crate) recall_at_5: f64,
    pub(crate) top5_hit_rate: f64,
    pub(crate) known_item_top5_hit_rate: f64,
    pub(crate) known_item_hits: usize,
    pub(crate) known_item_total: usize,
    pub(crate) exploratory_top5_usable_rate: f64,
    pub(crate) exploratory_usable: usize,
    pub(crate) exploratory_total: usize,
    pub(crate) solved_empty_results: usize,
    pub(crate) ranking_queries: usize,
    pub(crate) mrr: f64,
    pub(crate) ndcg_at_5: f64,
    pub(crate) no_result_correct: usize,
    pub(crate) no_result_total: usize,
    pub(crate) no_result_false_returns: usize,
    pub(crate) hard_constraint_violations: usize,
    pub(crate) excluded_top5_hits: usize,
    pub(crate) excluded_details: Vec<ExcludedHitDetail>,
    pub(crate) leakage: usize,
    pub(crate) schema_version: u32,
    pub(crate) index_generation: u64,
    pub(crate) coverage: Option<RetrievalCoverage>,
    pub(crate) mode_query_counts: std::collections::BTreeMap<String, usize>,
    pub(crate) buckets: std::collections::BTreeMap<String, EvalBucket>,
    pub(crate) queries: Vec<EvalQueryResult>,
    pub(crate) latencies_ms: Vec<f64>,
}

pub(crate) fn metadata_field_missing(metadata: &MetadataFields, field: &str) -> bool {
    match field {
        "title" => metadata
            .title
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "summary" => metadata
            .summary
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "description" => metadata
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "category" => metadata
            .category
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "series" => metadata
            .series
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "notes" => metadata
            .notes
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "applicable_scenes" => metadata
            .applicable_scenes
            .iter()
            .all(|value| value.trim().is_empty()),
        "avoid_scenes" => metadata
            .avoid_scenes
            .iter()
            .all(|value| value.trim().is_empty()),
        "tags" => metadata.tags.iter().all(|value| value.trim().is_empty()),
        _ => true,
    }
}

pub(crate) fn card_matches_filters(
    card: &SearchCard,
    filters: &SearchFilters,
    metadata: &MetadataFields,
) -> bool {
    let facts = &card.facts;
    if let Some(expected) = filters.asset_class
        && card.asset_class != expected
    {
        return false;
    }
    if let Some(expected) = filters.width
        && facts.source_width != expected
    {
        return false;
    }
    if let Some(expected) = filters.height
        && facts.source_height != expected
    {
        return false;
    }
    if let Some(cell) = filters.cell_size
        && (facts.cell_width != Some(cell.width) || facts.cell_height != Some(cell.height))
    {
        return false;
    }
    if let Some(expected) = filters.transparent
        && (facts.transparent_pixel_count > 0) != expected
    {
        return false;
    }
    if let Some(expected) = filters.has_alpha_channel
        && facts.has_alpha_channel != expected
    {
        return false;
    }
    if let Some(expected) = filters.frame_structure_mode
        && facts.frame_structure_mode != expected
    {
        return false;
    }
    if let Some(expected) = filters.slot_count
        && facts.slot_count != expected
    {
        return false;
    }
    if let Some(expected) = filters.playback_frame_count
        && facts.playback_frame_count != Some(expected)
    {
        return false;
    }
    if let Some(expected) = filters.fps
        && facts.fps != Some(expected)
    {
        return false;
    }
    if let Some(expected) = filters.loop_play
        && facts.loop_play != Some(expected)
    {
        return false;
    }
    if let Some(fields) = &filters.missing_fields {
        for field in fields {
            if !metadata_field_missing(metadata, field) {
                return false;
            }
        }
    }
    if let Some(tags) = &filters.tags {
        let present: Vec<&str> = metadata.tags.iter().map(|tag| tag.trim()).collect();
        for tag in tags {
            if !present.contains(&tag.trim()) {
                return false;
            }
        }
    }
    true
}

pub(crate) fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

pub(crate) fn percentile_ms(sorted: &[f64], percentile: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    // Nearest-rank percentile: ceil(p * n), clamped to 1..=n.
    let rank = (percentile * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

pub(crate) fn latency_percentiles(latencies: &[f64]) -> (f64, f64) {
    let mut sorted = latencies.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    (percentile_ms(&sorted, 0.50), percentile_ms(&sorted, 0.95))
}

pub(crate) fn format_reason_evidence(reasons: &[HitReason]) -> Vec<String> {
    reasons
        .iter()
        .map(|reason| {
            format!(
                "{}:{}={}",
                reason.kind.as_str(),
                reason.field,
                reason.detail
            )
        })
        .collect()
}

pub(crate) fn facet_count(facets: &FacetsListResult, field: &str, value: &str) -> u64 {
    facets
        .fields
        .iter()
        .find(|candidate| candidate.name == field)
        .and_then(|candidate| {
            candidate
                .values
                .iter()
                .find(|item| item.value == value)
                .map(|item| item.count)
        })
        .unwrap_or(0)
}

pub(crate) fn eval_card_keys(
    result: &SearchResult,
    key_by_asset: &HashMap<String, String>,
) -> Vec<String> {
    let frame_level =
        result.items.first().and_then(|card| card.result_level) == Some(SearchResultLevel::Frame);
    result
        .items
        .iter()
        .filter_map(|card| {
            let key = key_by_asset.get(&card.asset_id)?;
            Some(if frame_level {
                format!("{key}#{}", card.frame_key.as_deref().unwrap_or(""))
            } else {
                key.clone()
            })
        })
        .collect()
}

pub(crate) fn evaluate_queries(
    client: &mut ApiClient,
    label: &'static str,
    queries: &[Value],
    specs: &[CorpusAsset],
    assets: &HashMap<String, ImportedAsset>,
    current_versions: &HashMap<String, String>,
) -> EvalMetrics {
    let key_by_asset: HashMap<String, String> = assets
        .iter()
        .map(|(key, asset)| (asset.asset_id.clone(), key.clone()))
        .collect();
    let metadata_by_asset: HashMap<String, MetadataFields> = assets
        .values()
        .map(|asset| (asset.asset_id.clone(), asset.metadata.clone()))
        .collect();
    let server_info = client.server_info().expect("evaluation server.info");
    let mut metrics = EvalMetrics {
        label,
        schema_version: server_info.library_schema_version,
        ..EvalMetrics::default()
    };
    let mut recall_sum = 0.0f64;
    let mut hit_sum = 0.0f64;
    let mut mrr_sum = 0.0f64;
    let mut ndcg_sum = 0.0f64;
    let mut ranking_queries = 0usize;
    for query in queries {
        let id = query["id"].as_str().unwrap_or("");
        let text = query["query"].as_str().unwrap_or("");
        let filters: SearchFilters = query
            .get("filters")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        let result_level = match query["result_level"].as_str() {
            Some("frame") => Some(SearchResultLevel::Frame),
            _ => Some(SearchResultLevel::Asset),
        };
        let expect_empty = query["expect_empty"].as_bool().unwrap_or(false);
        let category = query["category"].as_str().unwrap_or("other");
        let language = query["language"].as_str().unwrap_or("other");
        let acceptable: Vec<String> = query["acceptable"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let excluded: Vec<String> = query["excluded"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let started = Instant::now();
        let result = search_with(
            client,
            Some(text),
            filters.clone(),
            Some(10),
            None,
            result_level,
        )
        .unwrap_or_else(|error| panic!("eval query {id} failed: {error}"));
        let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
        metrics.latencies_ms.push(latency_ms);
        metrics.index_generation = metrics.index_generation.max(result.index_generation);
        metrics.coverage = Some(result.retrieval.coverage.clone());
        let modes_used: Vec<String> = result
            .retrieval
            .modes_used
            .iter()
            .map(|mode| mode.as_str().to_string())
            .collect();
        for mode in &modes_used {
            *metrics.mode_query_counts.entry(mode.clone()).or_insert(0) += 1;
        }
        for card in &result.items {
            if card.asset_class == AssetClass::StaticImage {
                assert!(
                    card.reasons.iter().all(|reason| reason.field != "stage"),
                    "static image got a playback stage for {id}: {:?}",
                    card.reasons
                );
            }
            let metadata = metadata_by_asset
                .get(&card.asset_id)
                .unwrap_or(&assets["n_gray_up_bottom"].metadata);
            if !card_matches_filters(card, &result.interpretation.effective_filters, metadata) {
                metrics.hard_constraint_violations += 1;
            }
            let active = current_versions
                .get(&card.asset_id)
                .is_some_and(|version| version == &card.version_id)
                && key_by_asset.contains_key(&card.asset_id);
            if !active {
                metrics.leakage += 1;
            }
        }
        let keys = eval_card_keys(&result, &key_by_asset);
        if id == "exact_zh_title" {
            assert_eq!(
                keys.first(),
                acceptable.first(),
                "exact title ranking in {label}"
            );
        }
        metrics.queries.push(EvalQueryResult {
            id: id.to_string(),
            keys: keys.clone(),
            latency_ms,
            modes_used: modes_used.clone(),
        });
        if std::env::var_os("SHIORI_EVAL_VERBOSE").is_some() {
            for (key, card) in keys.iter().zip(&result.items) {
                println!(
                    "eval_evidence {label} {id} {key} {}",
                    format_reason_evidence(&card.reasons).join(" | ")
                );
            }
            println!(
                "eval_verbose {} {} top={:?} acceptable={:?} latency_ms={:.3} modes={:?}",
                label,
                id,
                keys.iter().take(10).collect::<Vec<_>>(),
                acceptable,
                latency_ms,
                modes_used
            );
        }
        if expect_empty {
            metrics.no_result_total += 1;
            if result.items.is_empty() {
                metrics.no_result_correct += 1;
            } else {
                metrics.no_result_false_returns += result.items.len();
            }
            continue;
        }
        if acceptable.is_empty() {
            continue;
        }
        ranking_queries += 1;
        if result.items.is_empty() {
            metrics.solved_empty_results += 1;
        }
        let top5: Vec<&String> = keys.iter().take(5).collect();
        let relevant_top5 = top5
            .iter()
            .filter(|key| acceptable.iter().any(|item| item.as_str() == key.as_str()))
            .count();
        let recall = relevant_top5 as f64 / acceptable.len() as f64;
        let hit = if relevant_top5 > 0 { 1.0 } else { 0.0 };
        if matches!(category, "exact" | "alias") {
            metrics.known_item_total += 1;
            if relevant_top5 > 0 {
                metrics.known_item_hits += 1;
            }
        }
        if category == "exploratory" {
            metrics.exploratory_total += 1;
            if relevant_top5 > 0 {
                metrics.exploratory_usable += 1;
            }
        }
        let mrr = keys
            .iter()
            .position(|key| acceptable.iter().any(|item| item.as_str() == key.as_str()))
            .map(|position| 1.0 / (position as f64 + 1.0))
            .unwrap_or(0.0);
        let mut dcg = 0.0f64;
        for (index, key) in top5.iter().enumerate() {
            if acceptable.iter().any(|item| item.as_str() == key.as_str()) {
                dcg += 1.0 / ((index as f64 + 2.0).log2());
            }
        }
        let ideal_count = acceptable.len().min(5);
        let mut idcg = 0.0f64;
        for index in 0..ideal_count {
            idcg += 1.0 / ((index as f64 + 2.0).log2());
        }
        let ndcg = if idcg > 0.0 { dcg / idcg } else { 0.0 };
        recall_sum += recall;
        hit_sum += hit;
        mrr_sum += mrr;
        ndcg_sum += ndcg;
        let group = match category {
            "exact" | "alias" => "named",
            "multi_constraint" => "mixed",
            "exploratory" => "undescribed",
            "frame" if filters.missing_fields.is_some() => "undescribed_frame",
            _ => "other",
        };
        let level = if result_level == Some(SearchResultLevel::Frame) {
            "frame"
        } else {
            "asset"
        };
        for bucket_key in [
            format!("category:{category}"),
            format!("language:{language}"),
            format!("group:{group}"),
            format!("level:{level}"),
        ] {
            let bucket = metrics.buckets.entry(bucket_key).or_default();
            bucket.queries += 1;
            bucket.recall_sum += recall;
            bucket.hit_sum += hit;
            bucket.mrr_sum += mrr;
            bucket.ndcg_sum += ndcg;
            if result.items.is_empty() {
                bucket.solved_empty += 1;
            }
        }
        for (index, key) in keys.iter().take(5).enumerate() {
            if excluded.iter().any(|item| item.as_str() == key.as_str()) {
                metrics.excluded_top5_hits += 1;
                let evidence = result
                    .items
                    .get(index)
                    .map(|card| format_reason_evidence(&card.reasons))
                    .unwrap_or_default();
                metrics.excluded_details.push(ExcludedHitDetail {
                    query_id: id.to_string(),
                    key: key.clone(),
                    position: index + 1,
                    evidence,
                });
            }
        }
    }
    metrics.ranking_queries = ranking_queries;
    if ranking_queries > 0 {
        metrics.recall_at_5 = recall_sum / ranking_queries as f64;
        metrics.top5_hit_rate = hit_sum / ranking_queries as f64;
        metrics.mrr = mrr_sum / ranking_queries as f64;
        metrics.ndcg_at_5 = ndcg_sum / ranking_queries as f64;
    }
    if metrics.known_item_total > 0 {
        metrics.known_item_top5_hit_rate =
            metrics.known_item_hits as f64 / metrics.known_item_total as f64;
    }
    if metrics.exploratory_total > 0 {
        metrics.exploratory_top5_usable_rate =
            metrics.exploratory_usable as f64 / metrics.exploratory_total as f64;
    }
    let _ = specs;
    metrics
}

impl EvalMetrics {
    pub(crate) fn no_result_accuracy(&self) -> f64 {
        if self.no_result_total == 0 {
            1.0
        } else {
            self.no_result_correct as f64 / self.no_result_total as f64
        }
    }
}

// Evaluation compares five stages with fixed metric inputs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn report_and_assert_evaluation(
    server: &StubServer,
    baseline: &EvalMetrics,
    text_vector: &EvalMetrics,
    text_visual: &EvalMetrics,
    hybrid: &EvalMetrics,
    multimodal: &EvalMetrics,
    freshness_leakage: usize,
    evaluation_query_calls: usize,
    generation_before_pause: u64,
    generation_after_resume: u64,
) {
    println!(
        "retrieval_eval freshness_checks index_pause=replace,trash,facets,preview_refs,preview_read,content_read,cursor,card_numbering,set_tier,revoke,resume generation_before={generation_before_pause} generation_after={generation_after_resume} leakage={freshness_leakage}"
    );
    for metrics in [baseline, text_vector, text_visual, hybrid, multimodal] {
        let (p50_ms, p95_ms) = latency_percentiles(&metrics.latencies_ms);
        let coverage = metrics.coverage.as_ref().expect("evaluation coverage");
        println!(
            "retrieval_eval {}: recall@5={:.3} top5_hit_rate={:.3} known_item_top5={}/{} ({:.3}) exploratory_top5={}/{} ({:.3}) mrr={:.3} ndcg@5={:.3} solved_empty={}/{} (rate={:.3}) no_result={}/{} no_result_false_returns={} no_result_accuracy={:.3} hard_violations={} excluded_top5={} leakage={} schema={} index_generation={} active={} lexical={} text_vec={} visual_vec={} p50_ms={:.3} p95_ms={:.3} modes={:?}",
            metrics.label,
            metrics.recall_at_5,
            metrics.top5_hit_rate,
            metrics.known_item_hits,
            metrics.known_item_total,
            metrics.known_item_top5_hit_rate,
            metrics.exploratory_usable,
            metrics.exploratory_total,
            metrics.exploratory_top5_usable_rate,
            metrics.mrr,
            metrics.ndcg_at_5,
            metrics.solved_empty_results,
            metrics.ranking_queries,
            if metrics.ranking_queries == 0 {
                0.0
            } else {
                metrics.solved_empty_results as f64 / metrics.ranking_queries as f64
            },
            metrics.no_result_correct,
            metrics.no_result_total,
            metrics.no_result_false_returns,
            metrics.no_result_accuracy(),
            metrics.hard_constraint_violations,
            metrics.excluded_top5_hits,
            if metrics.label == "hybrid_rerank" {
                metrics.leakage + freshness_leakage
            } else {
                metrics.leakage
            },
            metrics.schema_version,
            metrics.index_generation,
            coverage.total_active,
            coverage.lexical_indexed,
            coverage.text_vector_indexed,
            coverage.visual_vector_indexed,
            p50_ms,
            p95_ms,
            metrics.mode_query_counts,
        );
        for hit in &metrics.excluded_details {
            println!(
                "retrieval_eval excluded {} query={} position={} key={} evidence={}",
                metrics.label,
                hit.query_id,
                hit.position,
                hit.key,
                hit.evidence.join(" | ")
            );
        }
        for (key, bucket) in &metrics.buckets {
            let (recall, hit, mrr, ndcg) = bucket.finish();
            println!(
                "  {} {} n={} recall@5={:.3} top5_hit_rate={:.3} mrr={:.3} ndcg@5={:.3} solved_empty={}",
                metrics.label, key, bucket.queries, recall, hit, mrr, ndcg, bucket.solved_empty
            );
        }
        if std::env::var_os("SHIORI_EVAL_VERBOSE").is_some() {
            for query in &metrics.queries {
                println!(
                    "retrieval_eval query {} id={} latency_ms={:.3} modes={:?} keys={:?}",
                    metrics.label, query.id, query.latency_ms, query.modes_used, query.keys
                );
            }
        }
    }
    let total_query_calls = server.calls_with_task("query_embedding");
    assert_eq!(
        total_query_calls,
        evaluation_query_calls + 8,
        "freshness probes add four text and four visual query embeddings"
    );
    println!(
        "retrieval_eval query_embedding_calls={total_query_calls} freshness_leakage={freshness_leakage}"
    );

    assert_eq!(baseline.hard_constraint_violations, 0);
    assert_eq!(text_vector.hard_constraint_violations, 0);
    assert_eq!(text_visual.hard_constraint_violations, 0);
    assert_eq!(hybrid.hard_constraint_violations, 0);
    assert_eq!(baseline.leakage, 0);
    assert_eq!(text_vector.leakage, 0);
    assert_eq!(text_visual.leakage, 0);
    assert_eq!(hybrid.leakage, 0);
    assert_eq!(freshness_leakage, 0);
    assert_eq!(hybrid.no_result_total, 1);
    assert_eq!(baseline.no_result_total, 1);
    assert_eq!(
        hybrid.no_result_correct, hybrid.no_result_total,
        "no-result queries must return no candidates"
    );
    assert_eq!(
        baseline.no_result_correct, baseline.no_result_total,
        "baseline no-result queries must return no candidates"
    );
    for metrics in [baseline, text_vector, text_visual, hybrid, multimodal] {
        assert_eq!(metrics.no_result_false_returns, 0);
        assert_eq!(metrics.hard_constraint_violations, 0);
        assert_eq!(metrics.leakage, 0);
        assert_eq!(
            metrics.schema_version,
            shiori_core::storage::db::CURRENT_SCHEMA_VERSION
        );
        assert_eq!(metrics.coverage.as_ref().unwrap().total_active, 12);
    }
    assert_eq!(baseline.known_item_top5_hit_rate, 1.0);
    assert_eq!(baseline.exploratory_top5_usable_rate, 0.0);
    assert_eq!(text_vector.known_item_top5_hit_rate, 1.0);
    assert_eq!(text_vector.exploratory_top5_usable_rate, 0.0);
    assert_eq!(text_visual.known_item_top5_hit_rate, 1.0);
    assert_eq!(text_visual.exploratory_top5_usable_rate, 1.0);
    assert_eq!(hybrid.known_item_top5_hit_rate, 1.0);
    assert_eq!(hybrid.exploratory_top5_usable_rate, 1.0);
    assert_eq!(baseline.solved_empty_results, 5);
    assert_eq!(text_vector.solved_empty_results, 5);
    assert_eq!(text_visual.solved_empty_results, 0);
    assert_eq!(hybrid.solved_empty_results, 0);
    assert_eq!(baseline.excluded_top5_hits, 0);
    assert_eq!(text_vector.excluded_top5_hits, 0);
    assert_eq!(text_visual.excluded_top5_hits, 9);
    assert_eq!(hybrid.excluded_top5_hits, 9);
    assert_eq!(round3(baseline.recall_at_5), 0.487);
    assert_eq!(round3(baseline.top5_hit_rate), 0.615);
    assert_eq!(round3(baseline.mrr), 0.615);
    assert_eq!(round3(baseline.ndcg_at_5), 0.515);
    assert_eq!(round3(text_vector.recall_at_5), 0.487);
    assert_eq!(round3(text_vector.top5_hit_rate), 0.615);
    assert_eq!(round3(text_vector.mrr), 0.615);
    assert_eq!(round3(text_vector.ndcg_at_5), 0.515);
    assert_eq!(round3(text_visual.recall_at_5), 1.000);
    assert_eq!(round3(text_visual.top5_hit_rate), 1.000);
    assert!(
        text_visual.mrr >= 0.95,
        "text_visual mrr below threshold: {}",
        text_visual.mrr
    );
    assert!(
        text_visual.ndcg_at_5 >= 0.95,
        "text_visual ndcg below threshold: {}",
        text_visual.ndcg_at_5
    );
    assert_eq!(baseline.mode_query_counts.get("rerank"), Some(&3));
    assert_eq!(text_vector.mode_query_counts.get("text_vector"), Some(&6));
    assert_eq!(
        text_visual.mode_query_counts.get("visual_vector"),
        Some(&11)
    );
    assert_eq!(text_visual.mode_query_counts.get("rerank"), Some(&11));
    assert_eq!(hybrid.mode_query_counts.get("rerank"), Some(&11));
    assert_eq!(round3(hybrid.recall_at_5), 1.000);
    assert_eq!(round3(hybrid.top5_hit_rate), 1.000);
    assert!(
        hybrid.mrr >= 0.95,
        "hybrid mrr below threshold: {}",
        hybrid.mrr
    );
    assert!(
        hybrid.ndcg_at_5 >= 0.95,
        "hybrid ndcg below threshold: {}",
        hybrid.ndcg_at_5
    );
    assert!(
        hybrid.recall_at_5 > baseline.recall_at_5,
        "hybrid recall must improve over lexical baseline"
    );
    assert!(
        hybrid.recall_at_5 >= 0.85,
        "hybrid recall@5 below threshold: {}",
        hybrid.recall_at_5
    );
    assert!(hybrid.mrr > baseline.mrr);
    assert!(hybrid.ndcg_at_5 > baseline.ndcg_at_5);
    assert_eq!(evaluation_query_calls, 91);
    assert_eq!(total_query_calls, 99);
}
