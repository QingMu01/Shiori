use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
fn manual_semantic_batch_and_coverage_smoke() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_samples(&mut admin, &samples_root);
    assert_eq!(server.call_count(), 0);

    // Default library: manual semantic preview is restricted, no calls.
    let semantic = AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: Some(vec![
            assets[&SampleCode::A].asset_id.clone(),
            assets[&SampleCode::B].asset_id.clone(),
            assets[&SampleCode::C].asset_id.clone(),
        ]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let preview = admin.analysis_batch_preview(&semantic).expect("preview");
    assert_eq!(preview.eligible_assets, 3);
    assert_eq!(preview.pending_units, 0);
    assert_eq!(preview.restricted_units, 3);
    assert_eq!(preview.estimated_calls, 0);
    assert_eq!(
        preview.wait_reason.as_deref(),
        Some("outbound_not_authorized")
    );

    configure_provider(&mut admin, &server, 2, vec![TaskKind::SemanticAnalysis]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::SemanticAnalysis,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: true,
            },
            None,
        )
        .expect("policy");

    let preview = admin.analysis_batch_preview(&semantic).expect("preview2");
    assert_eq!(preview.pending_units, 3);
    assert_eq!(preview.restricted_units, 0);
    assert_eq!(preview.estimated_calls, 3);
    assert_eq!(preview.estimated_cost_cents, 6);
    assert_eq!(preview.wait_reason, None);

    let sequences = AnalysisBatchByClassParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_class: AssetClass::FrameSequence,
        retry_failed: Some(false),
    };
    let by_class = admin
        .analysis_batch_preview_by_class(&sequences)
        .expect("class preview");
    assert_eq!(by_class, preview);
    let stills = AnalysisBatchByClassParams {
        asset_class: AssetClass::StaticImage,
        ..sequences
    };
    assert_eq!(
        admin
            .analysis_batch_preview_by_class(&stills)
            .expect("still preview")
            .eligible_assets,
        1
    );
    let invalid = expect_api_error(admin.call_value(
        "admin.analysis.batch.submit",
        json!({"task_kind": "semantic_analysis", "asset_ids": [], "asset_class": "frame_sequence"}),
        None,
    ));
    assert_eq!(invalid.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid.details["field"], "asset_class");
    assert_eq!(server.call_count(), 0);
    let submit1 = admin
        .analysis_batch_submit_by_class(&sequences, Some("by-class"))
        .expect("submit1");
    let submit2 = admin
        .analysis_batch_submit(&semantic, None)
        .expect("submit2");
    assert_eq!(submit1.job_id, submit2.job_id);
    assert_eq!(submit1.unit_count, 3);
    assert_eq!(submit1.reused_count, 0);
    let job = wait_job(&mut admin, &submit1.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "batch failed: {job:?}");
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch result: {job:?}");
    };
    assert_eq!(result.counts.total, 3);
    assert_eq!(result.counts.succeeded, 3);
    assert_eq!(
        admin
            .analysis_batch_submit_by_class(&sequences, Some("by-class"))
            .expect("class replay"),
        submit1
    );
    assert_eq!(
        admin
            .analysis_batch_preview_by_class(&sequences)
            .expect("class reuse")
            .reusable_units,
        3
    );
    assert_eq!(server.call_count(), 3);
    let calls = server.calls();
    assert!(
        calls
            .iter()
            .all(|call| call["task_kind"] == "semantic_analysis")
    );
    let a_call = calls
        .iter()
        .find(|call| call["input"]["asset_id"] == json!(assets[&SampleCode::A].asset_id))
        .expect("semantic call for asset A");
    assert!(a_call["input"]["image_base64"].as_str().unwrap().len() > 20);
    assert_eq!(
        a_call["input"]["frame_manifest"].as_array().unwrap().len(),
        7
    );

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    assert_eq!(coverage.total_active, 4);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 3);
    let semantic_cov = &coverage.tasks[0];
    assert_eq!(semantic_cov.covered_assets, 3);
    assert_eq!(semantic_cov.pending_assets, 1);

    // Results are derived suggestions only: authoritative metadata has no changes.
    let got = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: assets[&SampleCode::A].asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get asset");
    let asset = got.items[0].asset.as_ref().unwrap();
    assert_eq!(asset.metadata_revision, 1);
    assert_eq!(
        asset.metadata.fields.description.as_deref(),
        Some("向上爆发系列，灰白能量从底部向上展开。")
    );

    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 6);
    assert_eq!(usage.entries.len(), 3);

    stop_core(proc);
}

