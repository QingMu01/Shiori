use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
fn crash_during_call_recovers_unknown_and_retry_failed() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 500;
    }
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T10:00:00Z"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let assets = import_samples(&mut admin, &samples_root);
    configure_provider(&mut admin, &server, 2, vec![TaskKind::VisualEmbedding]);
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
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let scope = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![assets[&SampleCode::D].asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let submit = admin.analysis_batch_submit(&scope, None).expect("submit");
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.call_count() == 0 {
        assert!(Instant::now() < deadline, "provider was not called");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    kill_core(proc);

    // Restart; the in-flight call is unknown/failed, never auto-retried.
    drop(server);
    let (_proc2, mut admin2) = start_core_env(&library, &runtime, &log, &env);
    let job = wait_job(&mut admin2, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "job after crash: {job:?}");
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch result");
    };
    assert_eq!(result.counts.total, 1);
    assert_eq!(result.counts.succeeded, 0);
    assert_eq!(result.counts.failed, 1);
    let error = result.items[0].error.as_ref().expect("unit error");
    assert_eq!(error.reason, "result_unknown");
    let usage = admin2
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.entries.len(), 1);
    assert_eq!(usage.entries[0].status, "unknown");
    assert_eq!(usage.spent_cents, 2);
    let coverage = admin2
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    assert_eq!(coverage.tasks[2].failed_assets, 1);
    assert_eq!(coverage.tasks[2].waiting_assets, 0);

    // Retry failed requeues the unknown unit and consumes budget again.
    let server2 = StubServer::start();
    admin2
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server2.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 2,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("provider2");
    let retry_scope = AnalysisBatchParams {
        retry_failed: Some(true),
        ..scope.clone()
    };
    let preview = admin2
        .analysis_batch_preview(&retry_scope)
        .expect("preview");
    assert_eq!(preview.pending_units, 1);
    assert_eq!(preview.reusable_units, 0);
    let retry = admin2
        .analysis_batch_submit(&retry_scope, None)
        .expect("retry");
    let retry_job = wait_job(&mut admin2, &retry.job_id);
    assert_eq!(
        retry_job.status,
        JobStatus::Succeeded,
        "retry: {retry_job:?}"
    );
    assert_eq!(server2.call_count(), 1);
    let usage = admin2
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage2");
    assert_eq!(usage.spent_cents, 4);
    assert_eq!(usage.entries.len(), 2);
    let coverage = admin2
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov2");
    assert_eq!(coverage.tasks[2].covered_assets, 1);
    stop_core(_proc2);
}

