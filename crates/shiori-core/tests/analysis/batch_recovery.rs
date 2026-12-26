use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
fn scheduled_scan_recovers_changed_input_and_respects_failed_state() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.fail_tasks = vec!["text_embedding".to_string()];
        config.fail_limit = usize::MAX;
    }
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T10:00:00Z"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
    configure_provider(&mut admin, &server, 2, vec![TaskKind::TextEmbedding]);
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
        AnalysisTrigger::Scheduled,
        Some(vec![AnalysisWindow {
            start_local: "09:00".to_string(),
            end_local: "11:00".to_string(),
        }]),
        Some("stub"),
        true,
    );
    let mut writer = issue_writer(&mut admin, &runtime);

    wait_until("first scheduled failure", || {
        (server.call_count() == 1
            && admin
                .analysis_coverage(&AnalysisCoverageParams::default())
                .unwrap()
                .tasks[1]
                .failed_assets
                == 1)
            .then_some(())
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(server.call_count(), 1, "failed input must not auto-loop");

    // Provider switch: the failed unit targets the old provider identity, so a
    // new unit is queued for the current spec.
    {
        let mut config = server.config.lock().unwrap();
        config.fail_tasks.clear();
        config.fail_limit = 0;
    }
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model-v2".to_string(),
                version: "2".to_string(),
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
        .expect("provider v2");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 1,
        "provider switch recovery",
    );
    assert_eq!(server.call_count(), 2);

    // Metadata change while latest unit is failed: new digest gets a new unit.
    server.config.lock().unwrap().fail_tasks = vec!["text_embedding".to_string()];
    server.config.lock().unwrap().fail_limit = usize::MAX;
    update_summary(&mut writer, &asset_id, 1, "scheduled rev2");
    wait_until("failed changed digest", || {
        (server.call_count() == 3
            && admin
                .analysis_coverage(&AnalysisCoverageParams::default())
                .unwrap()
                .tasks[1]
                .failed_assets
                == 1)
            .then_some(())
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(server.call_count(), 3, "failed same input must stay failed");

    {
        let mut config = server.config.lock().unwrap();
        config.fail_tasks.clear();
        config.fail_limit = 0;
    }
    update_summary(&mut writer, &asset_id, 2, "scheduled rev3");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 1,
        "changed digest recovery",
    );
    assert_eq!(server.call_count(), 4);

    // Leave a failed unit for the current input, then verify retry_failed
    // re-enqueues that unit deterministically.
    server.config.lock().unwrap().fail_tasks = vec!["text_embedding".to_string()];
    server.config.lock().unwrap().fail_limit = usize::MAX;
    update_summary(&mut writer, &asset_id, 3, "scheduled rev4");
    wait_until("failed current input", || {
        (server.call_count() == 5
            && admin
                .analysis_coverage(&AnalysisCoverageParams::default())
                .unwrap()
                .tasks[1]
                .failed_assets
                == 1)
            .then_some(())
    });
    {
        let mut config = server.config.lock().unwrap();
        config.fail_tasks.clear();
        config.fail_limit = 0;
    }
    let db = db_conn(&library);
    let units_before: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_units WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let retry_params = AnalysisBatchParams {
        task_kind: TaskKind::TextEmbedding,
        asset_ids: Some(vec![asset_id.clone()]),
        retry_failed: Some(true),
        asset_class: None,
        collection_id: None,
    };
    let preview = admin
        .analysis_batch_preview(&retry_params)
        .expect("retry preview");
    assert_eq!(preview.reusable_units, 0);
    assert_eq!(preview.pending_units, 1);
    let submit = admin
        .analysis_batch_submit(&retry_params, None)
        .expect("retry submit");
    assert_eq!(submit.unit_count, 1);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "retry job: {job:?}");
    assert_eq!(server.call_count(), 6);
    let units_after: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_units WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        units_after, units_before,
        "retry re-enqueues the failed row"
    );
    let skipped_latest: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_units
             WHERE task_kind = 'text_embedding' AND status = 'succeeded'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(skipped_latest >= 1);
    stop_core(proc);
}

