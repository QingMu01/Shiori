mod phase4_2_support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::SampleCode;

use phase4_2_support::*;

fn provider_params(
    provider_id: &str,
    endpoint: &str,
    capabilities: Vec<TaskKind>,
    deployment: AnalysisProviderDeployment,
    local_capabilities: Vec<TaskKind>,
    shared_image_text_space: bool,
) -> SetAnalysisProviderParams {
    SetAnalysisProviderParams {
        provider_id: provider_id.to_string(),
        kind: AnalysisProviderKind::HttpJson,
        endpoint: endpoint.to_string(),
        model: "model".to_string(),
        version: "1".to_string(),
        capabilities,
        cost_cents_per_call: 1,
        api_key_env: None,
        enabled: Some(true),
        deployment,
        local_capabilities,
        shared_image_text_space,
    }
}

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
fn switch_preview_submit_activate_rollback_and_spaces() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::A, SampleCode::D]);
    let a_id = assets[&SampleCode::A].asset_id.clone();
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let all_ids = vec![a_id.clone(), d_id.clone()];
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "stub-a",
        &server.endpoint,
        "model-a",
        "1",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    configure_provider(
        &mut ws.admin,
        "stub-b",
        &server.endpoint,
        "model-b",
        "2",
        vec![TaskKind::TextEmbedding],
        2,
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
        Some("stub-a"),
        true,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        all_ids.clone(),
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(server.calls_with_task_model("text_embedding", "model-a"), 2);
    let fingerprint_before = {
        let db = open_db(&ws.library);
        authority_fingerprint(&db, &all_ids)
    };

    let preview = switch_preview(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        "stub-b",
        Some(all_ids.clone()),
    );
    assert_eq!(preview.targets.len(), 1);
    let target = &preview.targets[0];
    assert_eq!(target.task_kind, TaskKind::TextEmbedding);
    assert_eq!(target.provider_id, "stub-b");
    assert_eq!(target.model, "model-b");
    assert_eq!(target.model_version, "2");
    assert_eq!(target.space_id.len(), 64);
    assert_eq!(target.current_generation, None);
    assert_eq!(target.eligible_assets, 2);
    assert_eq!(target.pending_units, 2);
    assert_eq!(target.reusable_units, 0);
    assert_eq!(target.restricted_units, 0);
    assert_eq!(target.estimated_calls, 2);
    assert_eq!(target.estimated_cost_cents, 4);
    assert_eq!(target.external_calls, 2);
    assert_eq!(target.local_calls, 0);
    assert!(target.wait_reason.is_none());
    assert_eq!(preview.summary.targets, 1);
    assert_eq!(preview.summary.pending_units, 2);
    let target_space_id = target.space_id.clone();

    // Submit rebuilds only asset A so partial coverage is observable.
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        "stub-b",
        Some(vec![a_id.clone()]),
        false,
        Some("switch-key-1"),
    );
    assert_eq!(submitted.targets.len(), 1);
    let submitted_target = &submitted.targets[0];
    assert_eq!(submitted_target.space_id, target_space_id);
    assert_eq!(submitted_target.submit.status, JobStatus::Queued);
    assert_eq!(submitted_target.submit.unit_count, 1);
    assert_eq!(submitted_target.submit.reused_count, 0);
    assert_eq!(submitted_target.submit.estimated_cost_cents, 2);
    let job_id = submitted_target.submit.job_id.clone();

    // Same idempotency key and params replay the same job; different params conflict.
    let replayed = submit_switch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        "stub-b",
        Some(vec![a_id.clone()]),
        false,
        Some("switch-key-1"),
    );
    assert_eq!(replayed.targets[0].submit.job_id, job_id);
    let conflict = expect_api_error(ws.admin.analysis_switch_submit(
        &AnalysisSwitchParams {
            targets: vec![AnalysisSwitchTarget {
                task_kind: TaskKind::TextEmbedding,
                provider_id: "stub-b".to_string(),
            }],
            asset_ids: Some(all_ids.clone()),
            asset_class: None,
            collection_id: None,
            retry_failed: Some(false),
        },
        Some("switch-key-1"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details.get("reason").and_then(|v| v.as_str()),
        Some("idempotency_key_reused_with_different_params")
    );

    let job = wait_job(&mut ws.admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::AnalysisBatch(batch) = job.result.expect("job result") else {
        panic!("expected analysis batch result");
    };
    assert_eq!(batch.counts.total, 1);
    assert_eq!(batch.counts.succeeded, 1);
    {
        let db = open_db(&ws.library);
        let pinned: (i64, String, String, String, String) = db
            .query_row(
                "SELECT provider_pinned, provider_id, model, model_version, status
                 FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND provider_pinned = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .expect("pinned unit");
        assert_eq!(
            pinned,
            (
                1,
                "stub-b".to_string(),
                "model-b".to_string(),
                "2".to_string(),
                "succeeded".to_string()
            )
        );
    }

    // Incomplete target coverage blocks activation unless allow_partial is set.
    let conflict = expect_api_error(ws.admin.analysis_switch_activate(
        &AnalysisSwitchActivateParams {
            task_kind: TaskKind::TextEmbedding,
            provider_id: "stub-b".to_string(),
            expected_generation: None,
            allow_partial: None,
        },
        None,
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details.get("reason").and_then(|v| v.as_str()),
        Some("switch_build_incomplete")
    );
    assert_eq!(conflict.details["coverage"]["applicable_assets"], json!(2));
    assert_eq!(conflict.details["coverage"]["covered_assets"], json!(1));

    let head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::TextEmbedding,
                provider_id: "stub-b".to_string(),
                expected_generation: None,
                allow_partial: Some(true),
            },
            None,
        )
        .expect("activate partial");
    assert_eq!(head.task_kind, TaskKind::TextEmbedding);
    assert_eq!(head.active.provider_id, "stub-b");
    assert_eq!(head.active.model, "model-b");
    assert_eq!(head.active.model_version, "2");
    assert_eq!(head.active.generation, 1);
    assert_eq!(head.active.space_id, target_space_id);
    assert!(head.previous.is_none());

    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search active head");
    assert_eq!(
        search.retrieval.coverage.text_space_id.as_deref(),
        Some(target_space_id.as_str())
    );
    assert_eq!(search.retrieval.coverage.text_head_generation, Some(1));
    assert_eq!(search.retrieval.coverage.text_vector_indexed, 1);
    assert_eq!(search.items.len(), 1);
    assert_eq!(search.items[0].asset_id, a_id);
    assert!(server.calls_with_task_model("query_embedding", "model-b") >= 1);
    {
        let db = open_db(&ws.library);
        let old_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'text_embedding' AND provider_id = 'stub-a'
                   AND model = 'model-a' AND model_version = '1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let new_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'text_embedding' AND provider_id = 'stub-b'
                   AND model = 'model-b' AND model_version = '2'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_vectors, 2, "old space vectors must be retained");
        assert_eq!(new_vectors, 1);
    }

    // Rolling back the first head removes it and falls back to policy resolution.
    let rollback = ws
        .admin
        .analysis_switch_rollback(
            &AnalysisSwitchRollbackParams {
                task_kind: TaskKind::TextEmbedding,
                expected_generation: Some(1),
            },
            None,
        )
        .expect("rollback to policy");
    assert!(rollback.fallback_to_policy);
    assert!(rollback.head.is_none());
    let fallback_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search policy fallback");
    assert_eq!(fallback_search.retrieval.coverage.text_vector_indexed, 2);
    assert_eq!(
        fallback_search.retrieval.coverage.text_head_generation,
        None
    );
    assert!(fallback_search.retrieval.coverage.text_space_id.is_some());
    assert_eq!(fallback_search.items.len(), 2);
    assert!(server.calls_with_task_model("query_embedding", "model-a") >= 1);

    // Activate B again, then activate the already-built old space A: the head
    // records B as previous and queries use A again.
    let head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::TextEmbedding,
                provider_id: "stub-b".to_string(),
                expected_generation: None,
                allow_partial: Some(true),
            },
            None,
        )
        .expect("reactivate b");
    assert_eq!(head.active.generation, 1);
    let switched = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::TextEmbedding,
                provider_id: "stub-a".to_string(),
                expected_generation: Some(1),
                allow_partial: None,
            },
            None,
        )
        .expect("activate a");
    assert_eq!(switched.active.provider_id, "stub-a");
    assert_eq!(switched.active.generation, 2);
    let previous = switched.previous.as_ref().expect("previous head");
    assert_eq!(previous.provider_id, "stub-b");
    assert_eq!(previous.generation, 1);
    assert_eq!(previous.space_id, target_space_id);
    let a_space_id = switched.active.space_id.clone();

    let search_a = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search space a");
    assert_eq!(
        search_a.retrieval.coverage.text_space_id.as_deref(),
        Some(a_space_id.as_str())
    );
    assert_eq!(search_a.retrieval.coverage.text_head_generation, Some(2));
    assert_eq!(search_a.retrieval.coverage.text_vector_indexed, 2);

    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("index status");
    let head_status = status
        .heads
        .iter()
        .find(|head| head.task_kind == TaskKind::TextEmbedding)
        .expect("text head status");
    let head_view = head_status.head.as_ref().expect("head view");
    assert_eq!(head_view.active.provider_id, "stub-a");
    assert_eq!(head_view.active.generation, 2);
    assert_eq!(
        head_status
            .coverage
            .as_ref()
            .map(|coverage| coverage.covered_assets),
        Some(2)
    );
    assert_eq!(
        head_status
            .previous_coverage
            .as_ref()
            .map(|coverage| coverage.covered_assets),
        Some(1)
    );
    let space_b = status
        .spaces
        .iter()
        .find(|space| space.space_id == target_space_id)
        .expect("space b");
    assert!(!space_b.active);
    assert!(space_b.previous);
    assert_eq!(space_b.tasks, vec![TaskKind::TextEmbedding]);
    let b_coverage = space_b
        .coverage
        .iter()
        .find(|coverage| coverage.task_kind == TaskKind::TextEmbedding)
        .expect("space b coverage");
    assert_eq!(b_coverage.applicable_assets, 2);
    assert_eq!(b_coverage.covered_assets, 1);
    assert!(space_b.usage.cost_cents >= 2);
    assert!(space_b.usage.total_calls >= 1);
    let space_a = status
        .spaces
        .iter()
        .find(|space| space.space_id == a_space_id)
        .expect("space a");
    assert!(space_a.active);
    assert_eq!(space_a.usage.external_calls, space_a.usage.total_calls);
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(status.usage_today.external_calls, usage.external_calls);
    assert_eq!(
        status.usage_today.external_spent_cents,
        usage.external_spent_cents
    );
    assert_eq!(status.usage_today.local_calls, 0);

    // Rollback swaps active and previous and increments the generation.
    let rolled = ws
        .admin
        .analysis_switch_rollback(
            &AnalysisSwitchRollbackParams {
                task_kind: TaskKind::TextEmbedding,
                expected_generation: Some(2),
            },
            None,
        )
        .expect("rollback swap");
    assert!(!rolled.fallback_to_policy);
    let rolled_head = rolled.head.as_ref().expect("rolled head");
    assert_eq!(rolled_head.active.provider_id, "stub-b");
    assert_eq!(rolled_head.active.generation, 3);
    assert_eq!(
        rolled_head
            .previous
            .as_ref()
            .map(|previous| previous.provider_id.as_str()),
        Some("stub-a")
    );
    let search_b = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search rolled back to b");
    assert_eq!(
        search_b.retrieval.coverage.text_space_id.as_deref(),
        Some(target_space_id.as_str())
    );
    assert_eq!(search_b.retrieval.coverage.text_head_generation, Some(3));

    let fingerprint_after = {
        let db = open_db(&ws.library);
        authority_fingerprint(&db, &all_ids)
    };
    assert_eq!(
        fingerprint_before, fingerprint_after,
        "switching model spaces must not change asset/version/blob/metadata/frame authority"
    );
}

