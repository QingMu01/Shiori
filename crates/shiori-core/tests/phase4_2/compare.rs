use super::support::*;
use super::*;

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
