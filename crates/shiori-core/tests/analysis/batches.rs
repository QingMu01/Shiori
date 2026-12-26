use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
fn visual_batch_partial_retry_and_provider_switch() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_samples(&mut admin, &samples_root);
    configure_provider(
        &mut admin,
        &server,
        2,
        vec![
            TaskKind::SemanticAnalysis,
            TaskKind::TextEmbedding,
            TaskKind::VisualEmbedding,
        ],
    );
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(1000),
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
    {
        let mut config = server.config.lock().unwrap();
        config.fail_frames = vec!["f03".to_string()];
        config.fail_limit = usize::MAX;
    }
    let scope = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![
            assets[&SampleCode::A].asset_id.clone(),
            assets[&SampleCode::B].asset_id.clone(),
            assets[&SampleCode::C].asset_id.clone(),
        ]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let preview = admin.analysis_batch_preview(&scope).expect("preview");
    // 7 applicable non-empty frames for each of A, B, C.
    assert_eq!(preview.eligible_assets, 3);
    assert_eq!(preview.pending_units, 21);
    assert_eq!(preview.estimated_calls, 21);
    assert_eq!(preview.estimated_cost_cents, 42);
    let submit = admin.analysis_batch_submit(&scope, None).expect("submit");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch");
    };
    assert_eq!(result.counts.total, 21);
    assert_eq!(result.counts.succeeded, 18);
    assert_eq!(result.counts.failed, 3);
    assert_eq!(server.call_count(), 21);
    assert!(
        server
            .calls()
            .iter()
            .all(|call| call["task_kind"] == "visual_embedding")
    );
    assert!(
        server
            .calls()
            .iter()
            .any(|call| call["unit"]["frame_key"] == "f03")
    );
    assert_eq!(
        server.calls()[0]["input"]["frame"]["source_file"],
        "primary"
    );
    assert!(
        server.calls()[0]["input"]["image_base64"]
            .as_str()
            .unwrap()
            .len()
            > 20
    );

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    let visual = &coverage.tasks[2];
    assert_eq!(visual.partial_assets, 3);
    assert_eq!(visual.covered_assets, 0);
    assert_eq!(coverage.visual_partial_sequences.len(), 3);
    assert_eq!(coverage.visual_partial_sequences[0].processed_frames, 6);
    assert_eq!(coverage.visual_partial_sequences[0].applicable_frames, 7);

    // Retry only failed units; successful frames are reused.
    {
        let mut config = server.config.lock().unwrap();
        config.fail_frames.clear();
        config.fail_limit = 0;
    }
    let retry_scope = AnalysisBatchParams {
        retry_failed: Some(true),
        ..scope.clone()
    };
    let retry_preview = admin
        .analysis_batch_preview(&retry_scope)
        .expect("retry preview");
    assert_eq!(retry_preview.reusable_units, 18);
    assert_eq!(retry_preview.pending_units, 3);
    assert_eq!(retry_preview.estimated_calls, 3);
    assert_eq!(retry_preview.estimated_cost_cents, 6);
    let retry = admin
        .analysis_batch_submit(&retry_scope, None)
        .expect("retry submit");
    assert_eq!(retry.reused_count, 18);
    assert_eq!(retry.unit_count, 3);
    let retry_job = wait_job(&mut admin, &retry.job_id);
    assert_eq!(
        retry_job.status,
        JobStatus::Succeeded,
        "retry: {retry_job:?}"
    );
    assert_eq!(server.call_count(), 24);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage2");
    assert_eq!(coverage.tasks[2].covered_assets, 3);
    assert_eq!(coverage.tasks[2].partial_assets, 0);
    assert!(coverage.visual_partial_sequences.is_empty());

    // Switching the provider/model invalidates coverage and reuse; old rows stay.
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model-v2".to_string(),
                version: "2".to_string(),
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
        .expect("switch provider");
    let switched_preview = admin
        .analysis_batch_preview(&scope)
        .expect("switched preview");
    assert_eq!(switched_preview.reusable_units, 0);
    assert_eq!(switched_preview.pending_units, 21);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage3");
    assert_eq!(coverage.tasks[2].covered_assets, 0);
    assert_eq!(coverage.tasks[2].partial_assets, 0);
    assert_eq!(coverage.tasks[2].pending_assets, 4);
    {
        let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM analysis_vectors", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 21, "old vectors must be retained");
    }

    stop_core(proc);
}