#[test]
fn scheduled_window_mid_switch_partial_coverage_costs_and_resume() {
    let env_day1 = [("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T01:30:00Z")];
    let mut ws = Workspace::start_env(&env_day1);
    let assets = ws.import_codes(&[SampleCode::A]);
    let a_id = assets[&SampleCode::A].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "stub-a",
        &server.endpoint,
        "model-a",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    configure_provider(
        &mut ws.admin,
        "stub-b",
        &server.endpoint,
        "model-b",
        "2",
        vec![TaskKind::VisualEmbedding],
        2,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    set_settings(&mut ws.admin, "+08:00", 200, 1);
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Scheduled,
        Some(vec![AnalysisWindow {
            start_local: "09:00".to_string(),
            end_local: "10:00".to_string(),
        }]),
        Some("stub-a"),
        true,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        vec![a_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let total_frames: i64 = {
        let db = open_db(&ws.library);
        db.query_row(
            "SELECT COUNT(*) FROM analysis_vectors
             WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-a'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert!(total_frames > 1, "sample A should have multiple frames");
    let coverage = ws
        .admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("old coverage");
    assert_eq!(coverage.tasks[2].covered_assets, 1);
    assert_eq!(
        server.calls_with_task_model("visual_embedding", "model-a"),
        total_frames as usize
    );

    // Start the switch rebuild inside the window with a slow stub so only part
    // of the new space finishes before the window closes.
    server.set_delay(120);
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-b",
        Some(vec![a_id.clone()]),
        false,
        None,
    );
    let switch_job_id = submitted.targets[0].submit.job_id.clone();
    wait_until("first new-model frame", Duration::from_secs(10), || {
        let db = open_db(&ws.library);
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-b'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (count >= 1).then_some(())
    });
    ws.stop();
    let succeeded_before_close: i64 = {
        let db = open_db(&ws.library);
        db.query_row(
            "SELECT COUNT(*) FROM analysis_vectors
             WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-b'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert!(succeeded_before_close >= 1);
    assert!(succeeded_before_close < total_frames);

    // Restart after the window closed (10:30 UTC).
    server.set_delay(0);
    let calls_before_close_check = server.calls_with_task_model("visual_embedding", "model-b");
    ws.start_core(&[("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T02:30:00Z")]);
    wait_until(
        "remaining units wait outside schedule",
        Duration::from_secs(10),
        || {
            let db = open_db(&ws.library);
            let waiting: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-b' AND status = 'queued'
                   AND wait_reason = 'outside_schedule'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            (waiting > 0).then_some(())
        },
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        server.calls_with_task_model("visual_embedding", "model-b"),
        calls_before_close_check,
        "no new calls may be dispatched after the window closes"
    );
    let (stub_a_calls, stub_b_succeeded, stub_b_waiting, stub_b_other) = {
        let db = open_db(&ws.library);
        let a_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let succeeded: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-b'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let waiting: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-b' AND status = 'queued'
                   AND wait_reason = 'outside_schedule'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let other: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-b' AND status NOT IN ('queued', 'succeeded')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (a_vectors, succeeded, waiting, other)
    };
    assert_eq!(stub_a_calls, total_frames);
    assert!(stub_b_succeeded >= 1);
    assert!(stub_b_succeeded < total_frames);
    assert_eq!(stub_b_waiting, total_frames - stub_b_succeeded);
    assert_eq!(
        stub_b_other, 0,
        "graceful stop must not leave unknown units"
    );

    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status after window close");
    let space_a = status
        .spaces
        .iter()
        .find(|space| space.provider_id == "stub-a" && space.model == "model-a")
        .expect("old space");
    let space_b = status
        .spaces
        .iter()
        .find(|space| space.provider_id == "stub-b" && space.model == "model-b")
        .expect("new space");
    let coverage_a = space_a
        .coverage
        .iter()
        .find(|coverage| coverage.task_kind == TaskKind::VisualEmbedding)
        .expect("old space coverage");
    let coverage_b = space_b
        .coverage
        .iter()
        .find(|coverage| coverage.task_kind == TaskKind::VisualEmbedding)
        .expect("new space coverage");
    assert_eq!(coverage_a.covered_assets, 1);
    assert_eq!(coverage_b.applicable_assets, 1);
    assert_eq!(coverage_b.covered_assets, 0);
    assert_eq!(coverage_b.partial_assets, 1);
    assert_eq!(space_a.usage.total_calls, total_frames as u64);
    assert_eq!(space_a.usage.cost_cents, total_frames as u64);
    assert_eq!(space_b.usage.total_calls, stub_b_succeeded as u64);
    assert_eq!(space_b.usage.cost_cents, stub_b_succeeded as u64 * 2);
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage after window close");
    assert_eq!(
        status.usage_today.external_spent_cents,
        usage.external_spent_cents
    );
    assert_eq!(status.usage_today.external_calls, usage.external_calls);
    assert_eq!(
        usage.external_spent_cents,
        (total_frames + stub_b_succeeded * 2) as u64
    );
    // Old head was never activated, so queries still fall back to the policy
    // provider even while the new space is partial.
    let old_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("old space search");
    assert_eq!(old_search.retrieval.coverage.visual_vector_indexed, 1);

    // Next day's window resumes the remaining pinned units.
    ws.restart(&[("SHIORI_TEST_CLOCK_RFC3339", "2026-12-18T01:30:00Z")]);
    wait_until("new space completes", Duration::from_secs(15), || {
        let db = open_db(&ws.library);
        let vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-b'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let active: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-b' AND status IN ('queued', 'running')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (vectors == total_frames && active == 0).then_some(())
    });
    assert_eq!(
        server.calls_with_task_model("visual_embedding", "model-b"),
        total_frames as usize
    );
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status after resume");
    let space_b = status
        .spaces
        .iter()
        .find(|space| space.provider_id == "stub-b" && space.model == "model-b")
        .expect("new space complete");
    let coverage_b = space_b
        .coverage
        .iter()
        .find(|coverage| coverage.task_kind == TaskKind::VisualEmbedding)
        .expect("new space coverage");
    assert_eq!(coverage_b.covered_assets, 1);
    assert_eq!(coverage_b.partial_assets, 0);
    assert_eq!(space_b.usage.cost_cents, total_frames as u64 * 2);
    let head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "stub-b".to_string(),
                expected_generation: None,
                allow_partial: None,
            },
            None,
        )
        .expect("activate complete new space");
    assert_eq!(head.active.generation, 1);
    let switch_job = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: switch_job_id.clone(),
        })
        .expect("switch job view");
    assert!(
        matches!(
            switch_job.status,
            JobStatus::Partial | JobStatus::Failed | JobStatus::Succeeded
        ),
        "switch build job must be terminal: {:?}",
        switch_job.status
    );
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search new visual head");
    assert_eq!(
        search.retrieval.coverage.visual_space_id.as_deref(),
        Some(head.active.space_id.as_str())
    );
    assert_eq!(search.retrieval.coverage.visual_head_generation, Some(1));
    assert_eq!(search.retrieval.coverage.visual_vector_indexed, 1);
    assert!(!search.items.is_empty());
    {
        let db = open_db(&ws.library);
        let old_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            old_vectors, total_frames,
            "old space vectors stay preserved"
        );
    }
}

