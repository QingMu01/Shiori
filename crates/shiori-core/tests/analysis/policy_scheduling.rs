use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
fn metadata_write_with_auto_text_embedding_and_default_zero_calls() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_samples(&mut admin, &samples_root);
    let session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "writer".to_string(),
                display_name: Some("Writer".to_string()),
            },
            adapter: "mcp".to_string(),
            client_name: Some("writer".to_string()),
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    let mut writer = ApiClient::connect_data(&runtime, session.token.clone()).expect("data client");

    let update = |client: &mut ApiClient, asset_id: &str, rev: u64, text: &str| {
        client
            .assets_update_metadata(
                &UpdateMetadataParams {
                    approval_id: None,
                    dry_run: None,
                    items: vec![UpdateMetadataItem {
                        asset_id: asset_id.to_string(),
                        expected_metadata_revision: rev,
                        expected_version: None,
                        patch: MetadataPatch {
                            summary: Some(text.to_string()),
                            ..MetadataPatch::default()
                        },
                        mode: None,
                    }],
                    atomic: None,
                },
                None,
            )
            .expect("update")
    };

    // Default configuration: client metadata write causes zero Core calls.
    let result = update(
        &mut writer,
        &assets[&SampleCode::A].asset_id,
        1,
        "new summary 1",
    );
    assert_eq!(result.items[0].status, UpdateMetadataItemStatus::Updated);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(server.call_count(), 0);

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
                daily_budget_cents: Some(50),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    // Enabling auto does not backfill existing assets.
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.call_count(), 0);

    // Next metadata write triggers only text_embedding.
    let result = update(
        &mut writer,
        &assets[&SampleCode::A].asset_id,
        2,
        "new summary 2",
    );
    assert_eq!(result.items[0].status, UpdateMetadataItemStatus::Updated);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if server.call_count() >= 1
            && admin
                .analysis_coverage(&AnalysisCoverageParams::default())
                .unwrap()
                .tasks[1]
                .covered_assets
                == 1
        {
            break;
        }
        assert!(Instant::now() < deadline, "text embedding did not complete");
        std::thread::sleep(Duration::from_millis(30));
    }
    let calls = server.calls();
    assert!(
        calls
            .iter()
            .all(|call| call["task_kind"] == "text_embedding")
    );
    assert!(
        calls[0]["input"]["text"]
            .as_str()
            .unwrap()
            .contains("new summary 2")
    );
    assert_eq!(server.call_count(), 1);

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    assert_eq!(coverage.tasks[1].covered_assets, 1);
    // Visual remains untouched/not called.
    assert_eq!(coverage.tasks[2].units_total, 0);

    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 1);
    assert_eq!(usage.entries.len(), 1);
    assert_eq!(usage.entries[0].task_kind, TaskKind::TextEmbedding);

    stop_core(proc);
}