#[test]
fn coverage_separates_authoritative_descriptions_and_excludes_trashed() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add root")
        .root
        .root_id;
    let mut items = Vec::new();
    for code in SampleCode::ALL {
        let mut metadata = samples::sample_metadata(code);
        if matches!(code, SampleCode::A | SampleCode::B) {
            metadata.description = Some(format!("manual description {}", code.relative_path()));
        } else {
            metadata.description = None;
        }
        items.push(ImportManifestItem {
            source: code.relative_path().to_string(),
            files: None,
            metadata: Some(metadata),
            frame_structure: Some(samples::sample_frame_structure(code)),
            placement: None,
        });
    }
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit");
    };
    let assets: HashMap<SampleCode, String> = SampleCode::ALL
        .iter()
        .zip(result.items)
        .map(|(code, item)| (*code, item.asset_id.unwrap()))
        .collect();
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    assert_eq!(coverage.total_active, 4);
    assert_eq!(coverage.authoritative_descriptions.covered, 2);
    assert_eq!(coverage.authoritative_descriptions.total, 4);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 0);
    assert_eq!(coverage.machine_suggestions.total, 4);

    configure_provider(&mut admin, &server, 1, vec![TaskKind::SemanticAnalysis]);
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
        TaskKind::SemanticAnalysis,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::SemanticAnalysis,
                asset_ids: None,
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("submit");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov2");
    // Machine suggestions are counted separately from authoritative descriptions.
    assert_eq!(coverage.authoritative_descriptions.covered, 2);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 4);
    assert_eq!(coverage.tasks[0].covered_assets, 4);

    // Trash A: immediate exclusion from coverage denominator and numerator.
    let trash = admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: assets[&SampleCode::A].clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    assert_eq!(trash.status, BatchStatus::Succeeded);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov3");
    assert_eq!(coverage.total_active, 3);
    assert_eq!(coverage.authoritative_descriptions.covered, 1);
    assert_eq!(coverage.authoritative_descriptions.total, 3);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 3);
    assert_eq!(coverage.tasks[0].covered_assets, 3);
    assert_eq!(coverage.tasks[0].pending_assets, 0);
    // Explicit asset_ids including the trashed asset exclude it as not_active.
    let preview = admin
        .analysis_batch_preview(&AnalysisBatchParams {
            task_kind: TaskKind::SemanticAnalysis,
            asset_ids: Some(vec![
                assets[&SampleCode::A].clone(),
                assets[&SampleCode::B].clone(),
            ]),
            retry_failed: Some(false),
            asset_class: None,
            collection_id: None,
        })
        .expect("preview");
    assert_eq!(preview.eligible_assets, 1);
    assert_eq!(preview.reusable_units, 1);
    assert_eq!(preview.excluded.len(), 1);
    assert_eq!(preview.excluded[0].reason, "not_active");
    stop_core(proc);
}