#[test]
fn provider_request_schema_auth_and_secret_and_content_leakage() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let secret = "super-secret-value-123";
    let content_marker = "CONTENT-MARKER-7f3a";
    let response_marker = "stub semantic summary";
    let (proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[("SHIORI_TEST_PROVIDER_KEY", secret)],
    );
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
    let mut writer = issue_writer(&mut admin, &runtime);
    update_summary(&mut writer, &asset_id, 1, content_marker);
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![
                    TaskKind::SemanticAnalysis,
                    TaskKind::TextEmbedding,
                    TaskKind::VisualEmbedding,
                ],
                cost_cents_per_call: 1,
                api_key_env: Some("SHIORI_TEST_PROVIDER_KEY".to_string()),
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("provider");
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(3),
            },
            None,
        )
        .expect("settings");
    for task in [
        TaskKind::SemanticAnalysis,
        TaskKind::TextEmbedding,
        TaskKind::VisualEmbedding,
    ] {
        set_policy(
            &mut admin,
            task,
            AnalysisTrigger::Manual,
            None,
            Some("stub"),
            true,
        );
    }
    let semantic_job = submit_batch(&mut admin, TaskKind::SemanticAnalysis, &asset_id, false);
    let text_job = submit_batch(&mut admin, TaskKind::TextEmbedding, &asset_id, false);
    let visual_job = submit_batch(&mut admin, TaskKind::VisualEmbedding, &asset_id, false);
    for job in [&semantic_job, &text_job, &visual_job] {
        assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    }
    let calls = server.calls();
    assert_eq!(calls.len(), 3);
    for call in &calls {
        validate_provider_request(call);
    }
    let text_call = calls
        .iter()
        .find(|call| call["task_kind"] == "text_embedding")
        .expect("text call");
    assert!(
        text_call["input"]["text"]
            .as_str()
            .unwrap()
            .contains(content_marker)
    );
    let headers = server.headers();
    assert_eq!(headers.len(), 3);
    for header in &headers {
        assert_eq!(
            header.get("authorization").map(String::as_str),
            Some(format!("Bearer {secret}").as_str())
        );
        assert_eq!(
            header.get("content-type").map(String::as_str),
            Some("application/json")
        );
    }

    let db = db_conn(&library);
    let audit_all: String = db
        .query_row(
            "SELECT COALESCE(GROUP_CONCAT(
                COALESCE(detail_json,'') || ' ' || COALESCE(resource,'') || ' ' ||
                command || ' ' || COALESCE(error_code,'') || ' ' || result
            ), '\n'), '') FROM audit_events",
            [],
            |row| row.get(0),
        )
        .unwrap_or_default();
    assert!(!audit_all.contains(secret));
    assert!(!audit_all.contains(content_marker));
    assert!(!audit_all.contains(response_marker));
    let provider_audit: String = db
        .query_row(
            "SELECT COALESCE(detail_json, '') FROM audit_events
             WHERE command = 'admin.analysis.provider.set' ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(provider_audit.contains(&server.endpoint));
    assert!(!provider_audit.contains(secret));

    let outbound_all: String = db
        .query_row(
            "SELECT COALESCE(GROUP_CONCAT(
                COALESCE(job_id,'') || ' ' || task_kind || ' ' || asset_id || ' ' ||
                version_id || ' ' || COALESCE(frame_key,'') || ' ' || provider_id || ' ' ||
                model || ' ' || model_version || ' ' || input_digest || ' ' || endpoint ||
                ' ' || outcome || ' ' || COALESCE(error_reason,'')
            ), '\n'), '') FROM analysis_outbound_log",
            [],
            |row| row.get(0),
        )
        .unwrap_or_default();
    assert_eq!(
        db.query_row::<i64, _, _>("SELECT COUNT(*) FROM analysis_outbound_log", [], |row| row
            .get(0))
            .unwrap(),
        3
    );
    assert!(!outbound_all.contains(secret));
    assert!(!outbound_all.contains(content_marker));
    assert!(!outbound_all.contains(response_marker));

    let log_text = fs::read_to_string(&log).unwrap_or_default();
    assert!(!log_text.contains(secret));
    assert!(!log_text.contains(content_marker));
    assert!(!log_text.contains(response_marker));

    let providers = admin.analysis_provider_list().expect("providers");
    assert_eq!(
        providers.providers[0].api_key_env.as_deref(),
        Some("SHIORI_TEST_PROVIDER_KEY")
    );
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    let preview = admin
        .analysis_batch_preview(&AnalysisBatchParams {
            task_kind: TaskKind::TextEmbedding,
            asset_ids: Some(vec![asset_id.clone()]),
            retry_failed: Some(false),
            asset_class: None,
            collection_id: None,
        })
        .expect("preview");
    let mut response_texts = vec![
        serde_json::to_string(&providers).unwrap(),
        serde_json::to_string(&coverage).unwrap(),
        serde_json::to_string(&usage).unwrap(),
        serde_json::to_string(&preview).unwrap(),
        serde_json::to_string(&admin.server_info().unwrap()).unwrap(),
    ];
    for job in [&semantic_job, &text_job, &visual_job] {
        response_texts.push(
            serde_json::to_string(
                &admin
                    .jobs_get(&GetJobParams {
                        job_id: job.job_id.clone(),
                    })
                    .unwrap(),
            )
            .unwrap(),
        );
    }
    for text in response_texts {
        assert!(!text.contains(secret), "secret leaked in response: {text}");
        assert!(
            !text.contains(content_marker),
            "content leaked in response: {text}"
        );
        assert!(
            !text.contains(response_marker),
            "response content leaked: {text}"
        );
    }
    stop_core(proc);
}