#[test]
fn budget_concurrency_and_next_day_resume() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 80;
    }
    let day1_env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T10:00:00Z"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &day1_env);
    let assets = import_samples(&mut admin, &samples_root);
    configure_provider(&mut admin, &server, 2, vec![TaskKind::VisualEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
                max_concurrency: Some(3),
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

    let batch1 = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![
            assets[&SampleCode::A].asset_id.clone(),
            assets[&SampleCode::B].asset_id.clone(),
        ]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let batch2 = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![
            assets[&SampleCode::C].asset_id.clone(),
            assets[&SampleCode::D].asset_id.clone(),
        ]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let submit1 = admin.analysis_batch_submit(&batch1, None).expect("submit1");
    let submit2 = admin.analysis_batch_submit(&batch2, None).expect("submit2");
    let job1 = wait_job(&mut admin, &submit1.job_id);
    let job2 = wait_job(&mut admin, &submit2.job_id);
    assert_eq!(server.call_count(), 5, "budget allows exactly 5 calls");
    assert!(server.max_active() <= 3, "max active must be <= 3");
    assert!(server.max_active() >= 2, "calls should overlap");
    assert!(matches!(
        job1.status,
        JobStatus::Partial | JobStatus::Failed
    ));
    let Some(JobResult::AnalysisBatch(result1)) = &job1.result else {
        panic!("expected analysis_batch job1");
    };
    assert_eq!(result1.counts.total, 14);
    assert_eq!(result1.counts.succeeded, 5);
    assert_eq!(result1.counts.waiting, 9);
    let Some(JobResult::AnalysisBatch(result2)) = &job2.result else {
        panic!("expected analysis_batch job2");
    };
    assert_eq!(result2.counts.total, 8);
    assert_eq!(result2.counts.succeeded, 0);
    assert_eq!(result2.counts.waiting, 8);
    assert_eq!(job2.status, JobStatus::Failed);

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    let visual = &coverage.tasks[2];
    assert_eq!(visual.waiting_assets, 3);
    assert_eq!(visual.waiting.get("waiting_budget"), Some(&17));
    assert_eq!(visual.partial_assets, 1); // first asset has 5 of 7 frames processed
    assert!(!coverage.visual_partial_sequences.is_empty());

    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage day1");
    assert_eq!(usage.day, "2026-12-17");
    assert_eq!(usage.daily_budget_cents, 10);
    assert_eq!(usage.spent_cents, 10);
    assert_eq!(usage.reserved_cents, 0);
    assert_eq!(usage.remaining_cents, 0);
    assert_eq!(usage.entries.len(), 5);
    assert_eq!(usage.entries.iter().map(|e| e.cost_cents).sum::<u64>(), 10);
    assert!(usage.entries.iter().all(|e| e.status == "succeeded"));

    stop_core(proc);

    // Restart on the next local day: queued units resume under the same policy.
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 20;
    }
    let (proc2, mut admin2) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-18T10:00:00Z"),
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if server.call_count() >= 10 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "next day calls did not run: {}",
            server.call_count()
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.call_count(), 10, "next day allows another 5 calls");
    assert!(server.max_active() <= 3);
    let usage2 = admin2
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage day2");
    assert_eq!(usage2.day, "2026-12-18");
    assert_eq!(usage2.spent_cents, 10);
    assert_eq!(usage2.entries.len(), 5);
    let usage1 = admin2
        .analysis_usage(&AnalysisUsageParams {
            day: Some("2026-12-17".to_string()),
        })
        .expect("usage day1 later");
    assert_eq!(usage1.spent_cents, 10);
    assert_eq!(usage1.entries.len(), 5);
    let coverage2 = admin2
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage2");
    assert_eq!(coverage2.tasks[2].waiting.get("waiting_budget"), Some(&12));
    stop_core(proc2);
}

#[test]
fn scheduled_window_restart_and_window_close_partial() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 80;
    }
    let (proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T00:30:00Z"),
        ],
    );
    import_samples(&mut admin, &samples_root);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::VisualEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("+08:00".to_string()),
                daily_budget_cents: Some(200),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Scheduled,
        Some(vec![AnalysisWindow {
            start_local: "09:00".to_string(),
            end_local: "10:00".to_string(),
        }]),
        Some("stub"),
        true,
    );
    // 00:30 UTC is 08:30 local: outside the 09:00-10:00 window. Scheduled
    // policies scan and enqueue only inside configured windows.
    std::thread::sleep(Duration::from_millis(250));
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    let visual = &coverage.tasks[2];
    assert_eq!(
        visual.units_total, 0,
        "outside window must not scan backlog"
    );
    assert_eq!(visual.pending_assets, 4);
    assert_eq!(server.call_count(), 0, "no dispatch outside window");
    stop_core(proc);

    // Restart inside the window (09:30 local): process part of the backlog.
    let (proc2, mut admin2) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T01:30:00Z"),
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let coverage = admin2
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov");
        if coverage.tasks[2].units_succeeded >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no in-window progress: {:?}",
            coverage.tasks[2]
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    stop_core(proc2);
    let (proc3, mut admin3) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T02:30:00Z"),
        ],
    );
    // Restart after window close (10:30 local).
    std::thread::sleep(Duration::from_millis(250));
    let calls_after_close = server.call_count();
    let coverage = admin3
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    let visual = &coverage.tasks[2];
    let succeeded = visual.units_succeeded;
    assert!(
        succeeded >= 2,
        "completed frames must be preserved across restart: {visual:?}"
    );
    assert!(
        succeeded < 22,
        "window should stop with partial progress: {visual:?}"
    );
    assert_eq!(
        visual.waiting.get("outside_schedule"),
        Some(&(22 - succeeded)),
        "remaining units wait for the next window: {visual:?}"
    );
    assert!(!coverage.visual_partial_sequences.is_empty());
    let partial = &coverage.visual_partial_sequences[0];
    assert!(partial.processed_frames > 0);
    assert!(partial.processed_frames < partial.applicable_frames);
    assert_eq!(
        calls_after_close, succeeded as usize,
        "completed frames reused and no calls after window close"
    );
    stop_core(proc3);
}