#[test]
fn batch_submit_idempotency_records_covered_active_jobs() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 250;
    }
    let (proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    let assets = import_codes(
        &mut admin,
        &samples_root,
        &[SampleCode::A, SampleCode::B, SampleCode::D],
    );
    configure_provider(&mut admin, &server, 1, vec![TaskKind::SemanticAnalysis]);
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
        TaskKind::SemanticAnalysis,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let all_scope = AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: None,
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let first = admin
        .analysis_batch_submit(&all_scope, None)
        .expect("first submit");
    assert_eq!(first.unit_count, 3);
    // A subset request is covered by the active full-library job and must
    // return the same job. This path must persist the supplied idempotency key.
    let subset = AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: Some(vec![assets[&SampleCode::D].asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let covered = admin
        .analysis_batch_submit(&subset, Some("covered-key"))
        .expect("covered submit");
    assert_eq!(covered.job_id, first.job_id);
    assert_eq!(covered.unit_count, first.unit_count);
    let job = wait_job(&mut admin, &first.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    assert_eq!(server.call_count(), 3);

    // Retrying the same key after the job became terminal must replay the
    // original result idempotently instead of creating another batch.
    let replay = admin
        .analysis_batch_submit(&subset, Some("covered-key"))
        .expect("replay covered key");
    assert_eq!(replay.job_id, first.job_id);
    assert_eq!(server.call_count(), 3);
    let db = db_conn(&library);
    let job_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE kind = 'analysis_batch'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(job_count, 1, "no duplicate batch job may be created");
    let audit_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.analysis.batch.submit'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        audit_count, 1,
        "covered submissions do not add authority audits"
    );

    // Same key with different params conflicts.
    let different = AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: Some(vec![assets[&SampleCode::A].asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let conflict = expect_api_error(admin.analysis_batch_submit(&different, Some("covered-key")));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );
    stop_core(proc);
}

#[test]
fn batch_coverage_tracks_empty_scopes_imports_and_changed_inputs() {
    let (tmp, library, runtime, log, samples_root) = make_workspace();
    let second_root = tmp.path().join("more-samples");
    samples::write_sample_tree(&second_root).expect("second import root");
    let server = StubServer::start();
    server.config.lock().unwrap().delay_ms = 1200;
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::A]);
    let task = TaskKind::TextEmbedding;
    configure_provider(&mut admin, &server, 1, vec![task]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: None,
                daily_budget_cents: Some(100),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("budget");
    set_policy(
        &mut admin,
        task,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let mut writer = issue_writer(&mut admin, &runtime);
    let all = AnalysisBatchParams {
        task_kind: task,
        asset_ids: None,
        retry_failed: None,
        asset_class: None,
        collection_id: None,
    };
    let first = admin.analysis_batch_submit(&all, None).expect("full batch");
    wait_until("first text in flight", || {
        (server.calls().len() == 1).then_some(())
    });
    server.config.lock().unwrap().delay_ms = 0;

    let stills = AnalysisBatchByClassParams {
        task_kind: task,
        asset_class: AssetClass::StaticImage,
        retry_failed: None,
    };
    let empty = admin
        .analysis_batch_submit_by_class(&stills, Some("empty"))
        .expect("empty class");
    assert_eq!(empty.unit_count, 0);
    assert_eq!(empty.estimated_cost_cents, 0);
    assert_ne!(empty.job_id, first.job_id);

    import_codes(&mut admin, &second_root, &[SampleCode::D]);
    let added = admin
        .analysis_batch_submit_by_class(&stills, None)
        .expect("newly imported still");
    assert_eq!(added.unit_count, 1);
    assert_ne!(added.job_id, first.job_id);
    assert_eq!(
        admin
            .analysis_batch_submit_by_class(&stills, Some("empty"))
            .expect("replay"),
        empty
    );

    update_summary(&mut writer, &assets[&SampleCode::A].asset_id, 1, "new text");
    let sequences = AnalysisBatchByClassParams {
        asset_class: AssetClass::FrameSequence,
        ..stills
    };
    let changed = admin
        .analysis_batch_submit_by_class(&sequences, None)
        .expect("changed text");
    assert_ne!(changed.job_id, first.job_id);
    assert_eq!(changed.unit_count, 1);
    for job in [empty, added, changed] {
        let finished = wait_job(&mut admin, &job.job_id);
        assert_eq!(finished.status, JobStatus::Succeeded, "{finished:?}");
        assert_eq!(batch_result(&finished).counts.succeeded, job.unit_count);
    }
    assert_eq!(
        admin
            .analysis_batch_preview(&all)
            .expect("reuse")
            .reusable_units,
        2
    );
    assert_eq!(server.call_count(), 3);
    stop_core(proc);
}

#[test]
fn queued_units_deduplicate_across_auto_and_batch_triggers() {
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
                daily_budget_cents: Some(100),
                max_concurrency: Some(3),
            },
            None,
        )
        .expect("settings");
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    let mut writer = issue_writer(&mut admin, &runtime);
    update_summary(&mut writer, &asset_id, 1, "queued v2");

    let (unit_id, first_digest) = wait_until("auto unit queued and waiting", || {
        let db = db_conn(&library);
        let row: Option<(i64, String, Option<String>, String)> = db
            .query_row(
                "SELECT unit_id, status, wait_reason, input_digest FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND asset_id = ?1
                 ORDER BY unit_id DESC LIMIT 1",
                [&asset_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .ok();
        match row {
            Some((id, status, Some(reason), digest))
                if status == "queued" && reason == "derived_paused" =>
            {
                Some((id, digest))
            }
            _ => None,
        }
    });

    update_summary(&mut writer, &asset_id, 2, "queued v3");
    let second_digest = wait_until("queued unit retargeted in place", || {
        let db = db_conn(&library);
        let rows: Vec<(i64, String, String, String)> = db
            .prepare(
                "SELECT unit_id, status, input_digest, COALESCE(wait_reason, '')
                 FROM analysis_units WHERE task_kind = 'text_embedding' AND asset_id = ?1
                 ORDER BY unit_id ASC",
            )
            .unwrap()
            .query_map([&asset_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        if rows.len() == 1
            && rows[0].0 == unit_id
            && rows[0].1 == "queued"
            && rows[0].2 != first_digest
        {
            Some(rows[0].2.clone())
        } else {
            None
        }
    });
    assert_ne!(first_digest, second_digest);

    // Overlapping manual batch reuses the same queued unit.
    let params = AnalysisBatchParams {
        task_kind: TaskKind::TextEmbedding,
        asset_ids: Some(vec![asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let submit = admin
        .analysis_batch_submit(&params, None)
        .expect("submit overlapping batch");
    assert_eq!(submit.unit_count, 1);
    wait_until("batch attached to queued unit", || {
        let db = db_conn(&library);
        let rows: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE task_kind = 'text_embedding' AND status = 'queued'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let job_item_unit: Option<i64> = db
            .query_row(
                "SELECT unit_id FROM job_items WHERE job_id = ?1 AND item_index = 0",
                [&submit.job_id],
                |row| row.get(0),
            )
            .ok();
        if rows == 1 && job_item_unit == Some(unit_id) {
            Some(())
        } else {
            None
        }
    });

    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_coverage(
        &mut admin,
        |coverage| coverage.tasks[1].covered_assets == 1,
        "deduped text embedding",
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        server.call_count(),
        1,
        "exactly one provider call per input identity"
    );
    let calls = server.calls();
    validate_provider_request(&calls[0]);
    assert!(
        calls[0]["input"]["text"]
            .as_str()
            .unwrap()
            .contains("queued v3")
    );
    let db = db_conn(&library);
    let total_units: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_units WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(total_units, 1, "no duplicate rows for the same queued work");
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 1);
    assert_eq!(usage.entries.len(), 1);
    stop_core(proc);
}

#[test]
fn delayed_visual_result_is_stale_after_provider_switch() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 500;
    }
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let assets = import_codes(&mut admin, &samples_root, &[SampleCode::D]);
    let asset_id = assets[&SampleCode::D].asset_id.clone();
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "m1".to_string(),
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
        .expect("provider m1");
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
    let params = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let submit = admin
        .analysis_batch_submit(&params, None)
        .expect("submit visual");
    wait_until("visual call in flight", || {
        (server.call_count() == 1
            && db_conn(&library)
                .query_row(
                    "SELECT COUNT(*) FROM analysis_units
                     WHERE task_kind = 'visual_embedding' AND status = 'running'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
                == 1)
            .then_some(())
    });
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "m2".to_string(),
                version: "2".to_string(),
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
        .expect("provider m2");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(
        job.status,
        JobStatus::Failed,
        "late result must not succeed: {job:?}"
    );
    let result = batch_result(&job);
    assert_eq!(result.counts.succeeded, 0);
    assert_eq!(result.items[0].status, "stale");
    assert_eq!(
        result.items[0].error.as_ref().unwrap().reason,
        "input_changed"
    );
    let db = db_conn(&library);
    let unit_status: String = db
        .query_row(
            "SELECT status FROM analysis_units WHERE task_kind = 'visual_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unit_status, "skipped");
    let stored: Vec<(String, String, String)> = db
        .prepare("SELECT provider_id, model, model_version FROM analysis_vectors")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        stored,
        vec![("stub".to_string(), "m1".to_string(), "1".to_string())]
    );
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 2, "dispatched call cost stays consumed");
    assert_eq!(usage.entries.len(), 1);
    assert_eq!(usage.entries[0].status, "succeeded");
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    assert_eq!(coverage.tasks[2].covered_assets, 0);
    assert_eq!(coverage.tasks[2].pending_assets, 1);

    // A fresh call for the current provider produces the current result.
    server.config.lock().unwrap().delay_ms = 0;
    let retry_params = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let again = admin
        .analysis_batch_submit(&retry_params, None)
        .expect("submit m2");
    let job2 = wait_job(&mut admin, &again.job_id);
    assert_eq!(job2.status, JobStatus::Succeeded, "m2 job: {job2:?}");
    assert_eq!(server.call_count(), 2);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage2");
    assert_eq!(coverage.tasks[2].covered_assets, 1);
    assert_eq!(
        db_conn(&library)
            .query_row::<i64, _, _>("SELECT COUNT(*) FROM analysis_vectors", [], |row| row
                .get(0))
            .unwrap(),
        2,
        "old result retained under old key"
    );
    stop_core(proc);
}