#[test]
fn text_digest_race_never_calls_or_stores_under_stale_digest() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_ANALYSIS_PREPARE_DELAY_MS", "500"),
    ];
    let (proc, mut admin) = start_core_env(&library, &runtime, &log, &env);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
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
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    let mut writer = issue_writer(&mut admin, &runtime);
    update_summary(&mut writer, &asset_id, 1, "race-v1");
    let old_digest = wait_until("first running unit", || {
        let db = db_conn(&library);
        db.query_row(
            "SELECT input_digest FROM analysis_units
             WHERE task_kind = 'text_embedding' AND status = 'running' LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .ok()
    });
    // Let the worker finish its pre-call recheck and enter the prepare window.
    std::thread::sleep(Duration::from_millis(100));
    update_summary(&mut writer, &asset_id, 2, "race-v2");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 1,
        "current digest embedding",
    );
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        server.call_count(),
        1,
        "stale reservation must not call provider"
    );
    let calls = server.calls();
    validate_provider_request(&calls[0]);
    assert_ne!(calls[0]["unit"]["input_digest"], json!(old_digest));
    assert!(
        calls[0]["input"]["text"]
            .as_str()
            .unwrap()
            .contains("race-v2")
    );
    let used_digest = calls[0]["unit"]["input_digest"].as_str().unwrap();
    let db = db_conn(&library);
    let vectors: Vec<(String, String)> = db
        .prepare(
            "SELECT input_digest, vector_json FROM analysis_vectors
             WHERE task_kind = 'text_embedding'",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(vectors.len(), 1);
    assert_eq!(
        vectors[0].0, used_digest,
        "vector key equals payload digest"
    );
    let units: Vec<(String, String, Option<String>)> = db
        .prepare(
            "SELECT input_digest, status, error_json FROM analysis_units
             WHERE task_kind = 'text_embedding' ORDER BY unit_id ASC",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(units.len(), 2);
    assert_eq!(units[0].0, old_digest);
    assert_eq!(units[0].1, "skipped");
    assert!(
        units[0]
            .2
            .as_deref()
            .is_some_and(|json| json.contains("input_changed"))
    );
    assert_eq!(units[1].0, used_digest);
    assert_eq!(units[1].1, "succeeded");
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 1);
    assert_eq!(usage.reserved_cents, 0);
    assert_eq!(usage.entries.len(), 2);
    assert_eq!(usage.entries[0].status, "cancelled");
    assert_eq!(usage.entries[0].cost_cents, 1);
    assert_eq!(usage.entries[1].status, "succeeded");
    stop_core(proc);
}

#[test]
fn waiting_job_item_syncs_when_condition_restored_before_terminal() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 1500;
    }
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::A, SampleCode::D]);
    configure_provider(&mut admin, &server, 2, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(2),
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
    wait_until("one running and one budget-waiting unit", || {
        let db = db_conn(&library);
        let running: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units WHERE status = 'running'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let waiting: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE status = 'queued' AND wait_reason = 'waiting_budget'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let job_status: String = db
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                [&submit.job_id],
                |row| row.get(0),
            )
            .unwrap();
        (running == 1 && waiting == 1 && job_status == "running").then_some(())
    });
    let job_now = admin
        .jobs_get(&GetJobParams {
            job_id: submit.job_id.clone(),
        })
        .expect("job now");
    assert_eq!(job_now.status, JobStatus::Running, "job: {job_now:?}");
    let db = db_conn(&library);
    let failed_items: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status = 'failed'",
            [&submit.job_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        failed_items, 0,
        "waiting items stay pending while job is active"
    );
    let pending_items: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status = 'pending'",
            [&submit.job_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending_items, 2);

    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: None,
                daily_budget_cents: Some(4),
                max_concurrency: None,
            },
            None,
        )
        .expect("raise budget");
    wait_until("waiting reason cleared", || {
        let db = db_conn(&library);
        let waiting: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE status = 'queued' AND wait_reason IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        (waiting == 0).then_some(())
    });
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let result = batch_result(&job);
    assert_eq!(result.counts.total, 2);
    assert_eq!(result.counts.succeeded, 2);
    assert_eq!(result.counts.failed, 0);
    assert_eq!(result.counts.waiting, 0);
    assert!(result.items.iter().all(|item| item.status == "succeeded"));
    assert_eq!(server.call_count(), 2);
    stop_core(proc);
}