#[test]
fn old_delayed_text_embedding_not_counted_after_input_change() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 350;
    }
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_samples(&mut admin, &samples_root);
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
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    let session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "writer".to_string(),
                display_name: Some("Writer".to_string()),
            },
            adapter: "mcp".to_string(),
            client_name: Some("writer".to_string()),
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue");
    let mut writer = ApiClient::connect_data(&runtime, session.token.clone()).expect("data client");
    let asset_id = assets[&SampleCode::A].asset_id.clone();
    let update = |client: &mut ApiClient, rev: u64, summary: &str| {
        client
            .assets_update_metadata(
                &UpdateMetadataParams {
                    approval_id: None,
                    dry_run: None,
                    items: vec![UpdateMetadataItem {
                        asset_id: asset_id.clone(),
                        expected_metadata_revision: rev,
                        expected_version: None,
                        patch: MetadataPatch {
                            summary: Some(summary.to_string()),
                            ..MetadataPatch::default()
                        },
                        mode: None,
                    }],
                    atomic: None,
                },
                None,
            )
            .expect("update");
    };
    update(&mut writer, 1, "old summary");
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.call_count() == 0 {
        assert!(Instant::now() < deadline, "old call not started");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Change metadata while the old call is still in flight.
    update(&mut writer, 2, "new summary");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov");
        if coverage.tasks[1].covered_assets == 1
            && server.call_count() >= 2
            && coverage.tasks[1].units_succeeded >= 1
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "new embedding did not complete: {:?}",
            coverage.tasks[1]
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(450));
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov2");
    assert_eq!(coverage.tasks[1].covered_assets, 1);
    assert_eq!(coverage.tasks[1].partial_assets, 0);
    let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
    let vectors: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_vectors WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(vectors >= 2, "old delayed vector kept under old digest key");
    let stale_units: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_units
             WHERE task_kind = 'text_embedding' AND status = 'skipped'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        stale_units, 1,
        "old delayed unit must be marked skipped/stale"
    );
    // Current coverage only matches the newest digest; old result is not counted.
    let valid: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_vectors WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(valid, 2);
    stop_core(proc);
}

#[test]
fn auto_policies_only_process_new_assets_not_existing_backlog() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    import_samples(&mut admin, &samples_root);
    assert_eq!(server.call_count(), 0);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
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
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        server.call_count(),
        0,
        "enabling auto must not backfill backlog"
    );

    // Add one new asset; only it should be processed by auto policies.
    let root_id = admin.admin_import_root_list().expect("roots").roots[0]
        .root_id
        .clone();
    let mut item = ImportManifestItem {
        source: SampleCode::A.relative_path().to_string(),
        files: None,
        metadata: Some(samples::sample_metadata(SampleCode::A)),
        frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
        placement: None,
    };
    item.metadata.as_mut().unwrap().title = Some("new auto asset".to_string());
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan2");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit2");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if server.call_count() >= 8 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "auto calls did not complete: {}",
            server.call_count()
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        server.call_count(),
        8,
        "1 text + 7 visual calls for the new asset"
    );
    let calls = server.calls();
    let text_calls = calls
        .iter()
        .filter(|c| c["task_kind"] == "text_embedding")
        .count();
    let visual_calls = calls
        .iter()
        .filter(|c| c["task_kind"] == "visual_embedding")
        .count();
    assert_eq!(text_calls, 1);
    assert_eq!(visual_calls, 7);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    assert_eq!(coverage.total_active, 5);
    assert_eq!(coverage.tasks[1].covered_assets, 1);
    assert_eq!(coverage.tasks[2].covered_assets, 1);
    assert_eq!(coverage.tasks[2].pending_assets, 4);
    stop_core(proc);
}