#[test]
fn paused_and_revoked_authorization_never_calls_provider_and_hides_secrets() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[("SHIORI_TEST_PROVIDER_KEY", "super-secret-value-123")],
    );
    let assets = import_samples(&mut admin, &samples_root);
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "secret-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 3,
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
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    // Pause derived before submitting; then revoke outbound authorization.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let scope = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![assets[&SampleCode::D].asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let preview = admin
        .analysis_batch_preview(&scope)
        .expect("preview paused");
    assert_eq!(preview.restricted_units, 1);
    assert_eq!(preview.pending_units, 0);
    assert_eq!(preview.wait_reason.as_deref(), Some("derived_paused"));
    let submit = admin
        .analysis_batch_submit(&scope, None)
        .expect("submit paused");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed);
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch");
    };
    assert_eq!(result.counts.waiting, 1);
    assert_eq!(
        result.items[0].wait_reason.as_deref(),
        Some("derived_paused")
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        false,
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server.call_count(), 0, "no outbound calls while paused");
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    assert_eq!(coverage.tasks[2].waiting_assets, 1);
    assert!(coverage.tasks[2].waiting.contains_key("derived_paused"));

    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov2");
        if coverage.tasks[2].waiting.get("outbound_not_authorized") == Some(&1) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "outbound wait reason missing: {:?}",
            coverage.tasks[2]
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server.call_count(), 0, "no calls without authorization");

    // Removing the provider produces provider_missing and keeps zero calls.
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    admin
        .analysis_provider_remove(
            &RemoveAnalysisProviderParams {
                provider_id: "stub".to_string(),
            },
            None,
        )
        .expect("remove provider");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov3");
        if coverage.tasks[2].waiting.get("provider_missing") == Some(&1) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "provider_missing wait reason missing: {:?}",
            coverage.tasks[2]
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    let preview = admin
        .analysis_batch_preview(&scope)
        .expect("preview missing");
    assert_eq!(preview.restricted_units, 1);
    assert_eq!(preview.wait_reason.as_deref(), Some("provider_missing"));
    assert_eq!(server.call_count(), 0);

    // Secrets never appear in state/audit/logs/provider metadata.
    let providers = admin.analysis_provider_list().expect("providers");
    assert!(providers.providers.is_empty());
    let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
    let audit: String = db
        .query_row(
            "SELECT COALESCE(GROUP_CONCAT(detail_json), '') FROM audit_events",
            [],
            |row| row.get(0),
        )
        .unwrap_or_default();
    assert!(!audit.contains("super-secret-value-123"));
    let log_text = fs::read_to_string(&log).unwrap_or_default();
    assert!(!log_text.contains("super-secret-value-123"));
    let coverage_json = serde_json::to_string(
        &admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov4"),
    )
    .unwrap();
    assert!(!coverage_json.contains("super-secret-value-123"));
    stop_core(proc);
}

