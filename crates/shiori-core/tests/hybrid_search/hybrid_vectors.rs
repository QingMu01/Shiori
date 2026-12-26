use super::corpus::*;
use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
fn hybrid_derived_features_and_semantic_derived_search() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let specs = corpus_specs(&workspace.root);
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);

    let neutral = assets.get("n_gray_up_bottom").unwrap();
    let derived = wait_derived_features(&workspace.library, &neutral.version_id);
    assert!(derived["transparency_ratio"].as_f64().unwrap() > 0.4);
    assert!(derived["transparency_ratio"].as_f64().unwrap() < 1.0);
    assert!(derived["brightness"].as_f64().unwrap() > 0.0);
    let colors: Vec<&str> = derived["dominant_colors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        colors
            .iter()
            .any(|color| matches!(*color, "white" | "gray")),
        "dominant colors: {colors:?}"
    );
    assert!(derived["contour_ratio"].as_f64().unwrap() > 0.0);
    assert_eq!(derived["motion_direction"], "up");
    assert_eq!(derived["representative_frame"], "f03");
    assert_eq!(derived["stage_frames"]["start_frame"], "f00");
    assert_eq!(derived["stage_frames"]["peak_frame"], "f03");
    assert_eq!(derived["stage_frames"]["fade_frame"], "f06");
    let bbox = &derived["subject_bbox"];
    assert!(bbox["width"].as_u64().unwrap() > 0);
    assert!(bbox["height"].as_u64().unwrap() > 0);
    let frames = derived["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 7);
    let f00_visible = frames[0]["visible_pixels"].as_u64().unwrap();
    let f03_visible = frames[3]["visible_pixels"].as_u64().unwrap();
    assert!(f03_visible > f00_visible);

    let opaque = assets.get("n_opaque_static").unwrap();
    let opaque_derived = wait_derived_features(&workspace.library, &opaque.version_id);
    assert_eq!(opaque_derived["transparency_ratio"], json!(0.0));
    assert_eq!(opaque_derived["motion_direction"], "none");
    assert_eq!(opaque_derived["representative_frame"], "f00");

    // Semantic analysis results are searchable derived evidence, never
    // authoritative metadata.
    set_settings(&mut admin, 10_000, 2);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::SemanticAnalysis]);
    set_policy(
        &mut admin,
        TaskKind::SemanticAnalysis,
        true,
        true,
        Some("stub"),
    );
    let before = search_with(
        &mut admin,
        Some("角色脚下"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("baseline semantic query");
    assert!(before.items.is_empty());
    let generation_before = before.index_generation;

    let job = run_analysis_batch(
        &mut admin,
        TaskKind::SemanticAnalysis,
        std::slice::from_ref(&neutral.asset_id),
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = wait_until("semantic searchable", || {
        let result = search_with(
            &mut admin,
            Some("角色脚下"),
            missing_metadata_filter(),
            Some(10),
            None,
            None,
        )
        .expect("semantic search");
        (!result.items.is_empty()).then_some(result)
    });
    assert_eq!(result.items.len(), 1);
    let card = &result.items[0];
    assert_eq!(card.asset_id, neutral.asset_id);
    assert!(card.title.is_none());
    assert!(card.summary.is_none());
    assert!(card.tags.is_empty());
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Semantic
                && reason.field.starts_with("semantic_")),
        "reasons: {:?}",
        card.reasons
    );
    assert!(result.retrieval.coverage.semantic_indexed >= 1);
    assert!(result.index_generation >= generation_before);
    // Search document reconciliation includes the current semantic text.
    wait_until("search doc semantic_json", || {
        let db = db_conn(&workspace.library);
        let raw: Option<String> = db
            .query_row(
                "SELECT semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![neutral.asset_id],
                |row| row.get(0),
            )
            .ok();
        raw.filter(|text| text.contains("角色脚下"))
    });

    // Provider switch makes the old semantic result stale and unsearchable.
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model-v2".to_string(),
                version: "2".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("switch provider");
    let stale = search_with(
        &mut admin,
        Some("角色脚下"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("search after provider switch");
    assert!(
        stale
            .items
            .iter()
            .all(|card| card.asset_id != neutral.asset_id),
        "stale semantic result must not be searchable: {:?}",
        stale.items
    );
    assert_eq!(stale.retrieval.coverage.semantic_indexed, 0);

    // Restore provider identity and verify version changes invalidate results.
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("restore provider");
    let root_id = admin.admin_import_root_list().expect("roots").roots[0]
        .root_id
        .clone();
    let replace_structure = sequence_structure(7, 12.0, false, false);
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: neutral.asset_id.clone(),
                expected_version: neutral.version_id.clone(),
                root_id: Some(root_id),
                source: "neutral/n01.png".to_string(),
                files: None,
                frame_structure: Some(replace_structure),
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace content");
    assert!(replaced.applied);
    let new_version_id = replaced.current_version_id.clone();
    assert_ne!(new_version_id, neutral.version_id);
    let after_replace = search_with(
        &mut admin,
        Some("角色脚下"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("search after replace");
    assert!(
        after_replace
            .items
            .iter()
            .all(|card| card.asset_id != neutral.asset_id || card.version_id == new_version_id),
        "old version must not appear as current: {:?}",
        after_replace.items
    );
    assert!(
        after_replace
            .items
            .iter()
            .all(|card| card.version_id != neutral.version_id),
        "old version id leaked"
    );
    workspace.stop_core();
}

#[test]
fn hybrid_vectors_rerank_filters_freshness_and_vector_reuse() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let specs = corpus_specs(&workspace.root);
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let target = assets.get("n_gray_up_bottom").unwrap().clone();
    let red = assets.get("n_red_up").unwrap().clone();
    let named_upward = assets.get("named_upward").unwrap().clone();
    let neutral_ids: Vec<String> = [
        "n_gray_up_bottom",
        "n_red_up",
        "n_blue_up",
        "n_gray_down",
        "n_gray_up_top",
        "n_gray_up_8f_loop",
        "n_gray_up_24fps",
        "n_opaque_static",
    ]
    .iter()
    .map(|key| assets[*key].asset_id.clone())
    .collect();
    let all_ids: Vec<String> = specs
        .iter()
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();

    // Lexical baseline: neutral assets have no authoritative metadata.
    let baseline = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        missing_metadata_filter(),
        Some(50),
        None,
        None,
    )
    .expect("baseline search");
    assert!(
        baseline.items.is_empty(),
        "lexical baseline on unscored neutral assets should be empty: {:?}",
        baseline.items
    );
    assert!(!baseline.retrieval.notes.is_empty());

    // Configure a deterministic stub provider for both vector spaces.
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
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let visual_job = run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &neutral_ids);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    let text_job = run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &all_ids);
    assert_eq!(text_job.status, JobStatus::Succeeded, "{text_job:?}");
    let coverage = wait_vector_coverage(&mut admin, 12, 8);
    assert_eq!(coverage.retrieval.coverage.total_active, 12);
    let visual_calls_after_batch = server.calls_with_task("visual_embedding");
    assert!(visual_calls_after_batch > 0);

    assert_exploratory_hybrid_queries(&mut admin, &assets);
    assert_text_vector_alias_route(&mut admin, &named_upward);
    assert_prefilter_exhaustive_route(&mut admin, &assets);
    assert_metadata_change_stale_text_and_vector_reuse(
        &mut admin,
        &server,
        &target,
        visual_calls_after_batch,
    );
    assert_paused_derived_freshness(&mut admin, &server, &red, &target, visual_calls_after_batch);
    workspace.stop_core();
}

