use super::support::*;
use super::*;

#[test]
fn jobs_cancel_queued_terminal_visibility_and_running_export() {
    let gate_tmp = tempfile::tempdir().expect("gate tempdir");
    let gate_dir = gate_tmp.path().join("export-gate");
    let gate_env = gate_dir.to_string_lossy().into_owned();
    let mut ws = Workspace::start_env(&[
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str()),
    ]);
    pause_analysis_scheduler_ticks(&ws.library);
    let (asset_id, _) = ws.import_sample(SampleCode::D);
    let (session_a_id, _, mut session_a) = ws.issue_session("cancel-a", CapabilityTier::ReadOnly);
    let (session_b_id, _, _session_b) = ws.issue_session("cancel-b", CapabilityTier::ReadOnly);

    // Blocker export keeps the worker busy while a queued job is cancelled.
    let target_dir = ws.tmp_path("export-blocker");
    fs::create_dir_all(&target_dir).unwrap();
    let blocker = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("blocker".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("submit blocker");
    wait_until(Duration::from_secs(5), || {
        ws.admin
            .jobs_get(&GetJobParams {
                job_id: blocker.job_id.clone(),
            })
            .map(|job| job.status == JobStatus::Running)
            .unwrap_or(false)
    });

    // Insert a queued session-owned job directly while the worker is busy.
    let queued_job_id = "018f4c2a-0000-7000-8000-000000000501";
    insert_job_row(
        &ws.library,
        queued_job_id,
        "export_assets",
        "queued",
        "session",
        Some(&session_a_id),
        false,
        json!({}),
        None,
        &[(0, None)],
    );
    let cancelled = session_a
        .jobs_cancel(&CancelJobParams {
            job_id: queued_job_id.to_string(),
            reason: Some("no longer needed".to_string()),
        })
        .expect("cancel queued");
    assert_eq!(cancelled.previous_status, JobStatus::Queued);
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    assert_eq!(cancelled.cancel_outcome, JobCancelOutcome::Cancelled);
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.reason.as_deref(), Some("no longer needed"));
    assert!(cancelled.published_outputs.is_empty());
    let view = session_a
        .jobs_get(&GetJobParams {
            job_id: queued_job_id.to_string(),
        })
        .expect("job view");
    assert_eq!(view.status, JobStatus::Cancelled);
    assert_eq!(view.cancel_reason.as_deref(), Some("no longer needed"));
    let kinds: Vec<&str> = view
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert_eq!(kinds, vec!["queued", "cancelled"]);
    let again = session_a
        .jobs_cancel(&CancelJobParams {
            job_id: queued_job_id.to_string(),
            reason: None,
        })
        .expect("cancel again");
    assert_eq!(again.cancel_outcome, JobCancelOutcome::AlreadyCancelled);
    assert_eq!(again.status, JobStatus::Cancelled);
    assert!(again.cancelled);
    assert_eq!(again.previous_status, JobStatus::Cancelled);

    // Queued analysis job cancels its queued units without dispatching them.
    let analysis_job_id = "018f4c2a-0000-7000-8000-000000000502";
    let unit_asset = asset_id.clone();
    let unit_version = ws.asset(&asset_id).current_version_id.clone();
    insert_job_row(
        &ws.library,
        analysis_job_id,
        "analysis_batch",
        "queued",
        "session",
        Some(&session_a_id),
        false,
        json!({ "task_kind": "visual_embedding", "reused_count": 0 }),
        None,
        &[(0, Some(1))],
    );
    {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest, trigger,
                status, wait_reason, attempts, job_id, created_at, updated_at
             ) VALUES ('visual_embedding', ?1, ?2, 'f00', ?3, 'manual',
                       'queued', NULL, 0, ?4, ?5, ?5)",
            rusqlite::params![
                unit_asset,
                unit_version,
                "0".repeat(64),
                analysis_job_id,
                "2026-12-23T10:00:00Z",
            ],
        )
        .expect("insert analysis unit");
    }
    let cancelled_analysis = session_a
        .jobs_cancel(&CancelJobParams {
            job_id: analysis_job_id.to_string(),
            reason: Some("stop".to_string()),
        })
        .expect("cancel queued analysis");
    assert_eq!(
        cancelled_analysis.cancel_outcome,
        JobCancelOutcome::Cancelled
    );
    {
        let db = open_db(&ws.library);
        let (status, error_json): (String, Option<String>) = db
            .query_row(
                "SELECT status, error_json FROM analysis_units WHERE job_id = ?1",
                rusqlite::params![analysis_job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "skipped");
        assert!(error_json.unwrap().contains("job_cancelled"));
    }

    // Visibility: visible admin-owned job is out_of_scope, hidden other session job not_found.
    let admin_visible_job = "018f4c2a-0000-7000-8000-000000000503";
    insert_job_row(
        &ws.library,
        admin_visible_job,
        "export_assets",
        "succeeded",
        "admin",
        None,
        true,
        json!({}),
        None,
        &[],
    );
    let out_of_scope = expect_api_error(session_a.jobs_cancel(&CancelJobParams {
        job_id: admin_visible_job.to_string(),
        reason: None,
    }));
    assert_eq!(out_of_scope.code, ErrorCode::OutOfScope);
    assert_eq!(out_of_scope.details["reason"], json!("job_not_owned"));
    let hidden_other_job = "018f4c2a-0000-7000-8000-000000000504";
    insert_job_row(
        &ws.library,
        hidden_other_job,
        "export_assets",
        "succeeded",
        "session",
        Some(&session_b_id),
        false,
        json!({}),
        None,
        &[],
    );
    let hidden = expect_api_error(session_a.jobs_cancel(&CancelJobParams {
        job_id: hidden_other_job.to_string(),
        reason: None,
    }));
    assert_eq!(hidden.code, ErrorCode::NotFound);
    let missing = expect_api_error(session_a.jobs_cancel(&CancelJobParams {
        job_id: "018f4c2a-0000-7000-8000-0000000005ff".to_string(),
        reason: None,
    }));
    assert_eq!(missing.code, ErrorCode::NotFound);

    let blocker_gate = gate_dir.join(&blocker.job_id);
    fs::create_dir_all(&blocker_gate).expect("create export gate dir");
    fs::write(blocker_gate.join("release-1"), b"release").expect("release export gate");
    // Wait for the blocker export to finish; terminal jobs return published outputs.
    let blocker_done = ws.wait_job(&blocker.job_id);
    assert_eq!(
        blocker_done.status,
        JobStatus::Succeeded,
        "{blocker_done:?}"
    );
    let blocker_history: Vec<&str> = blocker_done
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert_eq!(blocker_history, vec!["queued", "started", "succeeded"]);
    let terminal = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: blocker.job_id.clone(),
            reason: None,
        })
        .expect("cancel terminal");
    assert_eq!(terminal.cancel_outcome, JobCancelOutcome::AlreadyTerminal);
    assert_eq!(terminal.previous_status, JobStatus::Succeeded);
    assert_eq!(terminal.status, JobStatus::Succeeded);
    assert!(!terminal.cancelled);
    assert_eq!(terminal.published_outputs.len(), 1);
    assert_eq!(terminal.published_outputs[0].kind, "delivery");
    assert_eq!(terminal.published_outputs[0].id, blocker.delivery_id);
    // Published output is preserved.
    assert!(target_dir.join("blocker").join("manifest.json").exists());
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: blocker.delivery_id.clone(),
            include_manifest: Some(false),
        })
        .expect("delivery after terminal cancel");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);

    // Running export cancellation: request stops the job before publishing.
    let run_target = ws.tmp_path("export-cancel-target");
    fs::create_dir_all(&run_target).unwrap();
    let running = session_a
        .assets_export(
            &ExportParams {
                target_dir: run_target.to_string_lossy().into_owned(),
                relative_dir: Some("cancelled".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("submit running export");
    wait_until(Duration::from_secs(5), || {
        session_a
            .jobs_get(&GetJobParams {
                job_id: running.job_id.clone(),
            })
            .map(|job| job.status == JobStatus::Running)
            .unwrap_or(false)
    });
    let request = session_a
        .jobs_cancel(&CancelJobParams {
            job_id: running.job_id.clone(),
            reason: Some("abort".to_string()),
        })
        .expect("cancel running");
    assert_eq!(request.cancel_outcome, JobCancelOutcome::CancelRequested);
    assert_eq!(request.status, JobStatus::Running);
    assert!(!request.cancelled);
    let running_gate = gate_dir.join(&running.job_id);
    fs::create_dir_all(&running_gate).expect("create export gate dir");
    fs::write(running_gate.join("release-1"), b"release").expect("release export gate");
    let cancelled_running = ws.wait_job(&running.job_id);
    assert_eq!(
        cancelled_running.status,
        JobStatus::Cancelled,
        "{cancelled_running:?}"
    );
    assert!(cancelled_running.cancel_requested_at.is_some());
    assert_eq!(cancelled_running.cancel_reason.as_deref(), Some("abort"));
    let run_kinds: Vec<&str> = cancelled_running
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert!(run_kinds.contains(&"cancel_requested"));
    assert!(run_kinds.contains(&"cancelled"));
    assert!(!run_target.join("cancelled").exists());
    let cancelled_delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: running.delivery_id.clone(),
            include_manifest: Some(false),
        })
        .expect("cancelled delivery");
    assert_eq!(cancelled_delivery.delivery.status, DeliveryStatus::Failed);
    assert!(
        cancelled_delivery
            .delivery
            .error
            .as_ref()
            .map(|error| error.details.get("reason") == Some(&json!("job_cancelled")))
            .unwrap_or(false)
    );
}