#[test]
fn http_total_deadline_and_graceful_shutdown_settlement() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.behavior = StubBehavior::SlowDrip {
            interval_ms: 20,
            chunks: 50,
        };
    }
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_HTTP_TIMEOUT_MS", "250"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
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
    let started = Instant::now();
    let job = submit_batch(&mut admin, TaskKind::TextEmbedding, &asset_id, false);
    let elapsed = started.elapsed();
    assert_eq!(job.status, JobStatus::Failed);
    assert_eq!(single_failure_reason(&job), "provider_timeout");
    assert!(
        elapsed < Duration::from_secs(3),
        "slow drip exceeded total deadline: {elapsed:?}"
    );
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 1);
    assert_eq!(usage.entries[0].status, "failed");
    stop_core(proc);

    // Graceful shutdown waits for an in-flight provider call to settle.
    let server2 = StubServer::start();
    {
        let mut config = server2.config.lock().unwrap();
        config.delay_ms = 500;
    }
    let tmp2 = tempfile::tempdir().expect("tempdir2");
    let library2 = tmp2.path().join("library");
    let runtime2 = tmp2.path().join("runtime");
    let log2 = tmp2.path().join("core.log");
    let samples2 = tmp2.path().join("samples");
    samples::write_sample_tree(&samples2).expect("samples2");
    let (proc2, mut admin2) = start_core(&library2, &runtime2, &log2);
    let assets2 = import_codes(&mut admin2, &samples2, &[SampleCode::D]);
    let asset2 = assets2[&SampleCode::D].asset_id.clone();
    configure_provider(&mut admin2, &server2, 1, vec![TaskKind::TextEmbedding]);
    admin2
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings2");
    set_policy(
        &mut admin2,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let params = AnalysisBatchParams {
        task_kind: TaskKind::TextEmbedding,
        asset_ids: Some(vec![asset2]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let submit = admin2
        .analysis_batch_submit(&params, None)
        .expect("submit2");
    wait_until("second server call started", || {
        (server2.call_count() == 1).then_some(())
    });
    stop_core(proc2);
    let db = db_conn(&library2);
    let unit_status: String = db
        .query_row(
            "SELECT status FROM analysis_units WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        unit_status, "succeeded",
        "shutdown must wait for provider call settlement"
    );
    let usage_status: String = db
        .query_row("SELECT status FROM analysis_usage", [], |row| row.get(0))
        .unwrap();
    assert_eq!(usage_status, "succeeded");
    let job_status: String = db
        .query_row(
            "SELECT status FROM jobs WHERE job_id = ?1",
            [&submit.job_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(job_status, "succeeded");
}

#[test]
fn scheduler_spawn_failure_rolls_back_and_worker_panic_settles() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let fail_env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_ANALYSIS_SPAWN_FAIL", "1"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &fail_env);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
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
    let params = AnalysisBatchParams {
        task_kind: TaskKind::TextEmbedding,
        asset_ids: Some(vec![asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let submit = admin
        .analysis_batch_submit(&params, None)
        .expect("submit spawn fail");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(server.call_count(), 0);
    let db = db_conn(&library);
    let deadline = Instant::now() + Duration::from_secs(5);
    let (running, reserved, unit_status) = loop {
        let state: (i64, i64, String) = db
            .query_row(
                "SELECT
                    (SELECT COUNT(*) FROM analysis_units WHERE status = 'running'),
                    (SELECT COUNT(*) FROM analysis_usage WHERE status = 'reserved'),
                    (SELECT status FROM analysis_units WHERE task_kind = 'text_embedding')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        if state == (0, 0, "queued".to_string()) || Instant::now() >= deadline {
            break state;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(running, 0, "spawn failure must revert unit");
    assert_eq!(reserved, 0, "spawn failure must release reservation");
    assert_eq!(unit_status, "queued");
    stop_core(proc);

    let (proc2, mut admin2) = start_core(&library, &runtime, &log);
    let job = wait_job(&mut admin2, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "restart job: {job:?}");
    assert_eq!(server.call_count(), 1);
    stop_core(proc2);

    // Worker panic must settle the running unit and reserved usage.
    let tmp2 = tempfile::tempdir().expect("tmp2");
    let library2 = tmp2.path().join("library");
    let runtime2 = tmp2.path().join("runtime");
    let log2 = tmp2.path().join("core.log");
    let samples2 = tmp2.path().join("samples");
    samples::write_sample_tree(&samples2).expect("samples2");
    let server2 = StubServer::start();
    let panic_env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_ANALYSIS_PANIC", "1"),
    ];
    let (proc3, mut admin3) = start_core_env(&library2, &runtime2, &log2, &panic_env);
    let assets3 = import_codes(&mut admin3, &samples2, &[SampleCode::D]);
    configure_provider(&mut admin3, &server2, 1, vec![TaskKind::TextEmbedding]);
    admin3
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings3");
    set_policy(
        &mut admin3,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let job3 = submit_batch(
        &mut admin3,
        TaskKind::TextEmbedding,
        &assets3[&SampleCode::D].asset_id,
        false,
    );
    assert_eq!(job3.status, JobStatus::Failed, "panic job: {job3:?}");
    assert_eq!(single_failure_reason(&job3), "result_unknown");
    assert_eq!(server2.call_count(), 0);
    let db3 = db_conn(&library2);
    let status3: String = db3
        .query_row(
            "SELECT status FROM analysis_units WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status3, "failed");
    let reserved3: i64 = db3
        .query_row(
            "SELECT COUNT(*) FROM analysis_usage WHERE status = 'reserved'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reserved3, 0);
    stop_core(proc3);
}

#[test]
fn malicious_provider_http_responses_degrade_search_without_panic() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(200),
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
    let initial = submit_batch(&mut admin, TaskKind::TextEmbedding, &asset_id, false);
    assert_eq!(initial.status, JobStatus::Succeeded);
    let mut writer = issue_writer(&mut admin, &runtime);

    let payloads: Vec<(&str, Vec<u8>)> = vec![
        (
            "huge content length",
            b"HTTP/1.1 200 OK\r\nContent-Length: 999999999999999999999999999999\r\nConnection: close\r\n\r\n{}".to_vec(),
        ),
        (
            "oversized content length",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5000000\r\nConnection: close\r\n\r\n".to_vec(),
        ),
        (
            "chunk size overflow",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nffffffffffffffff\r\n".to_vec(),
        ),
        (
            "truncated chunk",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nab\r\n".to_vec(),
        ),
        (
            "truncated body",
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{}".to_vec(),
        ),
    ];
    for (label, payload) in &payloads {
        server.config.lock().unwrap().behavior = StubBehavior::RawHttp(payload.clone());
        let result = admin
            .assets_search(&SearchParams {
                query: Some("向上爆发".to_string()),
                filters: SearchFilters::default(),
                limit: Some(5),
                cursor: None,
                preview: None,
                result_level: None,
            })
            .unwrap_or_else(|error| panic!("{label}: search must degrade, got {error:?}"));
        assert!(
            result
                .retrieval
                .notes
                .iter()
                .any(|note| note.contains("text vector query embedding")
                    && (note.contains("provider_unreachable")
                        || note.contains("provider_response_too_large"))),
            "{label}: expected degraded query embedding note: {:?}",
            result.retrieval.notes
        );
        admin
            .admin_server_info()
            .unwrap_or_else(|error| panic!("{label}: core must stay alive: {error:?}"));
    }

    // Analysis worker path also settles malicious HTTP as a stable failure.
    server.config.lock().unwrap().behavior = StubBehavior::RawHttp(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nffffffffffffffff\r\n"
            .to_vec(),
    );
    update_description(&mut writer, &asset_id, 1, "malicious response input");
    let failed = submit_batch(&mut admin, TaskKind::TextEmbedding, &asset_id, false);
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(
        single_failure_reason(&failed),
        "provider_response_too_large"
    );
    admin
        .admin_server_info()
        .expect("core alive after worker failure");
    stop_core(proc);
}

#[test]
fn startup_recovery_completes_before_accepting_requests() {
    let (_tmp, library, runtime, log, _samples_root) = make_workspace();
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T10:00:00Z"),
    ];
    let (proc, _admin) = start_core_env(&library, &runtime, &log, &env);
    stop_core(proc);

    let asset_id = "018f4c2a-0000-7000-8000-000000000001";
    let version_id = "018f4c2a-0000-7000-8000-000000000002";
    {
        let db = db_conn(&library);
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest, trigger,
                status, attempts, created_at, updated_at, started_at
             ) VALUES ('text_embedding', ?1, ?2, '', 'digest', 'manual',
                       'running', 1, 't', 't', 't')",
            rusqlite::params![asset_id, version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_usage(
                day, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, cost_cents,
                status, created_at, settled_at, failure_reason
             ) VALUES ('2026-12-17', NULL, 1, 'text_embedding', ?1, ?2, '',
                       'stub', 'stub-model', '1', 'digest', 2,
                       'reserved', 't', NULL, NULL)",
            rusqlite::params![asset_id, version_id],
        )
        .unwrap();
    }

    let (proc2, mut admin) = start_core_env(&library, &runtime, &log, &env);
    // The very first admin.server.info proving readiness observes recovered
    // rows without waiting for a scheduler thread.
    admin.admin_server_info().expect("ready");
    let db = db_conn(&library);
    let (unit_status, error_json): (String, String) = db
        .query_row(
            "SELECT status, COALESCE(error_json, '') FROM analysis_units
             WHERE asset_id = ?1 ORDER BY unit_id DESC LIMIT 1",
            [asset_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(unit_status, "failed");
    assert!(error_json.contains("result_unknown"));
    let (usage_status, failure_reason): (String, Option<String>) = db
        .query_row(
            "SELECT status, failure_reason FROM analysis_usage
             WHERE asset_id = ?1 ORDER BY entry_id DESC LIMIT 1",
            [asset_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(usage_status, "unknown");
    assert_eq!(failure_reason.as_deref(), Some("result_unknown"));
    stop_core(proc2);
}
