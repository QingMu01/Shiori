use super::support::*;
use super::*;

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