#[test]
fn frozen_sample_compare_metrics_billing_audit_and_head_unchanged() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "good",
        &server.endpoint,
        "model-good",
        "1",
        vec![TaskKind::TextEmbedding],
        3,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    configure_provider(
        &mut ws.admin,
        "empty",
        &server.endpoint,
        "model-empty",
        "1",
        vec![TaskKind::TextEmbedding],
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
        Some("good"),
        true,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![d_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(
        server.calls_with_task_model("text_embedding", "model-good"),
        1
    );
    let status_before = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status before compare");
    assert!(
        status_before
            .heads
            .iter()
            .find(|head| head.task_kind == TaskKind::TextEmbedding)
            .and_then(|head| head.head.as_ref())
            .is_none()
    );

    let samples = vec![
        AnalysisCompareSample {
            id: Some("q1".to_string()),
            query: "zzz_nomatch_token".to_string(),
            filters: SearchFilters::default(),
            expected_asset_ids: Some(vec![d_id.clone()]),
            must_exclude_asset_ids: None,
            no_result: None,
        },
        AnalysisCompareSample {
            id: Some("q2".to_string()),
            query: "zzz_nomatch_token".to_string(),
            filters: SearchFilters::default(),
            expected_asset_ids: None,
            must_exclude_asset_ids: None,
            no_result: Some(true),
        },
        AnalysisCompareSample {
            id: Some("q3".to_string()),
            query: "zzz_nomatch_token".to_string(),
            filters: SearchFilters::default(),
            expected_asset_ids: None,
            must_exclude_asset_ids: Some(vec![d_id.clone()]),
            no_result: Some(false),
        },
    ];
    let result = ws
        .admin
        .analysis_index_compare(&AnalysisCompareParams {
            task_kind: TaskKind::TextEmbedding,
            from: AnalysisCompareSelector {
                provider_id: Some("empty".to_string()),
                generation: None,
                head: None,
            },
            to: AnalysisCompareSelector {
                provider_id: Some("good".to_string()),
                generation: None,
                head: None,
            },
            samples: samples.clone(),
            limit: Some(5),
        })
        .expect("compare");
    assert_eq!(result.task_kind, TaskKind::TextEmbedding);
    assert_eq!(result.from.provider_id, "empty");
    assert_eq!(result.from.model, "model-empty");
    assert_eq!(result.to.provider_id, "good");
    assert_eq!(result.to.model, "model-good");
    assert_eq!(result.k, 5);
    assert_eq!(result.sample_hash.len(), 64);
    let expected_samples_value = serde_json::to_value(&samples).unwrap();
    let expected_hash = shiori_core::process::auth::sha256_hex(
        shiori_core::storage::canonical_json::canonical_json_string(&expected_samples_value)
            .unwrap(),
    );
    assert_eq!(result.sample_hash, expected_hash);

    assert_eq!(result.from_metrics.queries, 3);
    assert_eq!(result.from_metrics.recall_at_k, Some(0.0));
    assert_eq!(result.from_metrics.mrr, 0.0);
    assert_eq!(result.from_metrics.ndcg_at_k, Some(0.0));
    assert_eq!(result.from_metrics.no_result_accuracy, 1.0);
    assert_eq!(result.from_metrics.hard_constraint_violations, 0);
    assert_eq!(result.from_metrics.provider_calls, 0);
    assert_eq!(result.from_metrics.cost_cents, 0);
    assert!(result.from_metrics.per_query[0].result_asset_ids.is_empty());
    assert_eq!(
        result.from_metrics.per_query[1].no_result_correct,
        Some(true)
    );

    assert_eq!(result.to_metrics.queries, 3);
    assert_eq!(result.to_metrics.recall_at_k, Some(1.0));
    assert_eq!(result.to_metrics.mrr, 1.0);
    assert_eq!(result.to_metrics.ndcg_at_k, Some(1.0));
    assert_eq!(result.to_metrics.no_result_accuracy, 0.0);
    assert_eq!(result.to_metrics.hard_constraint_violations, 1);
    assert_eq!(result.to_metrics.provider_calls, 3);
    assert_eq!(result.to_metrics.cost_cents, 9);
    assert_eq!(
        result.to_metrics.per_query[0].result_asset_ids,
        vec![d_id.clone()]
    );
    assert_eq!(
        result.to_metrics.per_query[1].no_result_correct,
        Some(false)
    );
    assert_eq!(result.delta.recall_at_k, Some(1.0));
    assert_eq!(result.delta.mrr, 1.0);
    assert_eq!(result.delta.ndcg_at_k, Some(1.0));
    assert_eq!(result.delta.no_result_accuracy, -1.0);
    assert_eq!(result.delta.hard_constraint_violations, 1);
    assert_eq!(result.delta.provider_calls, 3);
    assert_eq!(result.delta.cost_cents, 9);
    assert!(
        result
            .notes
            .iter()
            .any(|note| note.contains("active index head is unchanged"))
    );

    // The active head is unchanged and the policy still points to `good`.
    let status_after = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status after compare");
    assert!(
        status_after
            .heads
            .iter()
            .find(|head| head.task_kind == TaskKind::TextEmbedding)
            .and_then(|head| head.head.as_ref())
            .is_none()
    );
    let policy = ws
        .admin
        .analysis_policy_get(&GetAnalysisPolicyParams {
            task_kind: TaskKind::TextEmbedding,
        })
        .expect("policy");
    assert_eq!(policy.provider_id.as_deref(), Some("good"));

    // Query calls were billed and logged, and the audit records the sample hash.
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    let query_entries: Vec<_> = usage
        .entries
        .iter()
        .filter(|entry| {
            entry.task_kind == TaskKind::QueryEmbedding
                && entry.provider_id == "good"
                && entry.status == "succeeded"
        })
        .collect();
    assert_eq!(query_entries.len(), 3);
    assert!(
        query_entries
            .iter()
            .all(|entry| entry.cost_cents == 3 && entry.external)
    );
    assert_eq!(usage.external_calls, 4);
    assert_eq!(usage.external_spent_cents, 12);
    {
        let db = open_db(&ws.library);
        let detail_text: String = db
            .query_row(
                "SELECT detail_json FROM audit_events
                 WHERE command = 'admin.analysis.index.compare'
                 ORDER BY seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .expect("compare audit");
        let detail: serde_json::Value = serde_json::from_str(&detail_text).unwrap();
        assert_eq!(detail["sample_hash"], json!(result.sample_hash));
        assert_eq!(detail["sample_count"], json!(3));
        assert_eq!(detail["k"], json!(5));
        assert_eq!(detail["from"]["provider_id"], json!("empty"));
        assert_eq!(detail["to"]["provider_id"], json!("good"));
        assert_eq!(detail["to_metrics"]["provider_calls"], json!(3));
        assert_eq!(detail["to_metrics"]["cost_cents"], json!(9));
    }

    // Parameter and selector validation.
    let empty_samples = expect_api_error(ws.admin.analysis_index_compare(&AnalysisCompareParams {
        task_kind: TaskKind::TextEmbedding,
        from: AnalysisCompareSelector {
            provider_id: Some("empty".to_string()),
            generation: None,
            head: None,
        },
        to: AnalysisCompareSelector {
            provider_id: Some("good".to_string()),
            generation: None,
            head: None,
        },
        samples: Vec::new(),
        limit: None,
    }));
    assert_eq!(empty_samples.code, ErrorCode::InvalidRequest);
    let bad_selector = expect_api_error(ws.admin.analysis_index_compare(&AnalysisCompareParams {
        task_kind: TaskKind::TextEmbedding,
        from: AnalysisCompareSelector::default(),
        to: AnalysisCompareSelector {
            provider_id: Some("good".to_string()),
            generation: None,
            head: None,
        },
        samples: samples.clone(),
        limit: None,
    }));
    assert_eq!(bad_selector.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_selector.details.get("reason").and_then(|v| v.as_str()),
        Some("invalid_selector")
    );
    let missing_provider =
        expect_api_error(ws.admin.analysis_index_compare(&AnalysisCompareParams {
            task_kind: TaskKind::TextEmbedding,
            from: AnalysisCompareSelector {
                provider_id: Some("missing-provider".to_string()),
                generation: None,
                head: None,
            },
            to: AnalysisCompareSelector {
                provider_id: Some("good".to_string()),
                generation: None,
                head: None,
            },
            samples: samples.clone(),
            limit: None,
        }));
    assert_eq!(missing_provider.code, ErrorCode::NotFound);
    assert_eq!(
        missing_provider
            .details
            .get("reason")
            .and_then(|v| v.as_str()),
        Some("provider_missing")
    );
    let bad_task = expect_api_error(ws.admin.analysis_index_compare(&AnalysisCompareParams {
        task_kind: TaskKind::SemanticAnalysis,
        from: AnalysisCompareSelector {
            provider_id: Some("empty".to_string()),
            generation: None,
            head: None,
        },
        to: AnalysisCompareSelector {
            provider_id: Some("good".to_string()),
            generation: None,
            head: None,
        },
        samples: samples.clone(),
        limit: None,
    }));
    assert_eq!(bad_task.code, ErrorCode::InvalidRequest);
    let bad_no_result = expect_api_error(ws.admin.analysis_index_compare(&AnalysisCompareParams {
        task_kind: TaskKind::TextEmbedding,
        from: AnalysisCompareSelector {
            provider_id: Some("empty".to_string()),
            generation: None,
            head: None,
        },
        to: AnalysisCompareSelector {
            provider_id: Some("good".to_string()),
            generation: None,
            head: None,
        },
        samples: vec![AnalysisCompareSample {
            id: None,
            query: "zzz".to_string(),
            filters: SearchFilters::default(),
            expected_asset_ids: Some(vec![d_id.clone()]),
            must_exclude_asset_ids: None,
            no_result: Some(true),
        }],
        limit: None,
    }));
    assert_eq!(bad_no_result.code, ErrorCode::InvalidRequest);
    let bad_limit = expect_api_error(ws.admin.analysis_index_compare(&AnalysisCompareParams {
        task_kind: TaskKind::TextEmbedding,
        from: AnalysisCompareSelector {
            provider_id: Some("empty".to_string()),
            generation: None,
            head: None,
        },
        to: AnalysisCompareSelector {
            provider_id: Some("good".to_string()),
            generation: None,
            head: None,
        },
        samples: samples.clone(),
        limit: Some(0),
    }));
    assert_eq!(bad_limit.code, ErrorCode::InvalidRequest);
}

#[test]
fn switch_interrupted_recovery_retry_failed_and_old_head() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::A]);
    let a_id = assets[&SampleCode::A].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "stub-a",
        &server.endpoint,
        "model-a",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    configure_provider(
        &mut ws.admin,
        "stub-b",
        &server.endpoint,
        "model-b",
        "2",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    set_settings(&mut ws.admin, "UTC", 100, 1);
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("stub-a"),
        true,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        vec![a_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let total_frames: i64 = {
        let db = open_db(&ws.library);
        db.query_row(
            "SELECT COUNT(*) FROM analysis_vectors
             WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-a'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert!(total_frames > 1);
    let head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "stub-a".to_string(),
                expected_generation: None,
                allow_partial: None,
            },
            None,
        )
        .expect("activate old head");
    let old_space_id = head.active.space_id.clone();
    assert_eq!(head.active.generation, 1);

    // Add dispatch delay so an in-flight call can be interrupted mid-switch.
    ws.restart(&[("SHIORI_TEST_ANALYSIS_DISPATCH_DELAY_MS", "400")]);
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-b",
        Some(vec![a_id.clone()]),
        false,
        None,
    );
    let switch_job_id = submitted.targets[0].submit.job_id.clone();
    wait_until(
        "one new frame succeeded and next in flight",
        Duration::from_secs(15),
        || {
            let db = open_db(&ws.library);
            let vectors: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-b'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let running: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-b' AND status = 'running'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            (vectors >= 1 && running >= 1).then_some(())
        },
    );
    ws.kill();
    drop(server);

    // Restart while the provider endpoint is unreachable: the in-flight call
    // becomes unknown, queued pinned units fail provider_unreachable, and the
    // old head remains active and searchable.
    ws.start_core(&[]);
    wait_until("pinned units settle", Duration::from_secs(15), || {
        let db = open_db(&ws.library);
        let active: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-b' AND status IN ('queued', 'running')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (active == 0).then_some(())
    });
    let (succeeded_b, failed_b, unknown_b) = {
        let db = open_db(&ws.library);
        let succeeded: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-b'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let failed: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-b' AND status = 'failed'
                   AND error_json LIKE '%provider_unreachable%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let unknown: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-b' AND status = 'failed'
                   AND error_json LIKE '%result_unknown%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (succeeded, failed, unknown)
    };
    assert_eq!(succeeded_b, 1);
    assert_eq!(unknown_b, 1);
    assert_eq!(failed_b, total_frames - 2);
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage after interruption");
    assert!(
        usage
            .entries
            .iter()
            .any(|entry| entry.provider_id == "stub-b" && entry.status == "unknown")
    );
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status");
    let head_view = status
        .heads
        .iter()
        .find(|head| head.task_kind == TaskKind::VisualEmbedding)
        .and_then(|head| head.head.as_ref())
        .expect("old head remains active");
    assert_eq!(head_view.active.provider_id, "stub-a");
    assert_eq!(head_view.active.generation, 1);
    assert_eq!(head_view.active.space_id, old_space_id);
    let old_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("灰白".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("old search degraded");
    assert!(
        !old_search.items.is_empty(),
        "lexical results remain available"
    );
    assert_eq!(
        old_search.retrieval.coverage.visual_space_id.as_deref(),
        Some(old_space_id.as_str())
    );
    assert_eq!(
        old_search.retrieval.coverage.visual_head_generation,
        Some(1)
    );
    assert!(
        old_search
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("provider_unreachable")),
        "notes: {:?}",
        old_search.retrieval.notes
    );

    // Restore the provider endpoint (same identity) and retry only the failed
    // and unknown pinned units; the already-succeeded vector is reused.
    let server2 = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "stub-b",
        &server2.endpoint,
        "model-b",
        "2",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    let preview = ws
        .admin
        .analysis_switch_preview(&AnalysisSwitchParams {
            targets: vec![AnalysisSwitchTarget {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "stub-b".to_string(),
            }],
            asset_ids: Some(vec![a_id.clone()]),
            asset_class: None,
            collection_id: None,
            retry_failed: Some(true),
        })
        .expect("retry preview");
    let retry_target = &preview.targets[0];
    assert_eq!(retry_target.reusable_units, 1);
    assert_eq!(retry_target.pending_units, total_frames as u64 - 1);
    let retried = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-b",
        Some(vec![a_id.clone()]),
        true,
        None,
    );
    let retry_job = &retried.targets[0].submit;
    assert_eq!(retry_job.unit_count, total_frames as u64 - 1);
    assert_eq!(retry_job.reused_count, 1);
    let retry_job_view = wait_job(&mut ws.admin, &retry_job.job_id);
    assert_eq!(
        retry_job_view.status,
        JobStatus::Succeeded,
        "{retry_job_view:?}"
    );
    wait_until("new space complete", Duration::from_secs(10), || {
        let db = open_db(&ws.library);
        let vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-b'
                   AND model = 'model-b' AND model_version = '2'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (vectors == total_frames).then_some(())
    });
    let new_head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "stub-b".to_string(),
                expected_generation: Some(1),
                allow_partial: None,
            },
            None,
        )
        .expect("activate recovered new space");
    assert_eq!(new_head.active.provider_id, "stub-b");
    assert_eq!(new_head.active.generation, 2);
    let new_space_id = new_head.active.space_id.clone();
    assert_eq!(
        new_head
            .previous
            .as_ref()
            .map(|previous| previous.provider_id.as_str()),
        Some("stub-a")
    );
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("灰白".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("new head search");
    assert_eq!(
        search.retrieval.coverage.visual_space_id.as_deref(),
        Some(new_space_id.as_str())
    );
    assert_eq!(search.retrieval.coverage.visual_head_generation, Some(2));
    assert!(!search.items.is_empty());
    {
        let db = open_db(&ws.library);
        let old_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_vectors, total_frames);
    }
    let _ = switch_job_id;
}