#[test]
fn provider_schema_failures_and_timeouts_are_stable_reasons() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_HTTP_TIMEOUT_MS", "250"),
        ],
    );
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::SemanticAnalysis, TaskKind::TextEmbedding],
    );
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(1000),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::SemanticAnalysis,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );

    let invalid_cases = [
        json!({"tags": "not-an-array", "summary": "ok"}),
        json!({"summary": "ok", "frames_seen": vec!["f00"; 65]}),
        json!({"summary": "ok", "stages": [1]}),
        json!({"summary": "ok", "stages": [{}]}),
        json!({"summary": "ok", "confidence": 1.5}),
    ];
    for response in invalid_cases {
        server.config.lock().unwrap().behavior = StubBehavior::Json(response.clone());
        let job = submit_batch(&mut admin, TaskKind::SemanticAnalysis, &asset_id, false);
        assert_eq!(job.status, JobStatus::Failed, "job: {job:?}");
        assert_eq!(single_failure_reason(&job), "provider_invalid_schema");
        let error = batch_result(&job).items[0].error.clone().unwrap();
        assert!(!error.message.contains("not-an-array"));
    }

    server.config.lock().unwrap().behavior = StubBehavior::Raw(b"not json".to_vec());
    let job = submit_batch(&mut admin, TaskKind::SemanticAnalysis, &asset_id, false);
    assert_eq!(single_failure_reason(&job), "provider_invalid_json");

    server.config.lock().unwrap().behavior =
        StubBehavior::Status(503, json!({"error": "unavailable"}));
    let job = submit_batch(&mut admin, TaskKind::SemanticAnalysis, &asset_id, false);
    assert_eq!(single_failure_reason(&job), "provider_http_status");
    assert_eq!(
        batch_result(&job).items[0]
            .error
            .as_ref()
            .unwrap()
            .http_status,
        Some(503)
    );

    server.config.lock().unwrap().behavior = StubBehavior::TooLarge;
    let job = submit_batch(&mut admin, TaskKind::SemanticAnalysis, &asset_id, false);
    assert_eq!(single_failure_reason(&job), "provider_response_too_large");

    server.config.lock().unwrap().behavior = StubBehavior::SlowDrip {
        interval_ms: 20,
        chunks: 50,
    };
    let started = Instant::now();
    let job = submit_batch(&mut admin, TaskKind::SemanticAnalysis, &asset_id, false);
    let elapsed = started.elapsed();
    assert_eq!(single_failure_reason(&job), "provider_timeout");
    assert!(
        elapsed < Duration::from_secs(3),
        "total deadline not enforced: {elapsed:?}"
    );

    // Long description is accepted (no undocumented 16384 cap), and stages are
    // validated as non-empty objects.
    let long_description = "d".repeat(20_000);
    server.config.lock().unwrap().behavior = StubBehavior::Json(json!({
        "summary": "ok",
        "description": long_description,
        "tags": ["tag"],
        "stages": [{"label": "intro"}],
        "frames_seen": ["f00"]
    }));
    let job = submit_batch(&mut admin, TaskKind::SemanticAnalysis, &asset_id, false);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");

    // Missing API key fails without an HTTP call and without consuming budget.
    server.config.lock().unwrap().behavior = StubBehavior::Auto;
    let calls_before = server.call_count();
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis, TaskKind::TextEmbedding],
                cost_cents_per_call: 1,
                api_key_env: Some("SHIORI_TEST_MISSING_KEY_ENV".to_string()),
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("provider with missing key");
    let job = submit_batch(&mut admin, TaskKind::TextEmbedding, &asset_id, false);
    assert_eq!(single_failure_reason(&job), "api_key_missing");
    assert_eq!(server.call_count(), calls_before);
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert!(usage.entries.iter().all(|entry| entry.status != "reserved"));
    stop_core(proc);
}

