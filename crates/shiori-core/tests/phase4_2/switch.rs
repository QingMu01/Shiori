use super::support::*;
use super::*;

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

    assert_switch_index_status(&mut ws.admin, &target_space_id, &a_space_id);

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

fn assert_switch_index_status(admin: &mut ApiClient, target_space_id: &str, a_space_id: &str) {
    let status = admin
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
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(status.usage_today.external_calls, usage.external_calls);
    assert_eq!(
        status.usage_today.external_spent_cents,
        usage.external_spent_cents
    );
    assert_eq!(status.usage_today.local_calls, 0);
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