#[test]
fn switch_provider_failure_timeout_and_identity_change() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_HTTP_TIMEOUT_MS", "120")]);
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server_a = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "stub-a",
        &server_a.endpoint,
        "model-a",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    set_settings(&mut ws.admin, "UTC", 200, 1);
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("stub-a"),
        true,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        vec![d_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "stub-a".to_string(),
                expected_generation: None,
                allow_partial: None,
            },
            None,
        )
        .expect("activate old head");
    let old_space_id = head.active.space_id.clone();

    // HTTP 500 failures produce stable provider_http_status failures.
    let fail_server = StubServer::start();
    fail_server.config.lock().unwrap().fail_tasks = vec!["visual_embedding".to_string()];
    fail_server.config.lock().unwrap().fail_limit = usize::MAX;
    configure_provider(
        &mut ws.admin,
        "stub-fail",
        &fail_server.endpoint,
        "model-fail",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-fail",
        Some(vec![d_id.clone()]),
        false,
        None,
    );
    let fail_job = wait_job(&mut ws.admin, &submitted.targets[0].submit.job_id);
    assert_eq!(fail_job.status, JobStatus::Failed, "{fail_job:?}");
    {
        let db = open_db(&ws.library);
        let error_json: String = db
            .query_row(
                "SELECT error_json FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-fail'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let error: shiori_api::AnalysisUnitError = serde_json::from_str(&error_json).unwrap();
        assert_eq!(error.reason, "provider_http_status");
        assert_eq!(error.http_status, Some(500));
    }

    // Timed-out provider calls fail with provider_timeout without changing the head.
    let slow_server = StubServer::start();
    slow_server.set_delay(400);
    configure_provider(
        &mut ws.admin,
        "stub-slow",
        &slow_server.endpoint,
        "model-slow",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-slow",
        Some(vec![d_id.clone()]),
        false,
        None,
    );
    let slow_job = wait_job(&mut ws.admin, &submitted.targets[0].submit.job_id);
    assert_eq!(slow_job.status, JobStatus::Failed, "{slow_job:?}");
    {
        let db = open_db(&ws.library);
        let error_json: String = db
            .query_row(
                "SELECT error_json FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-slow'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let error: shiori_api::AnalysisUnitError = serde_json::from_str(&error_json).unwrap();
        assert_eq!(error.reason, "provider_timeout");
    }

    // Changing provider identity while a pinned unit is in flight fails the
    // pinned work with provider_changed and never writes the new provider space.
    ws.restart(&[("SHIORI_TEST_HTTP_TIMEOUT_MS", "2000")]);
    let extra = ws.import_codes(&[SampleCode::A]);
    let a_id = extra[&SampleCode::A].asset_id.clone();
    let identity_server = StubServer::start();
    identity_server.set_delay(250);
    configure_provider(
        &mut ws.admin,
        "stub-chg",
        &identity_server.endpoint,
        "model-chg",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-chg",
        Some(vec![a_id.clone()]),
        false,
        None,
    );
    wait_until("pinned chg unit running", Duration::from_secs(10), || {
        let db = open_db(&ws.library);
        let running: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-chg' AND status = 'running'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (running >= 1).then_some(())
    });
    configure_provider(
        &mut ws.admin,
        "stub-chg",
        &identity_server.endpoint,
        "model-chg-v2",
        "2",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    wait_until(
        "identity-changed units settle",
        Duration::from_secs(10),
        || {
            let db = open_db(&ws.library);
            let active: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-chg' AND status IN ('queued', 'running')",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            (active == 0).then_some(())
        },
    );
    {
        let db = open_db(&ws.library);
        let v2_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-chg'
                   AND model = 'model-chg-v2' AND model_version = '2'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let v1_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-chg'
                   AND model = 'model-chg' AND model_version = '1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(v2_vectors, 0, "misconfigured new space must stay empty");
        assert!(
            v1_vectors <= 1,
            "late result stays in old identity space only"
        );
        let mut statement = db
            .prepare(
                "SELECT status, error_json FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-chg'",
            )
            .unwrap();
        let rows: Vec<(String, String)> = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(!rows.is_empty());
        for (status, error_json) in rows {
            assert!(matches!(status.as_str(), "failed" | "skipped"), "{status}");
            let error: shiori_api::AnalysisUnitError = serde_json::from_str(&error_json).unwrap();
            assert_eq!(error.reason, "provider_changed", "{error:?}");
        }
    }
    let _ = submitted;

    // The old head remains active and searchable after all failures.
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status after failures");
    let head_view = status
        .heads
        .iter()
        .find(|head| head.task_kind == TaskKind::VisualEmbedding)
        .and_then(|head| head.head.as_ref())
        .expect("head unchanged");
    assert_eq!(head_view.active.provider_id, "stub-a");
    assert_eq!(head_view.active.generation, 1);
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("灰白".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("old search after provider failures");
    assert!(!search.items.is_empty());
    assert_eq!(
        search.retrieval.coverage.visual_space_id.as_deref(),
        Some(old_space_id.as_str())
    );
}

#[test]
fn switch_cancel_queued_and_running_pinned_work() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::A]);
    let a_id = assets[&SampleCode::A].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "stub-b",
        &server.endpoint,
        "model-b",
        "2",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    set_settings(&mut ws.admin, "UTC", 100, 1);
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("stub-b"),
        true,
    );
    // Pause scheduler ticks so the submitted switch job stays queued.
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE analysis_settings SET timezone = 'invalid' WHERE id = 1",
            [],
        )
        .unwrap();
    }
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-b",
        Some(vec![a_id.clone()]),
        false,
        None,
    );
    let queued_job_id = submitted.targets[0].submit.job_id.clone();
    let cancel = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: queued_job_id.clone(),
            reason: Some("no longer needed".to_string()),
        })
        .expect("cancel queued switch job");
    assert_eq!(cancel.previous_status, JobStatus::Queued);
    assert_eq!(cancel.status, JobStatus::Cancelled);
    assert_eq!(cancel.cancel_outcome, JobCancelOutcome::Cancelled);
    assert!(cancel.cancelled);
    assert!(cancel.published_outputs.is_empty());
    assert_eq!(cancel.reason.as_deref(), Some("no longer needed"));
    {
        let db = open_db(&ws.library);
        let status: String = db
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                rusqlite::params![queued_job_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "cancelled");
        let skipped: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND status = 'skipped' AND error_json LIKE '%job_cancelled%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(skipped, 7);
        let vectors: i64 = db
            .query_row("SELECT COUNT(*) FROM analysis_vectors", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(vectors, 0);
        let history: Vec<String> = db
            .prepare("SELECT kind FROM job_history WHERE job_id = ?1 ORDER BY seq")
            .unwrap()
            .query_map(rusqlite::params![queued_job_id], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(history.contains(&"cancelled".to_string()), "{history:?}");
    }
    assert_eq!(
        server.calls_with_task_model("visual_embedding", "model-b"),
        0
    );
    {
        let db = open_db(&ws.library);
        let heads: i64 = db
            .query_row("SELECT COUNT(*) FROM analysis_index_heads", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(heads, 0, "cancelled build must not change the head");
    }

    // Restoring the scheduler and resubmitting the pinned switch build works.
    set_settings(&mut ws.admin, "UTC", 100, 1);
    let resumed = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-b",
        Some(vec![a_id.clone()]),
        true,
        None,
    );
    let resumed_job = wait_job(&mut ws.admin, &resumed.targets[0].submit.job_id);
    assert_eq!(resumed_job.status, JobStatus::Succeeded, "{resumed_job:?}");
    let head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "stub-b".to_string(),
                expected_generation: None,
                allow_partial: None,
            },
            None,
        )
        .expect("activate after cancelled/resumed build");
    assert_eq!(head.active.provider_id, "stub-b");
    assert_eq!(head.active.generation, 1);
    let space_b = head.active.space_id.clone();
    let baseline_calls = server.calls_with_task_model("visual_embedding", "model-b");
    assert_eq!(baseline_calls, 7);

    // Running switch job: cancel requests cooperative stop; queued pinned
    // units are skipped, the in-flight result settles, and the head is unchanged.
    configure_provider(
        &mut ws.admin,
        "stub-a",
        &server.endpoint,
        "model-a",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    server.set_delay(250);
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "stub-a",
        Some(vec![a_id.clone()]),
        false,
        None,
    );
    let running_job_id = submitted.targets[0].submit.job_id.clone();
    wait_until(
        "pinned stub-a unit running",
        Duration::from_secs(10),
        || {
            let db = open_db(&ws.library);
            let running: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-a' AND status = 'running'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let job_running: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM jobs WHERE job_id = ?1 AND status = 'running'",
                    [&running_job_id],
                    |row| row.get(0),
                )
                .unwrap();
            (running >= 1 && job_running == 1).then_some(())
        },
    );
    let cancel_running = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: running_job_id.clone(),
            reason: Some("stop rebuilding".to_string()),
        })
        .expect("cancel running switch job");
    assert_eq!(cancel_running.previous_status, JobStatus::Running);
    assert_eq!(cancel_running.status, JobStatus::Running);
    assert_eq!(
        cancel_running.cancel_outcome,
        JobCancelOutcome::CancelRequested
    );
    assert!(!cancel_running.cancelled);
    let final_job = wait_job(&mut ws.admin, &running_job_id);
    assert_eq!(final_job.status, JobStatus::Cancelled, "{final_job:?}");
    server.set_delay(0);
    {
        let db = open_db(&ws.library);
        let skipped: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-a' AND status = 'skipped'
                   AND error_json LIKE '%job_cancelled%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let succeeded: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'stub-a' AND status = 'succeeded'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'stub-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(skipped, 6);
        assert_eq!(succeeded, 1);
        assert_eq!(vectors, 1, "in-flight settled output is preserved");
        let history: Vec<String> = db
            .prepare("SELECT kind FROM job_history WHERE job_id = ?1 ORDER BY seq")
            .unwrap()
            .query_map(rusqlite::params![running_job_id], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            history.contains(&"cancel_requested".to_string()),
            "{history:?}"
        );
        assert!(history.contains(&"cancelled".to_string()), "{history:?}");
    }
    assert_eq!(
        server.calls_with_task_model("visual_embedding", "model-a"),
        1,
        "cancelled queued units must not be dispatched"
    );
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status after running cancel");
    let head_view = status
        .heads
        .iter()
        .find(|head| head.task_kind == TaskKind::VisualEmbedding)
        .and_then(|head| head.head.as_ref())
        .expect("head unchanged");
    assert_eq!(head_view.active.provider_id, "stub-b");
    assert_eq!(head_view.active.generation, 1);
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search after cancellation");
    assert_eq!(
        search.retrieval.coverage.visual_space_id.as_deref(),
        Some(space_b.as_str())
    );
    // Head-switch cancellation idempotence: repeating cancel is stable.
    let again = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: queued_job_id,
            reason: None,
        })
        .expect("cancel already cancelled");
    assert_eq!(again.cancel_outcome, JobCancelOutcome::AlreadyCancelled);
    assert!(again.cancelled);
}

