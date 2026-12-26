use super::corpus::*;
use super::eval_fixtures::*;
use super::eval_freshness::*;
use super::eval_support::*;
use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
fn retrieval_evaluation_baseline_vs_hybrid() {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/eval_queries.json")).expect("eval fixture");
    let queries = fixture["queries"].as_array().expect("queries").clone();
    assert_eq!(
        queries.len(),
        14,
        "fixture has 13 ranking + 1 no-result query"
    );
    let ranking_query_count = queries
        .iter()
        .filter(|query| {
            !query["expect_empty"].as_bool().unwrap_or(false)
                && query["acceptable"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
        })
        .count();
    assert_eq!(ranking_query_count, 13);
    let no_result_query_count = queries
        .iter()
        .filter(|query| query["expect_empty"].as_bool().unwrap_or(false))
        .count();
    assert_eq!(no_result_query_count, 1);
    let fixture_assets = fixture["assets"].as_array().expect("fixture assets");
    assert_eq!(fixture_assets.len(), 12);
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let specs = corpus_specs(&workspace.root);
    assert_fixture_matches_corpus(&fixture, &specs, &workspace.root);
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    assert_imported_assets_match_fixture(&mut admin, &specs, &assets, &fixture);
    wait_until("evaluation derived/index coverage", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("evaluation coverage search");
        (result.retrieval.coverage.derived_features_indexed >= specs.len() as u64
            && result.retrieval.coverage.lexical_indexed >= specs.len() as u64
            && outbox_drained(&workspace.library))
        .then_some(())
    });
    let current_versions: HashMap<String, String> = assets
        .values()
        .map(|asset| (asset.asset_id.clone(), asset.version_id.clone()))
        .collect();

    // A read-only data session is used for all evaluation queries and
    // freshness probes so the frozen permission scope is the same as MCP.
    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "eval-reader".to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue eval session");
    let session_id = issued.session.session_id.clone();
    let mut data = ApiClient::connect_data(&workspace.runtime, issued.token).expect("data client");

    // Round 1: lexical baseline: no provider configured, no vectors or semantic data.
    let baseline = evaluate_queries(
        &mut data,
        "lexical_baseline",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    assert_eq!(server.calls_with_task("query_embedding"), 0);

    // Deterministic local HTTP stub provider; enable text vectors first while
    // visual vectors are absent so the text route can be measured alone.
    set_settings(&mut admin, 100_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    let neutral_ids: Vec<String> = specs
        .iter()
        .filter(|spec| spec.key.starts_with("n_"))
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();
    let all_ids: Vec<String> = specs
        .iter()
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();
    let text_job = run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &all_ids);
    assert_eq!(text_job.status, JobStatus::Succeeded, "{text_job:?}");
    wait_vector_coverage(&mut admin, 12, 0);

    // Round 2: +text_vector (no visual vectors yet).
    let text_vector = evaluate_queries(
        &mut data,
        "text_vector",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    assert_eq!(
        server.calls_with_task("query_embedding"),
        ranking_query_count,
        "one text query embedding per ranking query in the text-only round"
    );

    // Round 3: +visual_vector / 图文 (text + visual routes); RRF fusion and
    // rerank activate automatically in the current search implementation.
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let visual_job = run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &neutral_ids);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    wait_vector_coverage(&mut admin, 12, 8);
    let text_visual = evaluate_queries(
        &mut data,
        "text_visual",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    assert_eq!(
        server.calls_with_task("query_embedding"),
        ranking_query_count * 3,
        "text-only (1) plus text+visual (2) per ranking query"
    );

    // A repeat at the same generation catches unstable ordering before the model comparison.
    let hybrid = evaluate_queries(
        &mut data,
        "hybrid_rerank",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    assert_eq!(
        server.calls_with_task("query_embedding"),
        ranking_query_count * 5
    );
    assert_eq!(text_visual.queries.len(), hybrid.queries.len());
    for (left, right) in text_visual.queries.iter().zip(&hybrid.queries) {
        assert_eq!(left.id, right.id);
        assert_eq!(
            left.keys, right.keys,
            "repeated full hybrid run must be deterministic for {}",
            left.id
        );
    }
    assert_eq!(text_visual.excluded_top5_hits, hybrid.excluded_top5_hits);
    assert_eq!(round3(text_visual.recall_at_5), round3(hybrid.recall_at_5));
    assert_eq!(round3(text_visual.mrr), round3(hybrid.mrr));
    assert_eq!(round3(text_visual.ndcg_at_5), round3(hybrid.ndcg_at_5));

    // The same model and indexed inputs isolate the effect of the optional shortlist call.
    assert_eq!(server.calls_with_task("multimodal_rerank"), 0);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![
            TaskKind::TextEmbedding,
            TaskKind::VisualEmbedding,
            TaskKind::MultimodalRerank,
        ],
    );
    let multimodal = evaluate_queries(
        &mut data,
        "multimodal",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    let rerank_calls = server.calls_with_task("multimodal_rerank");
    let evaluation_query_calls = server.calls_with_task("query_embedding");
    assert_eq!(evaluation_query_calls, ranking_query_count * 7);
    assert_eq!(rerank_calls, 11);
    assert_eq!(multimodal.hard_constraint_violations, 0);
    assert_eq!(multimodal.leakage, 0);
    assert_eq!(multimodal.known_item_top5_hit_rate, 1.0);
    assert_eq!(multimodal.exploratory_top5_usable_rate, 1.0);
    assert_eq!(multimodal.solved_empty_results, 0);
    assert_eq!(multimodal.recall_at_5, 1.0);
    assert!(multimodal.mrr >= 0.95, "multimodal MRR {}", multimodal.mrr);
    assert!(
        multimodal.ndcg_at_5 >= 0.95,
        "multimodal nDCG {}",
        multimodal.ndcg_at_5
    );
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("evaluation usage");
    assert_eq!(
        usage
            .entries
            .iter()
            .filter(|entry| entry.task_kind == TaskKind::MultimodalRerank
                && entry.status == "succeeded")
            .count(),
        rerank_calls
    );
    println!("retrieval_eval multimodal_rerank_calls={rerank_calls}");
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );

    let mut probe = freshness_begin(&mut admin, &mut data, &assets, &current_versions);
    let (new_version_id, new_preview_id) =
        freshness_replace_paused(&mut admin, &mut data, &mut probe);
    freshness_trash_and_index_lag(&mut admin, &mut data, &mut probe, &workspace.library);
    let red = probe.red.clone();
    let series = probe.series.clone();
    let old_series_preview_id = probe.old_series_preview_id.clone();
    freshness_permission_and_revoke(
        &mut admin,
        &mut data,
        &session_id,
        &red,
        &series,
        &new_version_id,
        &old_series_preview_id,
    );
    let generation_before_pause = probe.generation_before_pause;
    let generation_after_resume = freshness_resume_checks(
        &mut admin,
        &mut probe,
        &workspace.library,
        &new_version_id,
        &new_preview_id,
        generation_before_pause,
    );
    let freshness_leakage = probe.freshness_leakage;
    report_and_assert_evaluation(
        &server,
        &baseline,
        &text_vector,
        &text_visual,
        &hybrid,
        &multimodal,
        freshness_leakage,
        evaluation_query_calls,
        generation_before_pause,
        generation_after_resume,
    );
    workspace.stop_core();
}