#[test]
fn concurrency_slots_are_global_across_local_day_change() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 800;
    }
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T23:59:00Z"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::A, SampleCode::D]);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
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
    let params = AnalysisBatchParams {
        task_kind: TaskKind::TextEmbedding,
        asset_ids: Some(vec![
            assets[&SampleCode::A].asset_id.clone(),
            assets[&SampleCode::D].asset_id.clone(),
        ]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let submit = admin.analysis_batch_submit(&params, None).expect("submit");
    wait_until("first call reserved in day one", || {
        (server.call_count() == 1
            && db_conn(&library)
                .query_row(
                    "SELECT COUNT(*) FROM analysis_usage WHERE status = 'reserved'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
                == 1)
            .then_some(())
    });
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("+02:00".to_string()),
                daily_budget_cents: None,
                max_concurrency: None,
            },
            None,
        )
        .expect("change timezone across local day");
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        server.call_count(),
        1,
        "second unit must not dispatch while the in-flight reservation occupies the only slot"
    );
    assert!(server.max_active() <= 1);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    assert_eq!(server.call_count(), 2);
    assert!(
        server.max_active() <= 1,
        "max_concurrency exceeded across day boundary"
    );
    let db = db_conn(&library);
    let days: Vec<String> = db
        .prepare("SELECT day FROM analysis_usage ORDER BY entry_id ASC")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        days,
        vec!["2026-12-17".to_string(), "2026-12-18".to_string()]
    );
    stop_core(proc);
}

#[test]
fn auto_queued_units_follow_switched_scheduled_policy() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T00:30:00Z"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("+08:00".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let mut writer = issue_writer(&mut admin, &runtime);
    update_summary(&mut writer, &asset_id, 1, "auto queued before switch");
    wait_until("auto unit queued", || {
        let db = db_conn(&library);
        let row: Option<(String, String)> = db
            .query_row(
                "SELECT trigger, status FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND asset_id = ?1
                 ORDER BY unit_id DESC LIMIT 1",
                [&asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        match row {
            Some((trigger, status)) if trigger == "auto" && status == "queued" => Some(()),
            _ => None,
        }
    });
    // 08:30 local is outside 09:00-10:00; switching to scheduled must gate the
    // existing auto-queued unit instead of letting it bypass the new window.
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Scheduled,
        Some(vec![AnalysisWindow {
            start_local: "09:00".to_string(),
            end_local: "10:00".to_string(),
        }]),
        Some("stub"),
        true,
    );
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("coverage");
        if coverage.tasks[1].waiting.get("outside_schedule") == Some(&1) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "queued unit did not wait for schedule: {:?}",
            coverage.tasks[1]
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.call_count(), 0, "outside window must not dispatch");

    // Switching to manual releases the queued backlog without a window.
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 1,
        "manual switch dispatch",
    );
    assert_eq!(server.call_count(), 1);
    stop_core(proc);
}

#[test]
fn scheduled_queued_units_follow_switched_auto_policy() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T01:30:00Z"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("+08:00".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    // 09:30 local is inside 09:00-10:00; scheduled scan queues backlog units.
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Scheduled,
        Some(vec![AnalysisWindow {
            start_local: "09:00".to_string(),
            end_local: "10:00".to_string(),
        }]),
        Some("stub"),
        true,
    );
    wait_until("scheduled unit queued", || {
        let db = db_conn(&library);
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND trigger = 'scheduled'
                   AND status = 'queued'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (count >= 1).then_some(())
    });
    // Narrow the window to 11:00-12:00 so the queued unit must wait.
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Scheduled,
        Some(vec![AnalysisWindow {
            start_local: "11:00".to_string(),
            end_local: "12:00".to_string(),
        }]),
        Some("stub"),
        true,
    );
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("coverage");
        if coverage.tasks[1].waiting.get("outside_schedule") == Some(&1) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "scheduled unit did not wait for new window: {:?}",
            coverage.tasks[1]
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.call_count(), 0, "new window must gate queued unit");

    // Switching the policy to auto removes the time window and releases the
    // existing scheduled-truth queued unit.
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 1,
        "auto switch dispatch",
    );
    assert_eq!(server.call_count(), 1);
    stop_core(proc);
}