#[test]
fn jobs_cancel_running_analysis_cooperative_stop() {
    let mut ws = Workspace::start_env(&[
        ("SHIORI_TEST_ANALYSIS_DISPATCH_DELAY_MS", "900"),
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
    ]);
    let server = StubServer::start();
    let (asset_id, _) = ws.import_sample(SampleCode::A);
    configure_visual_provider(&mut ws, &server, 1);
    let submit = ws
        .admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::VisualEmbedding,
                asset_ids: Some(vec![asset_id.clone()]),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("submit batch");
    // Wait until one unit is running and the job is marked running (scheduler
    // dispatch delay holds it there).
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&ws.library);
        let running: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE job_id = ?1 AND status = 'running'",
                rusqlite::params![submit.job_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let job_running: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE job_id = ?1 AND status = 'running'",
                rusqlite::params![submit.job_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        running >= 1 && job_running == 1
    });
    let cancel = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: submit.job_id.clone(),
            reason: Some("stop analysis".to_string()),
        })
        .expect("cancel analysis");
    assert_eq!(cancel.cancel_outcome, JobCancelOutcome::CancelRequested);
    assert!(!cancel.cancelled);
    let finished = ws.wait_job(&submit.job_id);
    assert_eq!(finished.status, JobStatus::Cancelled, "{finished:?}");
    let kinds: Vec<&str> = finished
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert!(kinds.contains(&"cancel_requested"));
    assert!(kinds.contains(&"cancelled"));
    // Queued units were cancelled without dispatch; only the in-flight call ran.
    {
        let db = open_db(&ws.library);
        let skipped: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE job_id = ?1 AND status = 'skipped'
                   AND error_json LIKE '%job_cancelled%'",
                rusqlite::params![submit.job_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(skipped >= 1, "queued units must be skipped");
    }
    let calls = server.calls_with_task("visual_embedding");
    assert!(calls >= 1, "in-flight call should settle");
    assert!(calls < 7, "queued frames must not be dispatched: {calls}");
}