fn assert_exploratory_hybrid_queries(
    admin: &mut ApiClient,
    assets: &HashMap<String, ImportedAsset>,
) {
    // Exploratory Chinese and English queries over neutral assets. Timing
    // variants with identical visuals are acceptable because the query does
    // not constrain frame count or FPS.
    let acceptable_explore = [
        assets["n_gray_up_bottom"].asset_id.clone(),
        assets["n_gray_up_24fps"].asset_id.clone(),
        assets["n_gray_up_8f_loop"].asset_id.clone(),
    ];
    for query in [
        "适合角色脚下的灰白色向上爆发特效",
        "suitable gray-white upward burst effect under character feet",
    ] {
        let result = search_with(
            admin,
            Some(query),
            missing_metadata_filter(),
            Some(50),
            None,
            None,
        )
        .expect("exploratory search");
        assert!(!result.items.is_empty(), "no results for {query}");
        assert!(
            acceptable_explore.contains(&result.items[0].asset_id),
            "top result for {query}: {:?}",
            result
                .items
                .iter()
                .map(|card| (&card.asset_id, &card.reasons))
                .collect::<Vec<_>>()
        );
        for excluded_key in ["n_red_up", "n_blue_up", "n_gray_down", "n_gray_up_top"] {
            assert_ne!(
                result.items[0].asset_id, assets[excluded_key].asset_id,
                "distractor {excluded_key} ranked first for {query}"
            );
        }
        assert!(
            result
                .retrieval
                .modes_used
                .contains(&RetrievalMode::VisualVector)
        );
        assert!(result.retrieval.modes_used.contains(&RetrievalMode::Rerank));
        let card = &result.items[0];
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::VisualVector)
        );
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::Derived)
        );
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::Rerank)
        );
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::Derived
                    && reason.field == "derived.motion_direction")
        );
    }
}