#[test]
fn provider_identity_update_synchronizes_active_head_and_degrades_explicitly() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "stub",
        &server.endpoint,
        "model-old",
        "1",
        vec![TaskKind::TextEmbedding],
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
        Some("stub"),
        true,
    );
    let job = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![d_id.clone()],
        false,
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let pre_switch = submit_switch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        "stub",
        Some(vec![d_id.clone()]),
        false,
        None,
    );
    let pre_switch_job_id = pre_switch.targets[0].submit.job_id.clone();
    let _ = wait_job(&mut ws.admin, &pre_switch_job_id);
    let head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::TextEmbedding,
                provider_id: "stub".to_string(),
                expected_generation: None,
                allow_partial: None,
            },
            None,
        )
        .expect("activate");
    let old_space = head.active.space_id.clone();
    assert_eq!(head.active.generation, 1);
    assert_eq!(
        head.active.switch_job_id.as_deref(),
        Some(pre_switch_job_id.as_str())
    );
    let generation_before = ws
        .admin
        .server_info()
        .expect("server info")
        .index_generation;

    // Changing the provider model/version synchronizes the active head identity
    // and generation instead of silently querying the stale space.
    configure_provider(
        &mut ws.admin,
        "stub",
        &server.endpoint,
        "model-new",
        "2",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    let info = ws.admin.server_info().expect("server info after update");
    assert!(info.index_generation > generation_before);
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status after provider identity update");
    let head_status = status
        .heads
        .iter()
        .find(|head| head.task_kind == TaskKind::TextEmbedding)
        .expect("text head status");
    let head_view = head_status.head.as_ref().expect("head still exists");
    assert_eq!(head_view.active.provider_id, "stub");
    assert_eq!(head_view.active.model, "model-new");
    assert_eq!(head_view.active.model_version, "2");
    assert_eq!(head_view.active.generation, 2);
    assert_ne!(head_view.active.space_id, old_space);
    assert!(
        head_view.active.switch_job_id.is_none(),
        "identity synchronization must clear the stale switch job reference"
    );
    assert!(head_status.previous_coverage.is_none());
    {
        let db = open_db(&ws.library);
        let event_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM events
                 WHERE event_type = 'analysis.index_head_changed'
                   AND data_json LIKE '%provider_sync%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(event_count, 1);
        let old_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'text_embedding' AND provider_id = 'stub'
                   AND model = 'model-old' AND model_version = '1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_vectors, 1, "old model space data stays retained");
    }
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("qqqnomatch".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search after identity sync");
    assert_eq!(
        search.retrieval.coverage.text_space_id.as_deref(),
        Some(head_view.active.space_id.as_str())
    );
    assert_eq!(search.retrieval.coverage.text_head_generation, Some(2));
    assert_eq!(search.retrieval.coverage.text_vector_indexed, 0);
    assert!(
        search
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("no valid text vectors"))
    );

    // Removing the head provider leaves the head in place and degrades search
    // with notes rather than falling back to a different provider.
    ws.admin
        .analysis_provider_remove(
            &RemoveAnalysisProviderParams {
                provider_id: "stub".to_string(),
            },
            None,
        )
        .expect("remove provider");
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status after removal");
    let head_status = status
        .heads
        .iter()
        .find(|head| head.task_kind == TaskKind::TextEmbedding)
        .expect("text head status");
    assert_eq!(
        head_status
            .head
            .as_ref()
            .map(|head| head.active.provider_id.as_str()),
        Some("stub")
    );
    let capabilities = ws
        .admin
        .analysis_capabilities(&AnalysisCapabilitiesParams {})
        .expect("capabilities");
    let task_view = capabilities
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::TextEmbedding)
        .expect("text task view");
    assert_eq!(task_view.provider_state, "missing");
    let downgraded = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("灰白".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search with missing head provider");
    assert!(
        !downgraded.items.is_empty(),
        "lexical search must stay available"
    );
    assert!(
        downgraded
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("provider_missing")
                || note.contains("vector provider is missing")),
        "notes: {:?}",
        downgraded.retrieval.notes
    );
}

