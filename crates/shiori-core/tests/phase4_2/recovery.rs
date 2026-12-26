use super::support::*;
use super::*;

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