#[test]
fn job_history_records_retry_on_restart_recovery() {
    let mut ws = Workspace::start();
    let job_id = "018f4c2a-0000-7000-8000-000000000601";
    insert_job_row(
        &ws.library,
        job_id,
        "save_as",
        "running",
        "admin",
        None,
        true,
        json!({}),
        None,
        &[(0, None)],
    );
    ws.stop();
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE jobs SET started_at = '2026-12-23T10:00:00Z', attempts = 1 WHERE job_id = ?1",
            rusqlite::params![job_id],
        )
        .unwrap();
    }
    let (mut proc, mut admin) = CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        &ws.library,
        &ws.runtime,
        &ws.log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let job = loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("job view");
        if job.status.is_terminal() {
            break job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job:?}");
        std::thread::sleep(Duration::from_millis(30));
    };
    let kinds: Vec<&str> = job
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert!(kinds.contains(&"retry"), "retry history missing: {kinds:?}");
    assert!(
        kinds.contains(&"started"),
        "started history missing: {kinds:?}"
    );
    assert!(
        kinds.contains(&"failed") || kinds.contains(&"succeeded"),
        "terminal history missing: {kinds:?}"
    );
    let interrupted_retry = job
        .history
        .iter()
        .find(|entry| {
            entry.kind == "retry" && entry.detail.get("reason") == Some(&json!("interrupted"))
        })
        .expect("interrupted retry history");
    assert_eq!(interrupted_retry.detail["attempt"], json!(1));
    assert_eq!(interrupted_retry.detail["error_code"], json!("internal"));
    let first_started = job
        .history
        .iter()
        .find(|entry| entry.kind == "started")
        .expect("started history");
    assert_eq!(first_started.detail["attempt"], json!(2));
    proc.stop();
}