fn pause_scheduler(library: &std::path::Path) {
    let db = open_db(library);
    db.execute(
        "UPDATE analysis_settings SET timezone = 'invalid' WHERE id = 1",
        [],
    )
    .unwrap();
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

#[test]
fn search_notes_report_each_modality_head_degradation() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "text-p",
        &server.endpoint,
        "text-m",
        "1",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    configure_provider(
        &mut ws.admin,
        "visual-p",
        &server.endpoint,
        "visual-m",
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
        Some("text-p"),
        true,
    );
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("visual-p"),
        true,
    );
    assert_eq!(
        submit_batch(
            &mut ws.admin,
            TaskKind::TextEmbedding,
            vec![d_id.clone()],
            false,
        )
        .status,
        JobStatus::Succeeded
    );
    assert_eq!(
        submit_batch(
            &mut ws.admin,
            TaskKind::VisualEmbedding,
            vec![d_id.clone()],
            false,
        )
        .status,
        JobStatus::Succeeded
    );
    for (task, provider) in [
        (TaskKind::TextEmbedding, "text-p"),
        (TaskKind::VisualEmbedding, "visual-p"),
    ] {
        ws.admin
            .analysis_switch_activate(
                &AnalysisSwitchActivateParams {
                    task_kind: task,
                    provider_id: provider.to_string(),
                    expected_generation: None,
                    allow_partial: None,
                },
                None,
            )
            .expect("activate head");
    }
    let search = |admin: &mut ApiClient| {
        admin
            .assets_search(&SearchParams {
                query: Some("灰白".to_string()),
                filters: SearchFilters::default(),
                limit: Some(10),
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("search")
    };

    configure_provider(
        &mut ws.admin,
        "text-p",
        &server.endpoint,
        "text-m",
        "1",
        vec![TaskKind::TextEmbedding],
        1,
        false,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    let disabled = search(&mut ws.admin);
    assert!(
        !disabled.items.is_empty(),
        "lexical results must stay available"
    );
    assert!(disabled.retrieval.notes.iter().any(|note| {
        note.contains("text vector query embedding unavailable: provider_disabled")
    }));
    assert!(
        !disabled
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("semantic vectors are not configured")),
        "notes: {:?}",
        disabled.retrieval.notes
    );
    assert!(
        !disabled
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("visual vector query embedding unavailable")),
        "notes: {:?}",
        disabled.retrieval.notes
    );

    ws.admin
        .analysis_provider_remove(
            &RemoveAnalysisProviderParams {
                provider_id: "text-p".to_string(),
            },
            None,
        )
        .expect("remove text provider");
    let removed = search(&mut ws.admin);
    assert!(
        !removed.items.is_empty(),
        "lexical results must stay available"
    );
    assert!(removed.retrieval.notes.iter().any(|note| {
        note.contains("text vector query embedding unavailable: provider_missing")
    }));
    assert!(
        !removed
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("semantic vectors are not configured")),
        "notes: {:?}",
        removed.retrieval.notes
    );
}

#[test]
fn index_status_expands_shared_image_text_space_tasks_and_usage() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "shared",
        &server.endpoint,
        "shared-m",
        "1",
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
        2,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        true,
    );
    set_settings(&mut ws.admin, "UTC", 100, 2);
    set_policy(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("shared"),
        true,
    );
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        Some("shared"),
        true,
    );
    assert_eq!(
        submit_batch(
            &mut ws.admin,
            TaskKind::TextEmbedding,
            vec![d_id.clone()],
            false,
        )
        .status,
        JobStatus::Succeeded
    );
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("灰白".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("shared space search");
    assert!(!search.items.is_empty());
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("status");
    let space = status
        .spaces
        .iter()
        .find(|space| space.provider_id == "shared" && space.model == "shared-m")
        .expect("shared space");
    assert!(space.shared_image_text_space);
    assert!(space.active);
    assert_eq!(
        space.tasks,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding]
    );
    assert_eq!(space.dimensions, vec![4]);
    assert!(space.dimension_consistent);
    let coverage_tasks: Vec<TaskKind> = space
        .coverage
        .iter()
        .map(|coverage| coverage.task_kind)
        .collect();
    assert_eq!(
        coverage_tasks,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding]
    );
    let text_coverage = space
        .coverage
        .iter()
        .find(|coverage| coverage.task_kind == TaskKind::TextEmbedding)
        .expect("text coverage");
    assert_eq!(text_coverage.covered_assets, 1);
    let visual_coverage = space
        .coverage
        .iter()
        .find(|coverage| coverage.task_kind == TaskKind::VisualEmbedding)
        .expect("visual coverage");
    assert_eq!(visual_coverage.covered_assets, 0);
    assert_eq!(visual_coverage.pending_assets, 1);
    assert_eq!(space.usage.total_calls, 2);
    assert_eq!(space.usage.succeeded_calls, 2);
    assert_eq!(space.usage.external_calls, 2);
    assert_eq!(space.usage.local_calls, 0);
    assert_eq!(space.usage.external_cost_cents, 4);
    assert_eq!(space.usage.cost_cents, 4);
}

