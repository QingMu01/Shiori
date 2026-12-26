use super::support::*;
use super::*;

#[test]
fn provider_deployment_validation_and_locality_usage() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::A, SampleCode::D]);
    let a_id = assets[&SampleCode::A].asset_id.clone();
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();

    // Validation of deployment and local capability declarations.
    let bad_local = expect_api_error(ws.admin.analysis_provider_set(
        &provider_params(
            "bad-local",
            &server.endpoint,
            vec![TaskKind::TextEmbedding],
            AnalysisProviderDeployment::Local,
            vec![TaskKind::TextEmbedding],
            false,
        ),
        None,
    ));
    assert_eq!(bad_local.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_local.details.get("field").and_then(|v| v.as_str()),
        Some("local_capabilities")
    );

    let bad_external = expect_api_error(ws.admin.analysis_provider_set(
        &provider_params(
            "bad-ext",
            &server.endpoint,
            vec![TaskKind::TextEmbedding],
            AnalysisProviderDeployment::External,
            vec![TaskKind::TextEmbedding],
            false,
        ),
        None,
    ));
    assert_eq!(bad_external.code, ErrorCode::InvalidRequest);

    let bad_hybrid_empty = expect_api_error(ws.admin.analysis_provider_set(
        &provider_params(
            "bad-hyb",
            &server.endpoint,
            vec![TaskKind::TextEmbedding],
            AnalysisProviderDeployment::Hybrid,
            Vec::new(),
            false,
        ),
        None,
    ));
    assert_eq!(bad_hybrid_empty.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_hybrid_empty
            .details
            .get("field")
            .and_then(|v| v.as_str()),
        Some("local_capabilities")
    );

    let bad_hybrid_subset = expect_api_error(ws.admin.analysis_provider_set(
        &provider_params(
            "bad-hyb-subset",
            &server.endpoint,
            vec![TaskKind::TextEmbedding],
            AnalysisProviderDeployment::Hybrid,
            vec![TaskKind::VisualEmbedding],
            false,
        ),
        None,
    ));
    assert_eq!(bad_hybrid_subset.code, ErrorCode::InvalidRequest);

    let bad_shared = expect_api_error(ws.admin.analysis_provider_set(
        &provider_params(
            "bad-shared",
            &server.endpoint,
            vec![TaskKind::TextEmbedding],
            AnalysisProviderDeployment::External,
            Vec::new(),
            true,
        ),
        None,
    ));
    assert_eq!(bad_shared.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_shared.details.get("field").and_then(|v| v.as_str()),
        Some("shared_image_text_space")
    );

    // Local provider runs a task with outbound_authorized = false and records
    // zero external calls even though the local endpoint is HTTP JSON.
    configure_provider(
        &mut ws.admin,
        "local",
        &server.endpoint,
        "local-m",
        "1",
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
        2,
        true,
        AnalysisProviderDeployment::Local,
        Vec::new(),
        false,
    );
    set_settings(&mut ws.admin, "UTC", 50, 2);
    set_policy(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("local"),
        false,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![d_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(server.calls_with_task_model("text_embedding", "local-m"), 1);
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 2);
    assert_eq!(usage.external_calls, 0);
    assert_eq!(usage.external_spent_cents, 0);
    assert_eq!(usage.local_calls, 1);
    assert_eq!(usage.local_spent_cents, 2);
    assert_eq!(usage.entries.len(), 1);
    assert!(!usage.entries[0].external);
    assert_eq!(usage.providers.len(), 1);
    assert_eq!(usage.providers[0].external_calls, 0);
    assert_eq!(usage.providers[0].local_calls, 1);
    assert_eq!(usage.providers[0].local_spent_cents, 2);
    {
        let db = open_db(&ws.library);
        let external_usage: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_usage WHERE external = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let external_log: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_outbound_log WHERE external = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let external_one_usage: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_usage WHERE external = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(external_usage, 1);
        assert_eq!(external_log, 1);
        assert_eq!(external_one_usage, 0);
    }

    // External provider without outbound authorization stays restricted.
    configure_provider(
        &mut ws.admin,
        "ext",
        &server.endpoint,
        "ext-m",
        "1",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    set_policy(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("ext"),
        false,
    );
    let preview = ws
        .admin
        .analysis_batch_preview(&AnalysisBatchParams {
            task_kind: TaskKind::TextEmbedding,
            asset_ids: Some(vec![a_id.clone()]),
            asset_class: None,
            collection_id: None,
            retry_failed: Some(false),
        })
        .expect("preview external unauthorized");
    assert_eq!(preview.restricted_units, 1);
    assert_eq!(preview.pending_units, 0);
    assert_eq!(
        preview.wait_reason.as_deref(),
        Some("outbound_not_authorized")
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![a_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    assert_eq!(server.calls_with_task_model("text_embedding", "ext-m"), 0);

    // Hybrid provider splits locality by task and records a shared space id.
    configure_provider(
        &mut ws.admin,
        "hybrid",
        &server.endpoint,
        "hybrid-m",
        "1",
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::Hybrid,
        vec![TaskKind::TextEmbedding],
        true,
    );
    let providers = ws.admin.analysis_provider_list().expect("providers");
    let hybrid = providers
        .providers
        .iter()
        .find(|provider| provider.provider_id == "hybrid")
        .expect("hybrid provider");
    assert_eq!(hybrid.deployment, AnalysisProviderDeployment::Hybrid);
    assert_eq!(hybrid.local_capabilities, vec![TaskKind::TextEmbedding]);
    assert!(hybrid.shared_image_text_space);

    let capabilities = ws
        .admin
        .analysis_capabilities(&AnalysisCapabilitiesParams {})
        .expect("capabilities");
    let hub = capabilities
        .providers
        .iter()
        .find(|provider| provider.provider_id == "hybrid")
        .expect("hybrid capability view");
    assert_eq!(hub.deployment, AnalysisProviderDeployment::Hybrid);
    assert!(hub.shared_image_text_space);
    let text_task = hub
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::TextEmbedding)
        .expect("text task");
    let visual_task = hub
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::VisualEmbedding)
        .expect("visual task");
    assert_eq!(text_task.locality, AnalysisTaskLocality::Local);
    assert!(!text_task.requires_outbound);
    assert_eq!(visual_task.locality, AnalysisTaskLocality::External);
    assert!(visual_task.requires_outbound);
    assert_eq!(text_task.space_id, visual_task.space_id);
    assert!(
        text_task
            .space_id
            .as_deref()
            .is_some_and(|id| id.len() == 64)
    );
    assert!(text_task.dimension_consistent);
    assert!(visual_task.dimension_consistent);

    // Hybrid text task is local (runs without outbound authorization).
    set_policy(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("hybrid"),
        false,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![a_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert!(server.calls_with_task_model("text_embedding", "hybrid-m") >= 1);

    // Hybrid visual task is external and restricted until authorized.
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("hybrid"),
        false,
    );
    let visual_preview = ws
        .admin
        .analysis_batch_preview(&AnalysisBatchParams {
            task_kind: TaskKind::VisualEmbedding,
            asset_ids: Some(vec![d_id.clone()]),
            asset_class: None,
            collection_id: None,
            retry_failed: Some(false),
        })
        .expect("visual preview");
    assert_eq!(visual_preview.restricted_units, 1);
    assert_eq!(
        visual_preview.wait_reason.as_deref(),
        Some("outbound_not_authorized")
    );
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("hybrid"),
        true,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        vec![d_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(
        server.calls_with_task_model("visual_embedding", "hybrid-m"),
        1
    );
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage after hybrid");
    // local D + hybrid A text + hybrid D visual, plus no query calls.
    assert_eq!(usage.local_calls, 2);
    assert_eq!(usage.external_calls, 1);
    assert_eq!(usage.local_spent_cents, 3);
    assert_eq!(usage.external_spent_cents, 1);
    let hybrid_entry = usage
        .entries
        .iter()
        .find(|entry| entry.provider_id == "hybrid" && entry.task_kind == TaskKind::VisualEmbedding)
        .expect("hybrid visual entry");
    assert!(hybrid_entry.external);
    assert_eq!(hybrid_entry.cost_cents, 1);
}

#[test]
fn local_selection_and_mixed_search_survive_external_outage() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::A, SampleCode::D]);
    let a_id = assets[&SampleCode::A].asset_id.clone();
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let local_server = StubServer::start();
    let ext_server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "local-text",
        &local_server.endpoint,
        "local-m",
        "1",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::Local,
        Vec::new(),
        false,
    );
    configure_provider(
        &mut ws.admin,
        "ext-visual",
        &ext_server.endpoint,
        "ext-m",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    set_settings(&mut ws.admin, "UTC", 100, 2);
    set_policy(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("local-text"),
        false,
    );
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("ext-visual"),
        true,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![a_id.clone(), d_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        vec![d_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(local_server.calls_with_task("text_embedding"), 2);
    assert_eq!(ext_server.calls_with_task("visual_embedding"), 1);

    // Disconnect the external model service.
    drop(ext_server);

    // Local selection keeps working while the external service is down.
    let update = ws
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: d_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        summary: Some("local-only selection after outage".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update metadata");
    assert_eq!(update.items[0].status, UpdateMetadataItemStatus::Updated);
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![d_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(local_server.calls_with_task("text_embedding"), 3);

    // Mixed retrieval uses the local text route and degrades the unreachable
    // external visual query-embedding route with honest notes.
    let result = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("mixed search after extern outage");
    assert!(
        result
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("provider_unreachable")),
        "notes: {:?}",
        result.retrieval.notes
    );
    assert!(
        result
            .retrieval
            .modes_used
            .contains(&RetrievalMode::TextVector)
    );
    assert!(
        result
            .retrieval
            .modes_used
            .contains(&RetrievalMode::Lexical)
    );
    assert!(
        !result.items.is_empty(),
        "local text results must remain available"
    );
    assert!(local_server.calls_with_task("query_embedding") >= 1);

    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    let failed_visual_query = usage
        .entries
        .iter()
        .find(|entry| {
            entry.task_kind == TaskKind::QueryEmbedding
                && entry.provider_id == "ext-visual"
                && entry.status == "failed"
        })
        .expect("failed external query embedding entry");
    assert!(failed_visual_query.external);
    let succeeded_local_query = usage
        .entries
        .iter()
        .find(|entry| {
            entry.task_kind == TaskKind::QueryEmbedding
                && entry.provider_id == "local-text"
                && entry.status == "succeeded"
        })
        .expect("local query embedding entry");
    assert!(!succeeded_local_query.external);
    assert!(usage.local_calls >= 4);
    assert!(usage.external_calls >= 2);

    // An unreachable external provider still leaves lexical discovery usable.
    let lexical = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("灰白".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("lexical search");
    assert!(!lexical.items.is_empty());
}

#[test]
fn local_provider_recheck_recomputes_locality_and_outbound_logging() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_ANALYSIS_PREPARE_DELAY_MS", "800")]);
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "local",
        &server.endpoint,
        "local-m",
        "1",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::Local,
        Vec::new(),
        false,
    );
    set_settings(&mut ws.admin, "UTC", 100, 2);
    set_policy(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("local"),
        false,
    );
    let submitted = ws
        .admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::TextEmbedding,
                asset_ids: Some(vec![d_id.clone()]),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(false),
            },
            None,
        )
        .expect("submit local batch");
    wait_until("reserved local call", Duration::from_secs(10), || {
        let db = open_db(&ws.library);
        let reserved: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_usage
                 WHERE status = 'reserved' AND provider_id = 'local'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (reserved >= 1).then_some(())
    });
    // Reconfigure the in-flight local provider as external without outbound
    // authorization while the worker is between its two rechecks.
    configure_provider(
        &mut ws.admin,
        "local",
        &server.endpoint,
        "local-m",
        "1",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    set_policy(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("local"),
        false,
    );
    wait_until(
        "requeued for outbound authorization",
        Duration::from_secs(10),
        || {
            let db = open_db(&ws.library);
            let state: (String, Option<String>) = db
                .query_row(
                    "SELECT status, wait_reason FROM analysis_units
                     WHERE task_kind = 'text_embedding' AND provider_pinned = 0
                     ORDER BY unit_id DESC LIMIT 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            (state.0 == "queued" && state.1.as_deref() == Some("outbound_not_authorized"))
                .then_some(())
        },
    );
    assert_eq!(
        server.calls_with_task_model("text_embedding", "local-m"),
        0,
        "an unauthorized external request must never be sent"
    );
    {
        let db = open_db(&ws.library);
        let entry: (String, i64, Option<String>) = db
            .query_row(
                "SELECT status, external, failure_reason FROM analysis_usage
                 ORDER BY entry_id DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(entry.0, "cancelled");
        assert_eq!(entry.1, 1, "external flag must follow the rechecked target");
        assert_eq!(entry.2.as_deref(), Some("outbound_not_authorized"));
        let outbound: i64 = db
            .query_row("SELECT COUNT(*) FROM analysis_outbound_log", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(outbound, 0);
    }

    // Authorizing outbound lets the same provider run, and the external flag
    // is recorded consistently on usage, outbound log and summary.
    set_policy(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("local"),
        true,
    );
    wait_until("authorized external call", Duration::from_secs(10), || {
        (server.calls_with_task_model("text_embedding", "local-m") >= 1).then_some(())
    });
    wait_until("external call settles", Duration::from_secs(10), || {
        let db = open_db(&ws.library);
        let succeeded: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_usage
                 WHERE provider_id = 'local' AND status = 'succeeded' AND external = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let outbound_external: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_outbound_log
                 WHERE provider_id = 'local' AND external = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (succeeded == 1 && outbound_external == 1).then_some(())
    });
    let _ = submitted;
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.external_calls, 1);
    assert_eq!(usage.external_spent_cents, 1);
    assert_eq!(usage.local_calls, 0);
}