#[test]
fn analysis_job_started_history_records_real_attempt() {
    let mut ws = Workspace::start();
    let job_id = "018f4c2a-0000-7000-8000-000000000602";
    insert_job_row(
        &ws.library,
        job_id,
        "analysis_batch",
        "queued",
        "admin",
        None,
        true,
        json!({ "task_kind": "visual_embedding", "reused_count": 0 }),
        None,
        &[],
    );
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE jobs SET attempts = 2 WHERE job_id = ?1",
            rusqlite::params![job_id],
        )
        .unwrap();
    }
    let job = ws.wait_job(job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let started = job
        .history
        .iter()
        .find(|entry| entry.kind == "started")
        .expect("started history");
    assert_eq!(started.detail["attempt"], json!(3));
}

#[test]
fn jobs_cancel_running_import_preserves_partial_outputs() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_BLOB_FINALIZE_DELAY_MS", "600")]);
    let root_id = ws.add_import_root();
    for (name, color) in [
        ("c1.png", [210, 10, 10, 255]),
        ("c2.png", [10, 210, 10, 255]),
        ("c3.png", [10, 10, 210, 255]),
    ] {
        fs::write(ws.samples_root.join(name), solid_png(32, 32, color)).unwrap();
    }
    let (_, _, mut session) = ws.issue_session("import-cancel", CapabilityTier::FullContentWrite);
    let items: Vec<ImportManifestItem> = ["c1.png", "c2.png", "c3.png"]
        .iter()
        .enumerate()
        .map(|(index, source)| ImportManifestItem {
            source: (*source).to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some(format!("Cancel import {index}")),
                tags: vec!["cancel".to_string()],
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: Some(single_spec()),
        })
        .collect();
    let plan = session
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                upload_id: None,
                manifest: ImportManifest { items },
                preview_options: None,
            },
            None,
        )
        .expect("plan import");
    assert_eq!(plan.failure_count, 0, "{plan:?}");
    let commit = session
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit import");
    let job_id = commit.job_id.clone();
    wait_until(Duration::from_secs(10), || {
        let db = open_db(&ws.library);
        let succeeded: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status = 'succeeded'",
                rusqlite::params![job_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        succeeded >= 1
    });
    let cancel = session
        .jobs_cancel(&CancelJobParams {
            job_id: job_id.clone(),
            reason: Some("stop import".to_string()),
        })
        .expect("cancel running import");
    assert_eq!(cancel.cancel_outcome, JobCancelOutcome::CancelRequested);
    let finished = ws.wait_job(&job_id);
    assert_eq!(finished.status, JobStatus::Cancelled, "{finished:?}");
    assert_eq!(finished.progress.completed, finished.progress.total);
    let history_kinds: Vec<&str> = finished
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert!(history_kinds.contains(&"queued"));
    assert!(history_kinds.contains(&"started"));
    assert!(history_kinds.contains(&"cancel_requested"));
    assert!(history_kinds.contains(&"cancelled"));

    let mut succeeded_items = Vec::new();
    {
        let db = open_db(&ws.library);
        let mut statement = db
            .prepare(
                "SELECT item_index, status, result_json FROM job_items
                 WHERE job_id = ?1 ORDER BY item_index",
            )
            .unwrap();
        let rows: Vec<(i64, String, Option<String>)> = statement
            .query_map(rusqlite::params![job_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 3);
        for (_index, status, result_json) in rows {
            assert_ne!(status, "pending");
            let result_json = result_json.expect("item result present");
            let item: ImportCommitItemResult =
                serde_json::from_str(&result_json).expect("import item result");
            if status == "succeeded" {
                assert!(item.ok);
                succeeded_items.push(item.asset_id.clone().expect("asset id"));
            } else {
                assert_eq!(status, "failed");
                assert!(!item.ok);
                let error = item.error.as_ref().expect("item error");
                assert_eq!(error.details["reason"], json!("job_cancelled"));
            }
        }
    }
    assert!(!succeeded_items.is_empty());
    let import_result = match finished.result.as_ref().expect("job result") {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert_eq!(import_result.items.len(), 3);
    assert_eq!(import_result.success_count as usize, succeeded_items.len());
    assert_eq!(import_result.failure_count, 3 - import_result.success_count);
    assert!(import_result.failure_count >= 1);
    for asset_id in &succeeded_items {
        assert_eq!(ws.asset(asset_id).asset_id, *asset_id);
    }
    let again = session
        .jobs_cancel(&CancelJobParams {
            job_id,
            reason: None,
        })
        .expect("cancel finished import");
    assert_eq!(again.cancel_outcome, JobCancelOutcome::AlreadyCancelled);
    assert_eq!(again.published_outputs.len(), succeeded_items.len());
    let mut published_ids: Vec<String> = again
        .published_outputs
        .iter()
        .map(|output| output.id.clone())
        .collect();
    published_ids.sort();
    let mut expected_ids = succeeded_items.clone();
    expected_ids.sort();
    assert_eq!(published_ids, expected_ids);
    assert!(
        again
            .published_outputs
            .iter()
            .all(|output| output.kind == "asset")
    );
}

#[test]
fn jobs_cancel_queued_save_as_import_and_analysis_cleanup() {
    let gate_tmp = tempfile::tempdir().expect("gate tempdir");
    let gate_dir = gate_tmp.path().join("export-gate");
    let gate_env = gate_dir.to_string_lossy().into_owned();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str())]);
    pause_analysis_scheduler_ticks(&ws.library);
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    let target_dir = ws.tmp_path("cancel-queue-blocker");
    fs::create_dir_all(&target_dir).unwrap();
    let blocker = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("blocker".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("submit blocker");
    wait_until(Duration::from_secs(5), || {
        ws.admin
            .jobs_get(&GetJobParams {
                job_id: blocker.job_id.clone(),
            })
            .map(|job| job.status == JobStatus::Running)
            .unwrap_or(false)
    });

    // Queued save_as: pending item becomes failed, no result summary.
    let save_job = "018f4c2a-0000-7000-8000-000000000511";
    insert_job_row(
        &ws.library,
        save_job,
        "save_as",
        "queued",
        "admin",
        None,
        true,
        json!({}),
        None,
        &[(0, None)],
    );
    let cancelled_save = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: save_job.to_string(),
            reason: Some("cancel save".to_string()),
        })
        .expect("cancel queued save_as");
    assert_eq!(cancelled_save.cancel_outcome, JobCancelOutcome::Cancelled);
    assert!(cancelled_save.published_outputs.is_empty());
    let save_view = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: save_job.to_string(),
        })
        .expect("save job view");
    assert_eq!(save_view.status, JobStatus::Cancelled);
    assert_eq!(
        save_view
            .history
            .iter()
            .map(|entry| entry.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["queued", "cancelled"]
    );
    {
        let db = open_db(&ws.library);
        let (status, result_json): (String, Option<String>) = db
            .query_row(
                "SELECT status, result_json FROM job_items
                 WHERE job_id = ?1 AND item_index = 0",
                rusqlite::params![save_job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "failed");
        assert!(result_json.unwrap().contains("job_cancelled"));
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status = 'pending'",
                rusqlite::params![save_job],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 0);
    }
    let save_again = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: save_job.to_string(),
            reason: None,
        })
        .expect("cancel save again");
    assert_eq!(
        save_again.cancel_outcome,
        JobCancelOutcome::AlreadyCancelled
    );
    assert!(save_again.published_outputs.is_empty());

    // Queued import with one prior success: pending becomes failed and the
    // stored summary/new cancel response exposes the published asset.
    let import_job = "018f4c2a-0000-7000-8000-000000000512";
    insert_job_row(
        &ws.library,
        import_job,
        "import_commit",
        "queued",
        "admin",
        None,
        true,
        json!({ "draft_id": "draft-cancel" }),
        None,
        &[(0, None), (1, None)],
    );
    {
        let db = open_db(&ws.library);
        let succeeded_item = ImportCommitItemResult {
            index: 0,
            source: "done.png".to_string(),
            ok: true,
            asset_id: Some(asset_id.clone()),
            version_id: Some(version_id.clone()),
            error: None,
        };
        db.execute(
            "UPDATE job_items
             SET status = 'succeeded', result_json = ?1, asset_id = ?2, payload_json = ?3
             WHERE job_id = ?4 AND item_index = 0",
            rusqlite::params![
                serde_json::to_string(&succeeded_item).unwrap(),
                asset_id,
                json!({ "source": "done.png" }).to_string(),
                import_job,
            ],
        )
        .unwrap();
        db.execute(
            "UPDATE job_items SET payload_json = ?1
             WHERE job_id = ?2 AND item_index = 1",
            rusqlite::params![json!({ "source": "pending.png" }).to_string(), import_job,],
        )
        .unwrap();
    }
    let cancelled_import = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: import_job.to_string(),
            reason: Some("cancel import".to_string()),
        })
        .expect("cancel queued import");
    assert_eq!(cancelled_import.cancel_outcome, JobCancelOutcome::Cancelled);
    assert!(cancelled_import.published_outputs.is_empty());
    let import_view = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: import_job.to_string(),
        })
        .expect("import job view");
    assert_eq!(import_view.status, JobStatus::Cancelled);
    assert_eq!(import_view.progress.completed, 2);
    let import_result = match import_view.result.as_ref().expect("import result") {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert_eq!(import_result.success_count, 1);
    assert_eq!(import_result.failure_count, 1);
    assert_eq!(import_result.items.len(), 2);
    assert_eq!(
        import_result.items[0].asset_id.as_deref(),
        Some(asset_id.as_str())
    );
    let failed_item = &import_result.items[1];
    assert!(!failed_item.ok);
    assert_eq!(failed_item.source, "pending.png");
    assert_eq!(
        failed_item.error.as_ref().unwrap().details["reason"],
        json!("job_cancelled")
    );
    let import_again = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: import_job.to_string(),
            reason: None,
        })
        .expect("cancel import again");
    assert_eq!(
        import_again.cancel_outcome,
        JobCancelOutcome::AlreadyCancelled
    );
    assert_eq!(import_again.published_outputs.len(), 1);
    assert_eq!(import_again.published_outputs[0].kind, "asset");
    assert_eq!(import_again.published_outputs[0].id, asset_id);

    // Queued analysis: units skipped, pending item failed, summary preserved.
    let analysis_job = "018f4c2a-0000-7000-8000-000000000513";
    insert_job_row(
        &ws.library,
        analysis_job,
        "analysis_batch",
        "queued",
        "admin",
        None,
        true,
        json!({ "task_kind": "visual_embedding", "reused_count": 0 }),
        None,
        &[(0, Some(7))],
    );
    {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest, trigger,
                status, wait_reason, attempts, job_id, created_at, updated_at
             ) VALUES ('visual_embedding', ?1, ?2, 'f00', ?3, 'manual',
                       'queued', NULL, 0, ?4, ?5, ?5)",
            rusqlite::params![
                asset_id,
                version_id,
                "0".repeat(64),
                analysis_job,
                "2026-12-23T10:00:00Z",
            ],
        )
        .unwrap();
    }
    let cancelled_analysis = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: analysis_job.to_string(),
            reason: Some("cancel analysis".to_string()),
        })
        .expect("cancel queued analysis");
    assert_eq!(
        cancelled_analysis.cancel_outcome,
        JobCancelOutcome::Cancelled
    );
    assert!(cancelled_analysis.published_outputs.is_empty());
    let analysis_view = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: analysis_job.to_string(),
        })
        .expect("analysis job view");
    assert_eq!(analysis_view.status, JobStatus::Cancelled);
    assert_eq!(analysis_view.progress.completed, 1);
    let analysis_result = match analysis_view.result.as_ref().expect("analysis result") {
        JobResult::AnalysisBatch(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert_eq!(analysis_result.counts.total, 1);
    assert_eq!(analysis_result.counts.succeeded, 0);
    assert_eq!(analysis_result.counts.failed, 1);
    {
        let db = open_db(&ws.library);
        let (status, result_json): (String, Option<String>) = db
            .query_row(
                "SELECT status, result_json FROM job_items
                 WHERE job_id = ?1 AND item_index = 0",
                rusqlite::params![analysis_job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "failed");
        let parsed: Value = serde_json::from_str(&result_json.unwrap()).unwrap();
        assert_eq!(parsed["status"], json!("failed"));
        assert_eq!(parsed["error"]["reason"], json!("job_cancelled"));
        let unit_status: String = db
            .query_row(
                "SELECT status FROM analysis_units WHERE job_id = ?1",
                rusqlite::params![analysis_job],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unit_status, "skipped");
    }
    assert_eq!(
        analysis_view
            .history
            .iter()
            .map(|entry| entry.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["queued", "cancelled"]
    );
    let analysis_again = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: analysis_job.to_string(),
            reason: None,
        })
        .expect("cancel analysis again");
    assert_eq!(
        analysis_again.cancel_outcome,
        JobCancelOutcome::AlreadyCancelled
    );
    assert_eq!(analysis_again.published_outputs.len(), 1);
    assert_eq!(analysis_again.published_outputs[0].kind, "analysis_results");
    assert!(
        analysis_again.published_outputs[0]
            .summary
            .contains("failed=1")
    );

    let blocker_gate = gate_dir.join(&blocker.job_id);
    fs::create_dir_all(&blocker_gate).expect("create export gate dir");
    fs::write(blocker_gate.join("release-1"), b"release").expect("release export gate");
    let blocker_done = ws.wait_job(&blocker.job_id);
    assert_eq!(blocker_done.status, JobStatus::Succeeded);
}

#[test]
fn save_as_cancel_cleans_staging_and_closes_item() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_BLOB_FINALIZE_DELAY_MS", "800")]);
    let (asset_id, _) = ws.import_sample(SampleCode::A);
    let submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::All),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: None,
                }),
                placement: Some(Placement {
                    path: "/saved/cancel-staging".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("submit save_as");
    let job_id = submit.job_id.clone();
    let derived_dir = ws
        .library
        .join("derived")
        .join("jobs")
        .join("save_as")
        .join(&job_id);
    wait_until(Duration::from_secs(10), || {
        fs::read_dir(&derived_dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false)
    });
    let cancel = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: job_id.clone(),
            reason: Some("cancel save_as".to_string()),
        })
        .expect("cancel save_as");
    assert_eq!(cancel.cancel_outcome, JobCancelOutcome::CancelRequested);
    let finished = ws.wait_job(&job_id);
    assert_eq!(finished.status, JobStatus::Cancelled, "{finished:?}");
    assert!(
        !derived_dir.exists(),
        "save_as staging directory must be removed on cancel"
    );
    {
        let db = open_db(&ws.library);
        let (status, result_json): (String, Option<String>) = db
            .query_row(
                "SELECT status, result_json FROM job_items
                 WHERE job_id = ?1 AND item_index = 0",
                rusqlite::params![job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "failed");
        assert!(result_json.unwrap().contains("job_cancelled"));
    }
}