#[test]
fn job_with_remaining_waiting_item_finalizes_and_stays_immutable() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 500;
    }
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::A, SampleCode::D]);
    configure_provider(&mut admin, &server, 2, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(2),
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
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let result = batch_result(&job);
    assert_eq!(result.counts.total, 2);
    assert_eq!(result.counts.succeeded, 1);
    assert_eq!(result.counts.waiting, 1);
    assert_eq!(result.counts.failed, 0);
    let waiting_item = result
        .items
        .iter()
        .find(|item| item.status == "waiting")
        .expect("waiting item");
    assert_eq!(waiting_item.wait_reason.as_deref(), Some("waiting_budget"));
    let captured = serde_json::to_string(&job.result).unwrap();

    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: None,
                daily_budget_cents: Some(100),
                max_concurrency: None,
            },
            None,
        )
        .expect("raise budget");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 2,
        "waiting unit processed after budget raise",
    );
    assert_eq!(server.call_count(), 2);
    let after = admin
        .jobs_get(&GetJobParams {
            job_id: submit.job_id.clone(),
        })
        .expect("job after");
    assert_eq!(after.status, JobStatus::Partial);
    assert_eq!(serde_json::to_string(&after.result).unwrap(), captured);
    stop_core(proc);
}

#[test]
fn retry_failed_with_changed_digest_creates_new_unit() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.fail_tasks = vec!["text_embedding".to_string()];
        config.fail_limit = usize::MAX;
    }
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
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
    let failed = submit_batch(&mut admin, TaskKind::TextEmbedding, &asset_id, false);
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(single_failure_reason(&failed), "provider_http_status");
    let db = db_conn(&library);
    let old_digest: String = db
        .query_row(
            "SELECT input_digest FROM analysis_units WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    {
        let mut config = server.config.lock().unwrap();
        config.fail_tasks.clear();
        config.fail_limit = 0;
    }
    let mut writer = issue_writer(&mut admin, &runtime);
    update_summary(&mut writer, &asset_id, 1, "retry changed digest");
    let retry_params = AnalysisBatchParams {
        task_kind: TaskKind::TextEmbedding,
        asset_ids: Some(vec![asset_id.clone()]),
        retry_failed: Some(true),
        asset_class: None,
        collection_id: None,
    };
    let preview = admin
        .analysis_batch_preview(&retry_params)
        .expect("preview");
    assert_eq!(preview.reusable_units, 0);
    assert_eq!(preview.pending_units, 1);
    let submit = admin
        .analysis_batch_submit(&retry_params, None)
        .expect("submit retry");
    assert_eq!(submit.unit_count, 1);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    assert_eq!(server.call_count(), 2);
    let rows: Vec<(String, String)> = db
        .prepare(
            "SELECT input_digest, status FROM analysis_units
             WHERE task_kind = 'text_embedding' ORDER BY unit_id ASC",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(rows.len(), 2, "changed digest creates a new unit");
    assert_eq!(rows[0].0, old_digest);
    assert_eq!(rows[0].1, "failed");
    assert_ne!(rows[1].0, old_digest);
    assert_eq!(rows[1].1, "succeeded");
    stop_core(proc);
}

