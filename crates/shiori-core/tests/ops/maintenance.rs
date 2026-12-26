use super::support::*;
use super::*;

#[test]
fn maintenance_rebuild_index_search_and_all_scope() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    let (asset_d, version_d) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&[version_a.clone(), version_d.clone()]);
    let baseline_a = ws.get_asset(&asset_a);
    let generation_before = ws.admin.server_info().expect("info").index_generation;
    let search_docs_before = db_count(
        &open_db(&ws.library),
        "SELECT COUNT(*) FROM search_documents",
    );
    let derived_before = db_count(
        &open_db(&ws.library),
        "SELECT COUNT(*) FROM derived_outputs",
    );
    let preview_files_before = fs::read_dir(ws.library.join("derived").join("previews"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("pv_"))
        .count();
    assert!(search_docs_before >= 2);
    assert!(derived_before >= 2);
    assert!(preview_files_before > 0);

    // Provider/settings and usage/outbound ledger rows must survive rebuilds.
    let provider_id = "rebuild-provider".to_string();
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: provider_id.clone(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: "http://127.0.0.1:1/analyze".to_string(),
                model: "model-b".to_string(),
                version: "v1".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis],
                cost_cents_per_call: 0,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set provider");
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(55),
                max_concurrency: Some(3),
            },
            None,
        )
        .expect("set settings");
    let now_text = "2026-12-19T10:00:00Z";
    {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO analysis_units(task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json, provider_id, model,
                model_version, job_id, created_at, updated_at, started_at, finished_at)
             VALUES ('semantic_analysis', ?1, ?2, '', 'seed-digest', 'manual', 'succeeded',
                NULL, 1, NULL, ?3, 'model-b', 'v1', NULL, ?4, ?4, ?4, ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_results(task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, result_json, created_at)
             VALUES ('semantic_analysis', ?1, ?2, '', 'seed-digest', ?3, 'model-b', 'v1',
                '{\"summary\":\"seed\"}', ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_vectors(task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, dimensions, vector_json, created_at)
             VALUES ('text_embedding', ?1, ?2, '', 'seed-vector', ?3, 'model-b', 'v1', 2,
                '[1.0,0.0]', ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_usage(day, job_id, unit_id, task_kind, asset_id, version_id,
                frame_key, provider_id, model, model_version, input_digest, cost_cents, status,
                created_at, settled_at, failure_reason)
             VALUES ('2026-12-19', NULL, NULL, 'semantic_analysis', ?1, ?2, '', ?3, 'model-b',
                'v1', 'seed-digest', 0, 'succeeded', ?4, ?4, NULL)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_outbound_log(at, job_id, unit_id, task_kind, asset_id,
                version_id, frame_key, provider_id, model, model_version, input_digest, endpoint,
                http_status, outcome, error_reason, duration_ms, request_bytes, response_bytes)
             VALUES (?1, NULL, NULL, 'semantic_analysis', ?2, ?3, '', ?4, 'model-b', 'v1',
                'seed-digest', 'http://127.0.0.1:1/analyze', 200, 'success', NULL, 5, 10, 20)",
            params![now_text, asset_a, version_a, provider_id],
        )
        .unwrap();
    }

    // Conflicts while paused.
    ws.admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused_error = expect_api_error(ws.admin.admin_maintenance_rebuild_index(
        &RebuildIndexParams {
            scope: Some(RebuildIndexScope::Search),
        },
        None,
    ));
    assert_eq!(paused_error.code, ErrorCode::Conflict);
    assert_eq!(paused_error.details["reason"], json!("derived_paused"));
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM search_documents"
        ),
        search_docs_before
    );
    ws.admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    ws.admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    let index_error = expect_api_error(ws.admin.admin_maintenance_rebuild_index(
        &RebuildIndexParams {
            scope: Some(RebuildIndexScope::Search),
        },
        None,
    ));
    assert_eq!(index_error.code, ErrorCode::Conflict);
    assert_eq!(index_error.details["reason"], json!("index_paused"));
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM search_documents"
        ),
        search_docs_before
    );
    ws.admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
    let invalid_scope = expect_api_error(ws.admin.call_value(
        "admin.maintenance.rebuild_index",
        json!({ "scope": "bogus" }),
        None,
    ));
    assert_eq!(invalid_scope.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_scope.details["field"], json!("scope"));
    assert_eq!(invalid_scope.details["reason"], json!("invalid_value"));

    // scope=search preserves analysis tables and configuration.
    let search_result = ws
        .admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::Search),
            },
            None,
        )
        .expect("rebuild search");
    assert_eq!(search_result.scope, "search");
    assert!(search_result.cleared_search_documents >= search_docs_before as u64);
    assert!(search_result.cleared_derived_outputs >= derived_before as u64);
    assert!(search_result.cleared_outbox_entries > 0);
    assert!(search_result.removed_preview_files >= preview_files_before as u64);
    assert_eq!(search_result.cleared_analysis_units, 0);
    assert_eq!(search_result.cleared_analysis_results, 0);
    assert_eq!(search_result.cleared_analysis_vectors, 0);
    assert_eq!(search_result.scheduled_version_stats, 2);
    assert_eq!(search_result.scheduled_previews, 2);
    assert!(search_result.search_documents_reconcile);
    assert!(search_result.index_generation > generation_before);
    {
        let db = open_db(&ws.library);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_units"), 1);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_results"), 1);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_vectors"), 1);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_usage"), 1);
        assert_eq!(
            db_count(&db, "SELECT COUNT(*) FROM analysis_outbound_log"),
            1
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = open_db(&ws.library);
        let pending = db_count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        );
        let reconcile: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
                [],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let docs = db_count(&db, "SELECT COUNT(*) FROM search_documents");
        let old_preview_gone = fs::read_dir(ws.library.join("derived").join("previews"))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with("pv_"))
                    .count()
            })
            .unwrap_or(0);
        if pending == 0 && reconcile == "false" && docs >= 2 && old_preview_gone > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "rebuild search timeout");
        std::thread::sleep(Duration::from_millis(50));
    }
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            ..SearchParams::default()
        })
        .expect("search after rebuild");
    assert!(search.items.iter().any(|card| card.asset_id == asset_a));
    let after_search_asset = ws.get_asset(&asset_a);
    assert_eq!(
        after_search_asset.metadata_revision,
        baseline_a.metadata_revision
    );
    assert_eq!(
        after_search_asset.version.frame_map,
        baseline_a.version.frame_map
    );
    assert_eq!(
        after_search_asset.version.sequences,
        baseline_a.version.sequences
    );

    // Idempotent scope=all rebuild clears analysis tables but preserves config.
    let generation_before_all = ws.admin.server_info().expect("info").index_generation;
    let all_params = RebuildIndexParams {
        scope: Some(RebuildIndexScope::All),
    };
    let all_result = ws
        .admin
        .admin_maintenance_rebuild_index(&all_params, Some("rebuild-all-key"))
        .expect("rebuild all");
    assert_eq!(all_result.scope, "all");
    assert!(all_result.cleared_analysis_units >= 1);
    assert!(all_result.cleared_analysis_results >= 1);
    assert!(all_result.cleared_analysis_vectors >= 1);
    assert_eq!(all_result.scheduled_version_stats, 2);
    assert_eq!(all_result.scheduled_previews, 2);
    assert!(all_result.search_documents_reconcile);
    assert!(all_result.index_generation > generation_before_all);
    {
        let db = open_db(&ws.library);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_units"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_results"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_vectors"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_usage"), 1);
        assert_eq!(
            db_count(&db, "SELECT COUNT(*) FROM analysis_outbound_log"),
            1
        );
        assert_eq!(
            db_count(
                &db,
                "SELECT COUNT(*) FROM analysis_providers WHERE provider_id = 'rebuild-provider'"
            ),
            1
        );
        let budget: i64 = db
            .query_row(
                "SELECT daily_budget_cents FROM analysis_settings WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(budget, 55);
    }
    let replayed = ws
        .admin
        .admin_maintenance_rebuild_index(&all_params, Some("rebuild-all-key"))
        .expect("replay rebuild");
    assert_eq!(replayed, all_result);
    let reused = expect_api_error(ws.admin.admin_maintenance_rebuild_index(
        &RebuildIndexParams {
            scope: Some(RebuildIndexScope::Search),
        },
        Some("rebuild-all-key"),
    ));
    assert_eq!(reused.code, ErrorCode::Conflict);
    assert_eq!(
        reused.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(100),
            asset_id: None,
            session_id: None,
            command: Some("admin.maintenance.rebuild_index".to_string()),
            result: None,
        })
        .expect("audit rebuild");
    assert!(audit.events.len() >= 2);
    let last_audit = audit
        .events
        .iter()
        .rev()
        .find(|event| event.resource.as_deref() == Some("maintenance:index"))
        .expect("successful rebuild audit");
    assert_eq!(last_audit.resource.as_deref(), Some("maintenance:index"));
    assert_eq!(last_audit.detail["scope"], json!("all"));
    assert_eq!(last_audit.detail["scheduled_previews"], json!(2));

    // Wait for rebuilt index/preview/stats and confirm authority unchanged.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = open_db(&ws.library);
        let pending = db_count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        );
        let reconcile: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
                [],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let docs = db_count(&db, "SELECT COUNT(*) FROM search_documents");
        let previews: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE output_kind='preview' AND content_sha256 != ''",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if pending == 0 && reconcile == "false" && docs >= 2 && previews >= 2 {
            break;
        }
        assert!(Instant::now() < deadline, "rebuild all timeout");
        std::thread::sleep(Duration::from_millis(50));
    }
    let search_again = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            ..SearchParams::default()
        })
        .expect("search after all rebuild");
    assert!(
        search_again
            .items
            .iter()
            .any(|card| card.asset_id == asset_a)
    );
    assert!(
        search_again
            .items
            .iter()
            .any(|card| card.asset_id == asset_d)
    );
    let after_all = ws.get_asset(&asset_a);
    assert_eq!(after_all.metadata_revision, baseline_a.metadata_revision);
    assert_eq!(after_all.version.version_id, baseline_a.version.version_id);
    assert_eq!(after_all.version.frame_map, baseline_a.version.frame_map);
}