#[test]
fn retry_failed_creates_new_unit_when_cancelled_target_changed() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::A, SampleCode::D]);
    let a_id = assets[&SampleCode::A].asset_id.clone();
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "p",
        &server.endpoint,
        "model-one",
        "1",
        vec![TaskKind::TextEmbedding],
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
        Some("p"),
        true,
    );
    pause_scheduler(&ws.library);

    // Provider identity changes after a queued job is cancelled.
    let first = ws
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
        .expect("submit first");
    ws.admin
        .jobs_cancel(&CancelJobParams {
            job_id: first.job_id.clone(),
            reason: Some("restart later".to_string()),
        })
        .expect("cancel first");
    configure_provider(
        &mut ws.admin,
        "p",
        &server.endpoint,
        "model-two",
        "2",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    set_settings(&mut ws.admin, "UTC", 100, 2);
    let retried = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![d_id.clone()],
        true,
    );
    assert_eq!(retried.status, JobStatus::Succeeded, "{retried:?}");
    assert_eq!(
        server.calls_with_task_model("text_embedding", "model-two"),
        1
    );
    {
        let db = open_db(&ws.library);
        let rows: Vec<(String, Option<String>, Option<String>)> = db
            .prepare(
                "SELECT status, error_json, model FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND asset_id = ?1
                 ORDER BY unit_id ASC",
            )
            .unwrap()
            .query_map(rusqlite::params![d_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].0, "skipped");
        assert!(
            rows[0]
                .1
                .as_deref()
                .is_some_and(|error| error.contains("job_cancelled"))
        );
        assert_eq!(rows[1].0, "succeeded");
        assert_eq!(rows[1].2.as_deref(), Some("model-two"));
    }

    // Input digest changes after a queued job is cancelled.
    pause_scheduler(&ws.library);
    let second = ws
        .admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::TextEmbedding,
                asset_ids: Some(vec![a_id.clone()]),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(false),
            },
            None,
        )
        .expect("submit second");
    ws.admin
        .jobs_cancel(&CancelJobParams {
            job_id: second.job_id.clone(),
            reason: Some("change input later".to_string()),
        })
        .expect("cancel second");
    let updated = ws
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        summary: Some("input digest changed after cancellation".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update input metadata");
    assert_eq!(updated.items[0].status, UpdateMetadataItemStatus::Updated);
    set_settings(&mut ws.admin, "UTC", 100, 2);
    let retried = submit_batch(
        &mut ws.admin,
        TaskKind::TextEmbedding,
        vec![a_id.clone()],
        true,
    );
    assert_eq!(retried.status, JobStatus::Succeeded, "{retried:?}");
    {
        let db = open_db(&ws.library);
        let rows: Vec<(String, Option<String>)> = db
            .prepare(
                "SELECT status, error_json FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND asset_id = ?1
                 ORDER BY unit_id ASC",
            )
            .unwrap()
            .query_map(rusqlite::params![a_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].0, "skipped");
        assert!(
            rows[0]
                .1
                .as_deref()
                .is_some_and(|error| error.contains("job_cancelled"))
        );
        assert_eq!(rows[1].0, "succeeded");
    }
}

#[test]
fn queued_retarget_matches_provider_identity_when_providers_coexist() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "p1",
        &server.endpoint,
        "model-one",
        "1",
        vec![TaskKind::TextEmbedding],
        1,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    configure_provider(
        &mut ws.admin,
        "p2",
        &server.endpoint,
        "model-two",
        "2",
        vec![TaskKind::TextEmbedding],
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
        Some("p1"),
        true,
    );
    pause_scheduler(&ws.library);
    let first = ws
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
        .expect("submit p1");
    let _ = first;
    let (unit_p1_id, unit_p1_digest) = {
        let db = open_db(&ws.library);
        db.query_row(
            "SELECT unit_id, input_digest FROM analysis_units
             WHERE task_kind = 'text_embedding' AND asset_id = ?1
               AND provider_pinned = 0 ORDER BY unit_id ASC LIMIT 1",
            rusqlite::params![d_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .unwrap()
    };
    let unit_p2_id = {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json,
                provider_id, model, model_version, job_id,
                created_at, updated_at, started_at, finished_at, provider_pinned
             ) VALUES ('text_embedding', ?1, ?2, '', 'other-provider-digest',
                       'manual', 'queued', NULL, 0, NULL,
                       'p2', 'model-two', '2', NULL,
                       '2026-12-23T10:00:00Z', '2026-12-23T10:00:00Z', NULL, NULL, 0)",
            rusqlite::params![d_id, assets[&SampleCode::D].version_id],
        )
        .unwrap();
        db.query_row("SELECT last_insert_rowid()", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    // Change the input digest so the target identity already has a queued
    // unit with a different digest while the p2 row is newer.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: d_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        summary: Some("changed input for queued retarget".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update metadata");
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
        .expect("resubmit p1 target");
    let _ = submitted;
    {
        let db = open_db(&ws.library);
        let p1_row: (String, String, String, String) = db
            .query_row(
                "SELECT provider_id, model, model_version, input_digest
                 FROM analysis_units WHERE unit_id = ?1",
                rusqlite::params![unit_p1_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(p1_row.0, "p1");
        assert_eq!(p1_row.1, "model-one");
        assert_eq!(p1_row.2, "1");
        assert_ne!(
            p1_row.3, unit_p1_digest,
            "same identity queued row updates in place"
        );
        let p2_row: (String, String, String, String) = db
            .query_row(
                "SELECT provider_id, model, model_version, input_digest
                 FROM analysis_units WHERE unit_id = ?1",
                rusqlite::params![unit_p2_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            p2_row,
            (
                "p2".to_string(),
                "model-two".to_string(),
                "2".to_string(),
                "other-provider-digest".to_string()
            )
        );
    }
    set_settings(&mut ws.admin, "UTC", 100, 2);
    wait_until(
        "queued retarget job settles",
        Duration::from_secs(10),
        || {
            let db = open_db(&ws.library);
            let queued: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND asset_id = ?1
                   AND status IN ('queued', 'running')",
                    rusqlite::params![d_id],
                    |row| row.get(0),
                )
                .unwrap();
            (queued == 0).then_some(())
        },
    );
    assert_eq!(
        server.calls_with_task_model("text_embedding", "model-one"),
        1
    );
    assert_eq!(
        server.calls_with_task_model("text_embedding", "model-two"),
        0
    );
}

#[test]
fn pinned_missing_provider_reports_provider_missing_wait_reason() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "pin-b",
        &server.endpoint,
        "model-b",
        "2",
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
        TaskKind::VisualEmbedding,
        true,
        AnalysisTrigger::Manual,
        None,
        None,
        false,
    );
    pause_scheduler(&ws.library);
    let submitted = submit_switch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "pin-b",
        Some(vec![d_id.clone()]),
        false,
        None,
    );
    let _ = submitted;
    ws.admin
        .analysis_provider_remove(
            &RemoveAnalysisProviderParams {
                provider_id: "pin-b".to_string(),
            },
            None,
        )
        .expect("remove pinned provider");
    set_settings(&mut ws.admin, "UTC", 100, 2);
    wait_until(
        "pinned missing provider wait",
        Duration::from_secs(10),
        || {
            let db = open_db(&ws.library);
            let wait: Option<String> = db
                .query_row(
                    "SELECT wait_reason FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND provider_pinned = 1
                   AND provider_id = 'pin-b' AND status = 'queued'
                 ORDER BY unit_id ASC LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .ok();
            (wait.as_deref() == Some("provider_missing")).then_some(())
        },
    );
    assert_eq!(server.calls_with_task("visual_embedding"), 0);
}

#[test]
fn search_retries_when_head_changes_during_query_call() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "stub",
        &server.endpoint,
        "model-old",
        "1",
        vec![TaskKind::TextEmbedding],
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
        Some("stub"),
        true,
    );
    assert_eq!(
        submit_batch(
            &mut ws.admin,
            TaskKind::TextEmbedding,
            vec![d_id.clone()],
            false,
        )
        .status,
        JobStatus::Succeeded
    );
    let head = ws
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::TextEmbedding,
                provider_id: "stub".to_string(),
                expected_generation: None,
                allow_partial: None,
            },
            None,
        )
        .expect("activate head");
    let old_space = head.active.space_id.clone();
    assert_eq!(head.active.generation, 1);
    server.set_delay(600);
    let calls = server.config.clone();
    let runtime = ws.runtime.clone();
    let endpoint = server.endpoint.clone();
    let updater = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let count = calls
                .lock()
                .unwrap()
                .calls
                .iter()
                .filter(|call| {
                    call.get("task_kind").and_then(Value::as_str) == Some("query_embedding")
                })
                .count();
            if count >= 1 {
                break;
            }
            assert!(Instant::now() < deadline, "query call never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut admin = ApiClient::connect_admin(&runtime).expect("connect admin");
        configure_provider(
            &mut admin,
            "stub",
            &endpoint,
            "model-new",
            "2",
            vec![TaskKind::TextEmbedding],
            1,
            true,
            AnalysisProviderDeployment::External,
            Vec::new(),
            false,
        );
    });
    let result = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("zzz_nomatch_token".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search survives head change");
    updater.join().expect("updater thread");
    assert_eq!(
        server.calls_with_task("query_embedding"),
        1,
        "retry reloads the new head and finds no vectors for the new space"
    );
    assert_eq!(
        result.retrieval.coverage.text_head_generation,
        Some(2),
        "result must reflect the rechecked head generation"
    );
    assert_ne!(
        result.retrieval.coverage.text_space_id.as_deref(),
        Some(old_space.as_str())
    );
    assert_eq!(result.retrieval.coverage.text_vector_indexed, 0);
    assert_eq!(
        result.index_generation,
        ws.admin.server_info().expect("info").index_generation
    );
}