#[test]
fn pause_index_keeps_analysis_running_and_defers_index_rebuild() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_contains = vec![("oldtokenalpha".to_string(), 1000)];
    }
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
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
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    // Wait for the initial derived index before pausing index consumption.
    wait_until("initial search document", || {
        let db = db_conn(&library);
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let docs: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM search_documents WHERE asset_id = ?1",
                [&asset_id],
                |row| row.get(0),
            )
            .unwrap();
        (pending == 0 && docs == 1).then_some(())
    });
    let initial_generation: u64 = db_conn(&library)
        .query_row(
            "SELECT value FROM settings WHERE key = 'index_generation'",
            [],
            |row| row.get::<_, String>(0),
        )
        .map(|value| value.parse().unwrap_or(0))
        .unwrap();

    let paused = admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    assert!(paused.index_paused);
    assert!(
        !admin
            .admin_server_info()
            .expect("server info")
            .server
            .derived_paused,
        "index pause must not report full derived pause"
    );
    let mut writer = issue_writer(&mut admin, &runtime);
    update_description(&mut writer, &asset_id, 1, "oldtokenalpha description");
    wait_until("old text embedding started", || {
        (server.calls().iter().any(|call| {
            call["task_kind"] == "text_embedding"
                && call["input"]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("oldtokenalpha"))
        }))
        .then_some(())
    });
    update_description(&mut writer, &asset_id, 2, "newtokenomega description");

    // The new vector completes while the stale call is still in flight.
    wait_until("new vector completed before stale response", || {
        let db = db_conn(&library);
        let mut statement = db
            .prepare(
                "SELECT status FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND asset_id = ?1
                 ORDER BY unit_id ASC",
            )
            .unwrap();
        let statuses: Vec<String> = statement
            .query_map([&asset_id], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        (statuses.len() == 2
            && statuses.iter().any(|status| status == "succeeded")
            && statuses.iter().any(|status| status == "running"))
        .then_some(())
    });
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage while stale runs");
    assert_eq!(coverage.tasks[1].covered_assets, 1);

    // The stale result arrives later and must not replace the current input.
    wait_until("stale unit skipped", || {
        let db = db_conn(&library);
        let skipped: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND asset_id = ?1
                   AND status = 'skipped'",
                [&asset_id],
                |row| row.get(0),
            )
            .unwrap();
        (skipped == 1).then_some(())
    });
    let db = db_conn(&library);
    let (new_digest, status): (String, String) = db
        .query_row(
            "SELECT input_digest, status FROM analysis_units
             WHERE task_kind = 'text_embedding' AND asset_id = ?1
             ORDER BY unit_id DESC LIMIT 1",
            [&asset_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "succeeded");
    let current_vectors: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_vectors
             WHERE task_kind = 'text_embedding' AND asset_id = ?1 AND input_digest = ?2",
            rusqlite::params![asset_id, new_digest],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current_vectors, 1);
    let skipped_error: String = db
        .query_row(
            "SELECT COALESCE(error_json, '') FROM analysis_units
             WHERE task_kind = 'text_embedding' AND asset_id = ?1 AND status = 'skipped'",
            [&asset_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(skipped_error.contains("input_changed"));
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage after stale settles");
    assert_eq!(coverage.tasks[1].covered_assets, 1);
    assert_eq!(
        server
            .calls()
            .iter()
            .filter(|call| call["task_kind"] == "visual_embedding")
            .count(),
        0,
        "description changes must not trigger visual embeddings"
    );

    // Index consumption is still paused: outbox rows are pending and the
    // stored search document still reflects the old revision.
    let pending_outbox: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending_outbox > 0, "outbox must stay pending while paused");
    let indexed_revision: i64 = db
        .query_row(
            "SELECT metadata_revision FROM search_documents WHERE asset_id = ?1",
            [&asset_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(indexed_revision, 1, "search_documents stays stale");

    // Search still uses authoritative metadata and the current vector.
    let find = |admin: &mut ApiClient, query: &str| {
        admin
            .assets_search(&SearchParams {
                query: Some(query.to_string()),
                filters: SearchFilters::default(),
                limit: Some(10),
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("search")
    };
    let current = find(&mut admin, "newtokenomega");
    let current_card = current
        .items
        .iter()
        .find(|item| item.asset_id == asset_id)
        .unwrap_or_else(|| panic!("authoritative new description not searchable: {current:?}"));
    assert!(current_card.reasons.iter().any(|reason| {
        reason.kind == HitReasonKind::Lexical
            && reason.field == "description"
            && reason.detail.contains("newtokenomega")
    }));
    let stale = find(&mut admin, "oldtokenalpha");
    if let Some(card) = stale.items.iter().find(|item| item.asset_id == asset_id) {
        assert!(
            !card.reasons.iter().any(|reason| {
                reason.kind == HitReasonKind::Lexical && reason.detail.contains("oldtokenalpha")
            }),
            "superseded description must not be matched lexically: {card:?}"
        );
    }

    let resumed = admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
    assert!(!resumed.index_paused);
    wait_until("index rebuilt after resume", || {
        let db = db_conn(&library);
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let revision: i64 = db
            .query_row(
                "SELECT metadata_revision FROM search_documents WHERE asset_id = ?1",
                [&asset_id],
                |row| row.get(0),
            )
            .unwrap();
        (pending == 0 && revision == 3).then_some(())
    });
    let generation: u64 = db_conn(&library)
        .query_row(
            "SELECT value FROM settings WHERE key = 'index_generation'",
            [],
            |row| row.get::<_, String>(0),
        )
        .map(|value| value.parse().unwrap_or(0))
        .unwrap();
    assert!(generation > initial_generation);
    let result = find(&mut admin, "newtokenomega");
    let card = result
        .items
        .iter()
        .find(|item| item.asset_id == asset_id)
        .expect("asset in rebuilt index");
    assert_eq!(card.processing.search_index, ProcessingState::Ready);
    assert!(!card.processing.derived_paused);
    stop_core(proc);
}