#[test]
fn jobs_diagnose_findings_limits_and_read_only() {
    let mut ws = Workspace::start();
    // Fresh-library migrations schedule a reconcile pass; wait for the
    // background worker to drain it before asserting the clean baseline.
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams::default())
        .expect("clean diagnose")
        .reconcile
        .search_documents_reconcile
    {
        assert!(Instant::now() < ready_deadline, "startup reconcile timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Clean state.
    let clean = ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams::default())
        .expect("clean diagnose");
    assert_eq!(clean.server.library_schema_version, 23, "{clean:?}");
    assert!(!clean.server.derived_paused);
    assert!(!clean.server.index_paused);
    assert_eq!(
        clean.registered_kinds,
        vec![
            "analysis_batch".to_string(),
            "export_assets".to_string(),
            "import_commit".to_string(),
            "media_index".to_string(),
            "save_as".to_string()
        ]
    );
    assert!(clean.queues.is_empty());
    assert_eq!(clean.outbox.pending, 0);
    assert_eq!(clean.outbox.oldest_age_seconds, 0);
    assert!(!clean.reconcile.search_documents_reconcile);
    assert!(clean.jobs.is_empty());
    assert!(!clean.jobs_truncated);
    assert!(clean.findings.is_empty());

    // Pause index consumption so outbox/reconcile findings stay observable.
    ws.admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    let now_text = "2026-12-19T10:00:00Z";
    let failed_job = "00000000-0000-7000-8000-000000000010";
    let running_job = "00000000-0000-7000-8000-000000000011";
    let queued_retry = "00000000-0000-7000-8000-000000000012";
    let queued_orphan = "00000000-0000-7000-8000-000000000013";
    {
        let db = open_db(&ws.library);
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let insert_job = |job_id: &str,
                          kind: &str,
                          status: &str,
                          created_at: &str,
                          started_at: Option<&str>,
                          finished_at: Option<&str>,
                          attempts: i64,
                          error_json: Option<&str>| {
            db.execute(
                "INSERT INTO jobs(job_id, kind, status, owner_kind, owner_session_id,
                    library_visible, progress_completed, progress_total, result_json, error_json,
                    attempts, payload_json, created_at, started_at, finished_at, updated_at)
                 VALUES (?1, ?2, ?3, 'admin', NULL, 1, 0, 1, NULL, ?4, ?5, '{}', ?6, ?7, ?8, ?6)",
                params![
                    job_id,
                    kind,
                    status,
                    error_json,
                    attempts,
                    created_at,
                    started_at,
                    finished_at
                ],
            )
            .unwrap();
        };
        let terminal_error = json!({
            "code": "job_failed",
            "message": "failed",
            "retryable": false,
            "details": { "job_id": failed_job, "reason": "boom" }
        })
        .to_string();
        insert_job(
            failed_job,
            "import_commit",
            "failed",
            "2026-12-19T09:00:00Z",
            Some("2026-12-19T09:00:10Z"),
            Some("2026-12-19T09:02:00Z"),
            2,
            Some(&terminal_error),
        );
        insert_job(
            running_job,
            "export_assets",
            "running",
            "2026-12-19T09:50:00Z",
            Some("2026-12-19T09:50:30Z"),
            None,
            2,
            None,
        );
        insert_job(
            queued_retry,
            "unknown_future_kind",
            "queued",
            "2026-12-19T09:58:00Z",
            None,
            None,
            2,
            None,
        );
        insert_job(
            queued_orphan,
            "unknown_future_kind",
            "queued",
            "2026-12-19T09:59:30Z",
            None,
            None,
            1,
            None,
        );
        db.execute(
            "INSERT INTO job_items(job_id, item_index, payload_json, status, updated_at)
             VALUES (?1, 0, '{}', 'pending', ?2)",
            params![running_job, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO outbox(kind, payload_json, created_at, attempts, acknowledged_at)
             VALUES ('derived.metadata_stats', '{}', '2026-12-19T09:40:00Z', 0, NULL)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO settings(key, value) VALUES ('search_documents_reconcile', 'true')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )
        .unwrap();
    }
    let audit_before = db_count(&open_db(&ws.library), "SELECT COUNT(*) FROM audit_events");
    let event_seq_before = ws.admin.server_info().expect("info").event_seq;

    let diagnose = ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams::default())
        .expect("diagnose");
    assert!(diagnose.server.index_paused);
    assert!(!diagnose.server.derived_paused);
    assert_eq!(diagnose.queues.len(), 2, "{diagnose:?}");
    assert_eq!(diagnose.queues[0].kind, "export_assets");
    assert_eq!(diagnose.queues[0].status, "running");
    assert_eq!(diagnose.queues[0].count, 1);
    assert_eq!(diagnose.queues[0].oldest_age_seconds, 570);
    assert_eq!(diagnose.queues[1].kind, "unknown_future_kind");
    assert_eq!(diagnose.queues[1].status, "queued");
    assert_eq!(diagnose.queues[1].count, 2);
    assert_eq!(diagnose.queues[1].oldest_age_seconds, 120);
    assert_eq!(diagnose.outbox.pending, 1);
    assert_eq!(diagnose.outbox.oldest_age_seconds, 1200);
    assert!(diagnose.reconcile.search_documents_reconcile);
    assert_eq!(diagnose.jobs.len(), 3);
    assert!(!diagnose.jobs_truncated);
    let job_ids: Vec<&str> = diagnose
        .jobs
        .iter()
        .map(|job| job.job_id.as_str())
        .collect();
    assert_eq!(job_ids, vec![running_job, queued_retry, queued_orphan]);
    let first = &diagnose.jobs[0];
    assert_eq!(first.age_seconds, 570);
    assert!(first.stale);
    assert_eq!(first.attempts, 2);
    assert_eq!(first.pending_items, 1);
    assert_eq!(first.progress.total, 1);
    assert!(!diagnose.jobs[1].stale);
    assert_eq!(diagnose.jobs[1].age_seconds, 120);
    assert_eq!(diagnose.jobs[2].age_seconds, 30);

    let findings: std::collections::BTreeMap<&str, u32> = diagnose
        .findings
        .iter()
        .map(|finding| (finding.code.as_str(), finding.count))
        .collect();
    assert_eq!(
        findings.get("index_paused").copied(),
        Some(1),
        "{diagnose:?}"
    );
    assert_eq!(findings.get("outbox_backlog").copied(), Some(1));
    assert_eq!(findings.get("queued_no_runner").copied(), Some(2));
    assert_eq!(findings.get("reconcile_pending").copied(), Some(1));
    assert_eq!(findings.get("retrying").copied(), Some(2));
    assert_eq!(findings.get("stuck_running").copied(), Some(1));
    assert!(!findings.contains_key("derived_paused"));
    assert!(
        diagnose
            .findings
            .windows(2)
            .all(|pair| pair[0].code < pair[1].code),
        "findings must be sorted by code"
    );

    // Truncation and single-job lookup (terminal jobs included).
    let limited = ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id: None,
            stale_after_seconds: Some(300),
            limit: Some(2),
        })
        .expect("limited diagnose");
    assert!(limited.jobs_truncated);
    assert_eq!(
        limited
            .jobs
            .iter()
            .map(|job| job.job_id.as_str())
            .collect::<Vec<_>>(),
        vec![running_job, queued_retry]
    );
    let single = ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id: Some(failed_job.to_string()),
            stale_after_seconds: None,
            limit: None,
        })
        .expect("single job diagnose");
    assert!(!single.jobs_truncated);
    assert_eq!(single.jobs.len(), 1);
    let item = &single.jobs[0];
    assert_eq!(item.status, "failed");
    assert_eq!(item.age_seconds, 120);
    assert!(!item.stale);
    assert_eq!(item.error_reason.as_deref(), Some("boom"));

    let unknown = expect_api_error(ws.admin.admin_jobs_diagnose(&DiagnoseJobsParams {
        job_id: Some("00000000-0000-7000-8000-00000000ffff".to_string()),
        stale_after_seconds: None,
        limit: None,
    }));
    assert_eq!(unknown.code, ErrorCode::NotFound);
    assert!(unknown.details.is_empty());
    let empty_job = expect_api_error(ws.admin.admin_jobs_diagnose(&DiagnoseJobsParams {
        job_id: Some(String::new()),
        stale_after_seconds: None,
        limit: None,
    }));
    assert_eq!(empty_job.code, ErrorCode::InvalidRequest);
    assert_eq!(empty_job.details["field"], json!("job_id"));
    for (stale, reason) in [(Some(0u64), "out_of_range"), (Some(86_401), "out_of_range")] {
        let error = expect_api_error(ws.admin.admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id: None,
            stale_after_seconds: stale,
            limit: None,
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("stale_after_seconds"));
        assert_eq!(error.details["reason"], json!(reason));
    }
    let bad_type = expect_api_error(ws.admin.call_value(
        "admin.jobs.diagnose",
        json!({ "stale_after_seconds": "fast" }),
        None,
    ));
    assert_eq!(bad_type.details["reason"], json!("invalid_type"));
    for limit in [0u32, 201] {
        let error = expect_api_error(ws.admin.admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id: None,
            stale_after_seconds: None,
            limit: Some(limit),
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("limit"));
        assert_eq!(error.details["reason"], json!("out_of_range"));
    }

    assert_eq!(
        db_count(&open_db(&ws.library), "SELECT COUNT(*) FROM audit_events"),
        audit_before,
        "diagnose must be read-only"
    );
    assert_eq!(
        ws.admin.server_info().expect("info").event_seq,
        event_seq_before
    );
    ws.admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
}