#[test]
fn compare_retries_when_head_identity_changes_during_query_call() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let server = StubServer::start();
    configure_provider(
        &mut ws.admin,
        "good",
        &server.endpoint,
        "model-good",
        "1",
        vec![TaskKind::TextEmbedding],
        3,
        true,
        AnalysisProviderDeployment::External,
        Vec::new(),
        false,
    );
    configure_provider(
        &mut ws.admin,
        "empty",
        &server.endpoint,
        "model-empty",
        "1",
        vec![TaskKind::TextEmbedding],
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
        Some("good"),
        true,
    );
    assert_eq!(
        submit_batch(
            &mut ws.admin,
            TaskKind::TextEmbedding,
            vec![d_id.clone()],
            false,
        )
        .status,
        JobStatus::Succeeded
    );
    ws.admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::TextEmbedding,
                provider_id: "good".to_string(),
                expected_generation: None,
                allow_partial: None,
            },
            None,
        )
        .expect("activate head");
    server.set_delay(600);
    let calls = server.config.clone();
    let runtime = ws.runtime.clone();
    let endpoint = server.endpoint.clone();
    let updater = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let count = calls
                .lock()
                .unwrap()
                .calls
                .iter()
                .filter(|call| {
                    call.get("task_kind").and_then(Value::as_str) == Some("query_embedding")
                })
                .count();
            if count >= 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "compare query call never started"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut admin = ApiClient::connect_admin(&runtime).expect("connect admin");
        configure_provider(
            &mut admin,
            "good",
            &endpoint,
            "model-good-v2",
            "2",
            vec![TaskKind::TextEmbedding],
            3,
            true,
            AnalysisProviderDeployment::External,
            Vec::new(),
            false,
        );
        set_policy(
            &mut admin,
            TaskKind::TextEmbedding,
            true,
            AnalysisTrigger::Manual,
            None,
            Some("good"),
            false,
        );
    });
    let result = ws
        .admin
        .analysis_index_compare(&AnalysisCompareParams {
            task_kind: TaskKind::TextEmbedding,
            from: AnalysisCompareSelector {
                provider_id: Some("good".to_string()),
                generation: None,
                head: None,
            },
            to: AnalysisCompareSelector {
                provider_id: Some("empty".to_string()),
                generation: None,
                head: None,
            },
            samples: vec![AnalysisCompareSample {
                id: Some("q1".to_string()),
                query: "zzz_nomatch_token".to_string(),
                filters: SearchFilters::default(),
                expected_asset_ids: Some(vec![d_id.clone()]),
                must_exclude_asset_ids: None,
                no_result: None,
            }],
            limit: Some(5),
        })
        .expect("compare survives head change");
    updater.join().expect("updater thread");
    let notes = &result.from_metrics.per_query[0].notes;
    assert!(
        notes.iter().any(|note| note.contains("provider_changed")),
        "compare retry must report the changed provider identity: {notes:?}"
    );
    assert!(
        !notes
            .iter()
            .any(|note| note.contains("outbound_not_authorized")),
        "target state must precede outbound authorization: {notes:?}"
    );
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams::default())
        .expect("head status");
    let head_view = status
        .heads
        .iter()
        .find(|head| head.task_kind == TaskKind::TextEmbedding)
        .and_then(|head| head.head.as_ref())
        .expect("head synced");
    assert_eq!(head_view.active.model, "model-good-v2");
    assert_eq!(head_view.active.generation, 2);
}

#[test]
fn schema_v15_rows_migrate_to_v16_with_external_and_pinned_defaults() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let version_id = assets[&SampleCode::D].version_id.clone();
    ws.stop();
    {
        let db = open_db(&ws.library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS analysis_index_heads;
             DROP INDEX IF EXISTS idx_analysis_units_active_target;
             DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
             ALTER TABLE analysis_providers DROP COLUMN deployment;
             ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;
             ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;
             ALTER TABLE analysis_outbound_log DROP COLUMN external;
             ALTER TABLE analysis_usage DROP COLUMN external;
             CREATE UNIQUE INDEX idx_analysis_units_active_target
                 ON analysis_units(
                     task_kind, asset_id, version_id, frame_key, input_digest,
                     COALESCE(provider_id, ''), COALESCE(model, ''), COALESCE(model_version, '')
                 )
                 WHERE status IN ('queued', 'running');
             CREATE UNIQUE INDEX idx_analysis_units_queued_scope
                 ON analysis_units(task_kind, asset_id, version_id, frame_key)
                 WHERE status = 'queued';
             DROP TABLE IF EXISTS asset_rights_history;
             DROP TABLE IF EXISTS asset_rights;
             DROP TABLE IF EXISTS access_rules;
             DELETE FROM settings WHERE key = \'access_generation\';
             DROP TABLE IF EXISTS content_units;
             DROP TABLE IF EXISTS content_profiles;
             DROP TABLE IF EXISTS media_frames;
             DROP TABLE IF EXISTS timed_tracks;
             DROP TABLE IF EXISTS media_checkpoints;
             CREATE TABLE assets_downgraded AS SELECT * FROM assets;
             CREATE UNIQUE INDEX idx_assets_downgraded_pk ON assets_downgraded(asset_id);
             DROP TABLE assets;
             ALTER TABLE assets_downgraded RENAME TO assets;
             CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
             CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);
             DROP TABLE IF EXISTS asset_classes;
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade catalog to v15");
        db.execute(
            "INSERT INTO analysis_providers(
                provider_id, kind, endpoint, model, version, capabilities_json,
                cost_cents_per_call, api_key_env, enabled, created_at, updated_at
             ) VALUES ('legacy-provider', 'http_json', 'http://127.0.0.1:1/analyze',
                       'legacy-model', '1', '[\"text_embedding\"]', 7, NULL, 1,
                       '2026-12-23T10:00:00Z', '2026-12-23T10:00:00Z')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, attempts, provider_id, model, model_version,
                created_at, updated_at, started_at, finished_at
             ) VALUES ('text_embedding', ?1, ?2, '', 'legacy-digest', 'manual',
                       'succeeded', 1, 'legacy-provider', 'legacy-model', '1',
                       '2026-12-23T10:00:00Z', '2026-12-23T10:00:01Z',
                       '2026-12-23T10:00:00Z', '2026-12-23T10:00:01Z')",
            rusqlite::params![d_id, version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_usage(
                day, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, cost_cents,
                status, created_at, settled_at, failure_reason
             ) VALUES ('2026-12-23', NULL, 1, 'text_embedding', ?1, ?2, '',
                       'legacy-provider', 'legacy-model', '1', 'legacy-digest', 7,
                       'succeeded', '2026-12-23T10:00:01Z', '2026-12-23T10:00:02Z', NULL)",
            rusqlite::params![d_id, version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_outbound_log(
                at, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, endpoint,
                http_status, outcome, duration_ms, request_bytes, response_bytes
             ) VALUES ('2026-12-23T10:00:01Z', NULL, 1, 'text_embedding', ?1, ?2, '',
                       'legacy-provider', 'legacy-model', '1', 'legacy-digest',
                       'http://127.0.0.1:1/analyze', 200, 'succeeded', 1, 1, 1)",
            rusqlite::params![d_id, version_id],
        )
        .unwrap();
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&std::fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(15);
    std::fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    ws.start_core(&[]);
    assert_eq!(
        ws.admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = std::fs::read_dir(ws.library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(
        backups[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v15-to-v23-")
    );
    let db = open_db(&ws.library);
    let provider: (String, String, i64, String) = db
        .query_row(
            "SELECT deployment, local_capabilities_json, shared_image_text_space, model
             FROM analysis_providers WHERE provider_id = 'legacy-provider'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        provider,
        (
            "external".to_string(),
            "[]".to_string(),
            0,
            "legacy-model".to_string()
        )
    );
    let unit: (String, String, i64) = db
        .query_row(
            "SELECT status, provider_id, provider_pinned FROM analysis_units
             WHERE input_digest = 'legacy-digest'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        unit,
        ("succeeded".to_string(), "legacy-provider".to_string(), 0)
    );
    let usage: (String, i64, i64) = db
        .query_row(
            "SELECT status, cost_cents, external FROM analysis_usage
             WHERE input_digest = 'legacy-digest'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(usage, ("succeeded".to_string(), 7, 1));
    let outbound_external: i64 = db
        .query_row(
            "SELECT external FROM analysis_outbound_log WHERE input_digest = 'legacy-digest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(outbound_external, 1);
    let heads_table: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name = 'analysis_index_heads'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(heads_table, 1);
}