#[test]
fn provider_id_validation_and_idempotent_update_audit() {
    let (_tmp, library, runtime, log, _samples_root) = make_workspace();
    let server = StubServer::start();
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T10:00:00Z"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let base_params = |provider_id: &str, endpoint: &str| SetAnalysisProviderParams {
        provider_id: provider_id.to_string(),
        kind: AnalysisProviderKind::HttpJson,
        endpoint: endpoint.to_string(),
        model: "model".to_string(),
        version: "1".to_string(),
        capabilities: vec![TaskKind::TextEmbedding],
        cost_cents_per_call: 1,
        api_key_env: None,
        enabled: Some(true),

        deployment: AnalysisProviderDeployment::External,
        local_capabilities: Vec::new(),
        shared_image_text_space: false,
    };
    let unicode = admin
        .analysis_provider_set(&base_params("模型一", &server.endpoint), None)
        .expect("unicode provider id");
    assert_eq!(unicode.provider.provider_id, "模型一");
    let wide = "a".repeat(128);
    admin
        .analysis_provider_set(&base_params(&wide, &server.endpoint), None)
        .expect("128 char provider id");
    let too_long = "a".repeat(129);
    let error = expect_api_error(
        admin.analysis_provider_set(&base_params(&too_long, &server.endpoint), None),
    );
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("invalid_value")
    );
    let blank =
        expect_api_error(admin.analysis_provider_set(&base_params("   ", &server.endpoint), None));
    assert_eq!(blank.code, ErrorCode::InvalidRequest);

    let params = base_params("p1", &server.endpoint);
    let first = admin
        .analysis_provider_set(&params, None)
        .expect("provider p1");
    let first_updated = first.provider.updated_at.clone();
    let same = admin
        .analysis_provider_set(&params, None)
        .expect("same provider p1");
    assert_eq!(same.provider.updated_at, first_updated);
    let db = db_conn(&library);
    let audit_count = |db: &rusqlite::Connection| -> i64 {
        db.query_row(
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.analysis.provider.set'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    let count_after_unmodified = audit_count(&db);
    let stored_updated: String = db
        .query_row(
            "SELECT updated_at FROM analysis_providers WHERE provider_id = 'p1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored_updated, first_updated);

    let changed_endpoint = format!("{}/v2", server.endpoint);
    let changed = admin
        .analysis_provider_set(&base_params("p1", &changed_endpoint), None)
        .expect("changed endpoint");
    assert_eq!(changed.provider.endpoint, changed_endpoint);
    assert_eq!(audit_count(&db), count_after_unmodified + 1);
    let latest_audit: String = db
        .query_row(
            "SELECT detail_json FROM audit_events
             WHERE command = 'admin.analysis.provider.set' ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(latest_audit.contains(&changed_endpoint));
    assert!(!latest_audit.contains("super-secret"));
    stop_core(proc);
}

#[test]
fn dispatch_recheck_applies_provider_and_budget_changes_before_http() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_ANALYSIS_DISPATCH_DELAY_MS", "400"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::A, SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let a_id = assets[&SampleCode::A].asset_id.clone();
    configure_provider(&mut admin, &server, 2, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::TextEmbedding,
                asset_ids: Some(vec![d_id.clone()]),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("submit D");
    wait_until("reserved before dispatch recheck", || {
        let db = db_conn(&library);
        let running: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units WHERE status = 'running'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let reserved: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_usage WHERE status = 'reserved'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (running == 1 && reserved == 1).then_some(())
    });
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::TextEmbedding],
                cost_cents_per_call: 2,
                api_key_env: None,
                enabled: Some(false),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("disable provider");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].waiting.get("provider_disabled") == Some(&1),
        "provider_disabled requeue",
    );
    assert_eq!(server.call_count(), 0);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed);
    assert_eq!(
        batch_result(&job).items[0].wait_reason.as_deref(),
        Some("provider_disabled")
    );

    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::TextEmbedding],
                cost_cents_per_call: 2,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("re-enable provider");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 1,
        "re-enabled dispatch",
    );
    assert_eq!(server.call_count(), 1);

    let submit_a = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::TextEmbedding,
                asset_ids: Some(vec![a_id.clone()]),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("submit A");
    wait_until("A reserved before budget drop", || {
        let db = db_conn(&library);
        let running: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE asset_id = ?1 AND status = 'running'",
                [&a_id],
                |row| row.get(0),
            )
            .unwrap();
        let reserved: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_usage WHERE status = 'reserved'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (running == 1 && reserved == 1).then_some(())
    });
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: None,
                daily_budget_cents: Some(0),
                max_concurrency: None,
            },
            None,
        )
        .expect("drop budget");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].waiting.get("waiting_budget") == Some(&1),
        "waiting_budget requeue",
    );
    assert_eq!(server.call_count(), 1, "budget drop must prevent HTTP");
    let job_a_waiting = wait_job(&mut admin, &submit_a.job_id);
    assert_eq!(job_a_waiting.status, JobStatus::Failed);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: None,
                daily_budget_cents: Some(100),
                max_concurrency: None,
            },
            None,
        )
        .expect("restore budget");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 2,
        "restored budget dispatch",
    );
    assert_eq!(server.call_count(), 2);
    let db = db_conn(&library);
    let reserved: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_usage WHERE status = 'reserved'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reserved, 0);
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 4);
    stop_core(proc);
}

#[test]
fn dispatch_recheck_enforces_lowered_max_concurrency() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 100;
    }
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_ANALYSIS_DISPATCH_DELAY_MS", "350"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::A, SampleCode::D]);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::TextEmbedding,
                asset_ids: Some(vec![
                    assets[&SampleCode::A].asset_id.clone(),
                    assets[&SampleCode::D].asset_id.clone(),
                ]),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("submit two");
    wait_until("two reservations active", || {
        let db = db_conn(&library);
        let reserved: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_usage WHERE status = 'reserved'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (reserved == 2).then_some(())
    });
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: None,
                daily_budget_cents: None,
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("lower concurrency");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    assert_eq!(server.call_count(), 2);
    assert!(
        server.max_active() <= 1,
        "lowered max_concurrency must be enforced at dispatch"
    );
    stop_core(proc);
}