fn assert_text_vector_alias_route(admin: &mut ApiClient, named_upward: &ImportedAsset) {
    // Text-vector route for an English alias query on named assets.
    let text_query = search_with(
        admin,
        Some("upward burst"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("text vector search");
    assert!(
        text_query
            .retrieval
            .modes_used
            .contains(&RetrievalMode::TextVector)
    );
    let named_card = text_query
        .items
        .iter()
        .find(|card| card.asset_id == named_upward.asset_id)
        .expect("named upward result");
    assert!(
        named_card
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::TextVector)
    );
}

fn assert_prefilter_exhaustive_route(
    admin: &mut ApiClient,
    assets: &HashMap<String, ImportedAsset>,
) {
    // Pre-filter exhaustive check: only assets satisfying every hard filter
    // enter any route Top-K.
    let target_filters = SearchFilters {
        transparent: Some(true),
        cell_size: Some(Size {
            width: 64,
            height: 64,
        }),
        playback_frame_count: Some(7),
        fps: Some(12.0),
        loop_play: Some(false),
        ..SearchFilters::default()
    };
    let filtered = search_with(
        admin,
        Some("灰白向上爆发"),
        target_filters.clone(),
        Some(50),
        None,
        None,
    )
    .expect("filtered hybrid search");
    let expected: Vec<String> = [
        "n_gray_up_bottom",
        "n_red_up",
        "n_blue_up",
        "n_gray_down",
        "n_gray_up_top",
        "named_upward",
    ]
    .iter()
    .map(|key| assets[*key].asset_id.clone())
    .collect();
    let mut returned: Vec<String> = filtered
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    returned.sort();
    let mut expected_sorted = expected.clone();
    expected_sorted.sort();
    assert_eq!(
        returned, expected_sorted,
        "filtered route candidates must match exhaustive filter set; notes={:?}",
        filtered.retrieval.notes
    );
    for key in [
        "n_gray_up_8f_loop",
        "n_gray_up_24fps",
        "n_opaque_static",
        "named_en",
        "named_red",
        "named_series",
    ] {
        assert!(
            filtered
                .items
                .iter()
                .all(|card| card.asset_id != assets[key].asset_id),
            "excluded asset {key} leaked into results"
        );
    }
}

fn assert_metadata_change_stale_text_and_vector_reuse(
    admin: &mut ApiClient,
    server: &StubServer,
    target: &ImportedAsset,
    visual_calls_after_batch: usize,
) {
    // Metadata change makes the text vector stale immediately while visual
    // vectors are reused with zero new visual embedding calls.
    let updated = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: target.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        summary: Some("金色魔法能量".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update metadata");
    assert_eq!(updated.items[0].status, UpdateMetadataItemStatus::Updated);
    let after_metadata = admin
        .assets_search(&SearchParams::default())
        .expect("coverage after metadata");
    assert_eq!(after_metadata.retrieval.coverage.visual_vector_indexed, 8);
    assert_eq!(
        after_metadata.retrieval.coverage.text_vector_indexed, 11,
        "metadata change should stale the target text vector: {:?}",
        after_metadata.retrieval
    );
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        visual_calls_after_batch,
        "visual vectors must be reused after metadata change"
    );
    let lexical_new = search_with(
        admin,
        Some("金色魔法"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("new metadata search");
    assert!(
        lexical_new
            .items
            .iter()
            .any(|card| card.asset_id == target.asset_id)
    );
    let mut text_job = run_analysis_batch(
        admin,
        TaskKind::TextEmbedding,
        std::slice::from_ref(&target.asset_id),
    );
    if text_job.status != JobStatus::Succeeded {
        text_job = run_analysis_batch(
            admin,
            TaskKind::TextEmbedding,
            std::slice::from_ref(&target.asset_id),
        );
    }
    assert_eq!(text_job.status, JobStatus::Succeeded, "{text_job:?}");
    let coverage = wait_vector_coverage(admin, 12, 8);
    assert_eq!(coverage.retrieval.coverage.text_vector_indexed, 12);
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        visual_calls_after_batch
    );
}

fn assert_paused_derived_freshness(
    admin: &mut ApiClient,
    server: &StubServer,
    red: &ImportedAsset,
    target: &ImportedAsset,
    visual_calls_after_batch: usize,
) {
    // Pause derived consumption; trash/restore/replace must still take effect
    // immediately in search.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let trash = admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: red.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    assert_eq!(trash.status, BatchStatus::Succeeded);
    let after_trash = search_with(admin, None, SearchFilters::default(), Some(50), None, None)
        .expect("search after trash");
    assert!(
        after_trash
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id),
        "trashed asset leaked: {:?}",
        after_trash.items
    );
    let restore = admin
        .assets_restore(
            &RestoreParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: red.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore");
    assert_eq!(restore.status, BatchStatus::Succeeded);
    let after_restore = search_with(admin, None, SearchFilters::default(), Some(50), None, None)
        .expect("search after restore");
    assert!(
        after_restore
            .items
            .iter()
            .any(|card| card.asset_id == red.asset_id),
        "restored asset should be visible immediately even with derived paused"
    );
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        visual_calls_after_batch
    );

    let root_id = admin.admin_import_root_list().expect("roots").roots[0]
        .root_id
        .clone();
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: target.asset_id.clone(),
                expected_version: target.version_id.clone(),
                root_id: Some(root_id),
                source: "neutral/n01.png".to_string(),
                files: None,
                frame_structure: Some(sequence_structure(7, 12.0, false, false)),
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace content while paused");
    assert!(replaced.applied);
    let new_version_id = replaced.current_version_id.clone();
    assert_ne!(new_version_id, target.version_id);
    let after_replace = search_with(admin, None, SearchFilters::default(), Some(50), None, None)
        .expect("search after replace");
    assert!(
        after_replace
            .items
            .iter()
            .all(|card| card.version_id != target.version_id),
        "old version leaked while derived paused: {:?}",
        after_replace.items
    );
    assert!(
        after_replace
            .items
            .iter()
            .filter(|card| card.asset_id == target.asset_id)
            .all(|card| card.version_id == new_version_id)
    );
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        visual_calls_after_batch
    );
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
}

#[test]
fn hybrid_query_embedding_metering_and_fallback() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let target = assets.get("n_gray_up_bottom").unwrap().clone();
    let named = assets.get("named_upward").unwrap().clone();

    set_settings(&mut admin, 100, 2);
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
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let visual_job = run_analysis_batch(
        &mut admin,
        TaskKind::VisualEmbedding,
        std::slice::from_ref(&target.asset_id),
    );
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    let text_job = run_analysis_batch(
        &mut admin,
        TaskKind::TextEmbedding,
        std::slice::from_ref(&named.asset_id),
    );
    assert_eq!(text_job.status, JobStatus::Succeeded, "{text_job:?}");
    wait_vector_coverage(&mut admin, 1, 1);
    assert_eq!(
        server.calls_with_task("query_embedding"),
        0,
        "no query calls before search"
    );

    // Budget exhausted: vector route degrades to lexical with a note.
    set_settings(&mut admin, 8, 2);
    let budget_fallback = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("budget fallback search");
    assert!(
        budget_fallback
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("budget_exhausted")),
        "notes: {:?}",
        budget_fallback.retrieval.notes
    );
    assert!(
        budget_fallback
            .items
            .iter()
            .any(|card| card.asset_id == named.asset_id),
        "lexical results remain available"
    );
    assert_eq!(server.calls_with_task("query_embedding"), 0);

    // Unauthorized outbound: no provider call.
    set_settings(&mut admin, 100, 2);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        false,
        Some("stub"),
    );
    let unauthorized = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("unauthorized fallback");
    assert!(
        unauthorized
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("outbound_not_authorized")),
        "notes: {:?}",
        unauthorized.retrieval.notes
    );
    assert_eq!(server.calls_with_task("query_embedding"), 0);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );

    // Disabled provider: no provider call.
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(false),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("disable provider");
    let disabled = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("disabled fallback");
    assert!(
        disabled
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("provider_disabled")),
        "notes: {:?}",
        disabled.retrieval.notes
    );
    assert_eq!(server.calls_with_task("query_embedding"), 0);
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("enable provider");

    // Successful query embedding: request shape, usage, outbound log, audit.
    let before_usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage before");
    let success = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("metered query embedding search");
    assert!(
        success
            .items
            .iter()
            .any(|card| card.asset_id == target.asset_id
                && card
                    .reasons
                    .iter()
                    .any(|reason| reason.kind == HitReasonKind::VisualVector)),
        "target should match visual query vector: {:?}",
        success.items
    );
    assert!(server.calls_with_task("query_embedding") >= 1);
    let query_calls: Vec<Value> = server
        .calls()
        .into_iter()
        .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some("query_embedding"))
        .collect();
    let visual_call = query_calls
        .iter()
        .find(|call| call["input"]["modality"] == "visual")
        .expect("visual query call");
    assert_eq!(visual_call["unit"]["unit_kind"], "query");
    assert!(visual_call["unit"].get("asset_id").is_none());
    assert_eq!(visual_call["input"]["text"], "角色脚下 灰白 向上爆发 特效");
    let digest = visual_call["input"]["input_digest"]
        .as_str()
        .expect("digest");
    assert_eq!(digest.len(), 64);
    assert_eq!(visual_call["unit"]["input_digest"], digest);
    let after_usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage after");
    assert_eq!(
        after_usage.spent_cents,
        before_usage.spent_cents + 1,
        "query embedding cost is metered"
    );
    let query_entries: Vec<&AnalysisUsageEntry> = after_usage
        .entries
        .iter()
        .filter(|entry| entry.task_kind == TaskKind::QueryEmbedding)
        .collect();
    assert_eq!(query_entries.len(), 1);
    let entry = query_entries[0];
    assert_eq!(entry.status, "succeeded");
    assert_eq!(entry.cost_cents, 1);
    assert!(entry.asset_id.is_none());
    assert!(entry.version_id.is_none());
    assert!(entry.frame_key.is_none());
    let db = db_conn(&workspace.library);
    let outbound: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_outbound_log WHERE task_kind = 'query_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    assert!(outbound >= 1);
    let audit_text: String = db
        .query_row(
            "SELECT group_concat(resource || ' ' || detail_json, '\n') FROM audit_events
             WHERE command = 'analysis.provider.call' AND resource LIKE 'query:%'",
            [],
            |row| row.get(0),
        )
        .unwrap_or_default();
    assert!(audit_text.contains(digest));
    assert!(
        !audit_text.contains("角色脚下"),
        "query text must not leak to audit"
    );
    assert!(!audit_text.contains("stub-model-v2"));

    // Text modality query embedding is also exercised.
    let text_search = search_with(
        &mut admin,
        Some("upward burst"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("text query embedding search");
    assert!(
        text_search
            .items
            .iter()
            .any(|card| card.asset_id == named.asset_id)
    );
    let calls = server.calls();
    assert!(calls.iter().any(|call| {
        call.get("task_kind").and_then(Value::as_str) == Some("query_embedding")
            && call["input"]["modality"] == "text"
    }));

    // Provider failure degrades gracefully and records failed usage.
    let before_failure = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage before failure");
    server.set_fail_tasks(&["query_embedding"], 10);
    // Ensure at least one vector route triggers a query call; named has a
    // text vector and target has a visual vector.
    let failed_search = search_with(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("failed query embedding still returns search results");
    assert!(
        failed_search
            .items
            .iter()
            .any(|card| card.asset_id == named.asset_id),
        "lexical fallback should still return named result"
    );
    assert!(
        failed_search
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("failed:")),
        "notes: {:?}",
        failed_search.retrieval.notes
    );
    let after_failure = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage after failure");
    assert!(after_failure.spent_cents > before_failure.spent_cents);
    assert!(
        after_failure
            .entries
            .iter()
            .any(|entry| entry.task_kind == TaskKind::QueryEmbedding && entry.status == "failed")
    );
    workspace.stop_core();
}
