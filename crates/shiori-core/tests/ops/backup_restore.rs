use super::support::*;
use super::*;

#[test]
fn backup_restore_roundtrip_clears_runtime_and_rebuilds() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    let (asset_d, version_d) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&[version_a.clone(), version_d.clone()]);

    // Metadata revision 2, collection membership (revision 3).
    let updated = ws
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("恢复标题".to_string()),
                        notes: Some("历史备注".to_string()),
                        tags_add: Some(vec!["恢复标签".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update metadata");
    assert_eq!(updated.success_count, 1, "{updated:?}");
    let collection = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "恢复集合".to_string(),
                    description: Some("保留集合".to_string()),
                }],
            },
            None,
        )
        .expect("create collection");
    let collection_id = collection.operations[0]
        .collection_id
        .clone()
        .expect("collection id");
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![asset_a.clone()],
                }],
            },
            None,
        )
        .expect("add member");
    let baseline = ws.get_asset(&asset_a);

    // Export target directory and session.
    let export_dir = ws.tmp_path("export-targets");
    fs::create_dir_all(&export_dir).unwrap();
    let library_id = ws.admin.server_info().unwrap().library_id;
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "restore-agent".to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::FullContentWrite),
            scope: Some(SessionScope {
                library_id: library_id.clone(),
            }),
            ttl_seconds: Some(86400),
            quota: None,
        })
        .expect("issue session");
    let old_session_id = issued.session.session_id.clone();
    let old_token = issued.token.clone();

    // Analysis configuration and preserved ledger rows.
    let provider_id = "restore-provider".to_string();
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: provider_id.clone(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: "http://127.0.0.1:1/analyze".to_string(),
                model: "model-a".to_string(),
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
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            Some("seed-idempotency"),
        )
        .expect("set settings");
    ws.admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::SemanticAnalysis,
                enabled: false,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some(provider_id.clone()),
                outbound_authorized: false,
            },
            None,
        )
        .expect("set policy");
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("set field policy");
    ws.admin
        .admin_controlled_terms_set(
            &ControlledTermSetParams {
                canonical: "恢复词".to_string(),
                aliases: vec!["restore-term".to_string()],
            },
            None,
        )
        .expect("set controlled term");

    // Pending and approved approvals.
    let pending = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "admin.retention.purge".to_string(),
                params: json!({ "items": [{ "asset_id": asset_a }] }),
                target_session_id: None,
            },
            None,
        )
        .expect("request pending approval");
    let approved_request = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "admin.retention.purge".to_string(),
                params: json!({ "items": [{ "asset_id": asset_d }] }),
                target_session_id: None,
            },
            None,
        )
        .expect("request approved approval");
    let approved = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approved_request.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve");
    assert_eq!(approved.status, ApprovalStatus::Approved);

    seed_restore_runtime_rows(
        &ws,
        &asset_a,
        &version_a,
        &old_session_id,
        &provider_id,
        &export_dir,
    );
    let destination = ws.tmp_path("backup-out").join("roundtrip");
    let info = ws.backup(&destination, None);
    let audit_before_backup: i64 = {
        let db = open_db(&ws.library);
        db_count(&db, "SELECT COUNT(*) FROM audit_events")
    };

    let target = ws.tmp_path("restored-library");
    let target_str = target.to_string_lossy().into_owned();
    let restore_params = BackupRestoreParams {
        backup_path: info.path.clone(),
        target_path: target_str.to_string(),
        expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
    };
    let result = ws
        .admin
        .admin_backup_restore(&restore_params, Some("restore-key-1"))
        .expect("restore");
    assert_eq!(result.library_id, library_id);
    assert_eq!(result.library_schema_version, 23);
    assert_eq!(result.backup_id, info.backup_id);
    assert_eq!(result.snapshot_sha256, info.snapshot_sha256);
    assert_eq!(result.blobs_verified, info.blob_count);
    assert!(result.sessions_revoked >= 1);
    assert!(result.derived_cleared);
    assert!(result.rebuild_required);
    assert!(result.requires_session_reissue);
    assert_eq!(
        PathBuf::from(&result.library_path),
        fs::canonicalize(target.parent().unwrap())
            .unwrap()
            .join(target.file_name().unwrap())
    );

    assert_restore_validation_errors(&mut ws, &info, &restore_params, &result, &target_str);
    assert_restored_catalog_cleared(&RestoreAssertions {
        target: &target,
        library_id: &library_id,
        info: &info,
        result: &result,
        provider_id: &provider_id,
        pending_approval_id: &pending.approval_id,
        approved_approval_id: &approved_request.approval_id,
    });
    let _ = audit_before_backup;
    // Start a new Core on the restored library and verify rebuild/reissue.
    let runtime2 = ws.tmp_path("runtime-restored");
    let log2 = ws.tmp_path("core-restored.log");
    let (mut proc2, mut admin2) = start_core_clock(&target, &runtime2, &log2, &ws.clock);
    let info2 = admin2.server_info().expect("restored server info");
    assert_eq!(info2.library_id, library_id);
    assert_eq!(info2.library_schema_version, 23);
    let events = admin2
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("events");
    assert_eq!(
        events.events.last().map(|event| event.event_type.as_str()),
        Some("library.restored")
    );

    wait_restored_rebuild(&target, &version_a, &log2);
    let old_data = ApiClient::connect_data(&runtime2, old_token).expect("connect old token");
    let mut old_data = old_data;
    let old_error = expect_api_error(old_data.session_info());
    assert_eq!(old_error.code, ErrorCode::Unauthenticated);
    assert_eq!(old_error.details["reason"], json!("session_revoked"));

    let new_issue = admin2
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "restored-agent".to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue on restored");
    let mut data2 = ApiClient::connect_data(&runtime2, new_issue.token).expect("connect new");
    let search = data2
        .assets_search(&SearchParams {
            query: Some("恢复标题".to_string()),
            ..SearchParams::default()
        })
        .expect("search restored");
    assert!(
        search.items.iter().any(|card| card.asset_id == asset_a),
        "restored search should find rebuilt index: {search:?}"
    );

    let restored_asset = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get restored asset")
        .items
        .into_iter()
        .next()
        .unwrap()
        .asset
        .expect("asset");
    assert_eq!(
        restored_asset.current_version_id,
        baseline.current_version_id
    );
    assert_eq!(restored_asset.metadata_revision, baseline.metadata_revision);
    assert_eq!(restored_asset.metadata.fields, baseline.metadata.fields);
    assert_eq!(
        restored_asset.metadata.history.len(),
        baseline.metadata.history.len()
    );
    assert_eq!(restored_asset.version.frame_map, baseline.version.frame_map);
    assert_eq!(restored_asset.version.sequences, baseline.version.sequences);
    assert_eq!(restored_asset.version.file_refs, baseline.version.file_refs);

    let preview_manifest = admin2
        .previews_get(&PreviewsGetParams {
            asset_id: asset_a.clone(),
            version_id: None,
            kind: PreviewKind::SlotOverlay,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview after restore");
    let preview_read = admin2
        .previews_read(&PreviewReadParams {
            preview_id: preview_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read preview after restore");
    assert_eq!(preview_read.mime, "image/png");
    assert!(preview_read.byte_length > 0);
    let _ = version_d;
    proc2.stop();
    ws.stop();
}

fn seed_restore_runtime_rows(
    ws: &Workspace,
    asset_a: &str,
    version_a: &str,
    old_session_id: &str,
    provider_id: &str,
    export_dir: &Path,
) {
    // Runtime rows that restore must clear or complete as failed.
    let queued_job = RESTORE_QUEUED_JOB;
    let running_job = RESTORE_RUNNING_JOB;
    let queued_delivery = RESTORE_QUEUED_DELIVERY;
    let running_delivery = RESTORE_RUNNING_DELIVERY;
    let now_text = RESTORE_NOW;
    {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO jobs(job_id, kind, status, owner_kind, owner_session_id, library_visible,
                progress_completed, progress_total, result_json, error_json, attempts, payload_json,
                created_at, started_at, finished_at, updated_at)
             VALUES (?1, 'future_kind', 'queued', 'admin', NULL, 1, 0, 1, NULL, NULL, 1, '{}', ?2, NULL, NULL, ?2)",
            params![queued_job, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO jobs(job_id, kind, status, owner_kind, owner_session_id, library_visible,
                progress_completed, progress_total, result_json, error_json, attempts, payload_json,
                created_at, started_at, finished_at, updated_at)
             VALUES (?1, 'future_kind', 'running', 'admin', NULL, 1, 0, 1, NULL, NULL, 1, '{}', ?2, ?2, NULL, ?2)",
            params![running_job, now_text],
        )
        .unwrap();
        for job_id in [queued_job, running_job] {
            db.execute(
                "INSERT INTO job_items(job_id, item_index, payload_json, status, updated_at)
                 VALUES (?1, 0, '{}', 'pending', ?2)",
                params![job_id, now_text],
            )
            .unwrap();
        }
        for (delivery_id, job_id, status, started_at, target_name) in [
            (queued_delivery, queued_job, "queued", None, "rel-queued"),
            (
                running_delivery,
                running_job,
                "running",
                Some(now_text),
                "rel-running",
            ),
        ] {
            let target_path = export_dir.join(target_name).to_string_lossy().into_owned();
            db.execute(
                "INSERT INTO export_deliveries(delivery_id, job_id, owner_kind, owner_session_id,
                    library_visible, root_id, target_relative_path, target_path, status,
                    manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                    processor_id, processor_version, item_count, output_count, total_bytes,
                    created_at, started_at, delivered_at, failed_at, error_json)
                 VALUES (?1, ?2, 'admin', NULL, 1, '', ?3, ?3, ?4, NULL, NULL, NULL, NULL,
                    'shiori-export-frames', '1', 1, 0, 0, ?5, ?6, NULL, NULL, NULL)",
                params![
                    delivery_id,
                    job_id,
                    target_path,
                    status,
                    now_text,
                    started_at
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO export_delivery_items(delivery_id, item_index, asset_id, version_id,
                    bind_current, selection_json, status, output_count, output_bytes, error_json)
                 VALUES (?1, 0, ?2, ?3, 1, '{}', 'queued', 0, 0, NULL)",
                params![delivery_id, asset_a, version_a],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO analysis_units(task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json, provider_id, model,
                model_version, job_id, created_at, updated_at, started_at, finished_at)
             VALUES ('semantic_analysis', ?1, ?2, '', 'seed-digest', 'manual', 'succeeded',
                NULL, 1, NULL, ?3, 'model-a', 'v1', NULL, ?4, ?4, ?4, ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_results(task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, result_json, created_at)
             VALUES ('semantic_analysis', ?1, ?2, '', 'seed-digest', ?3, 'model-a', 'v1',
                '{\"summary\":\"seed\"}', ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_vectors(task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, dimensions, vector_json, created_at)
             VALUES ('text_embedding', ?1, ?2, '', 'seed-vector', ?3, 'model-a', 'v1', 2,
                '[1.0,0.0]', ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_usage(day, job_id, unit_id, task_kind, asset_id, version_id,
                frame_key, provider_id, model, model_version, input_digest, cost_cents, status,
                created_at, settled_at, failure_reason)
             VALUES ('2026-12-19', NULL, NULL, 'semantic_analysis', ?1, ?2, '', ?3, 'model-a',
                'v1', 'seed-digest', 0, 'succeeded', ?4, ?4, NULL)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_outbound_log(at, job_id, unit_id, task_kind, asset_id,
                version_id, frame_key, provider_id, model, model_version, input_digest, endpoint,
                http_status, outcome, error_reason, duration_ms, request_bytes, response_bytes)
             VALUES (?1, NULL, NULL, 'semantic_analysis', ?2, ?3, '', ?4, 'model-a', 'v1',
                'seed-digest', 'http://127.0.0.1:1/analyze', 200, 'success', NULL, 5, 10, 20)",
            params![now_text, asset_a, version_a, provider_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO upload_sessions(upload_id, session_id, target_placement, status,
                created_at, expires_at, expires_epoch, sealed_at, consumed_at, consumed_job_id,
                cancelled_at, created_by_json)
             VALUES ('00000000-0000-7000-8000-000000000301', ?1, '/', 'open', ?2, ?2, 1,
                NULL, NULL, NULL, NULL, '{}')",
            params![old_session_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO upload_files(upload_id, path, size_bytes, sha256, updated_at)
             VALUES ('00000000-0000-7000-8000-000000000301', 'a.png', 1, NULL, ?1)",
            params![now_text],
        )
        .unwrap();
        let import_root_id: String = db
            .query_row("SELECT root_id FROM import_roots LIMIT 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        db.execute(
            "INSERT INTO import_drafts(draft_id, owner_kind, owner_session_id, principal_kind,
                principal_id, adapter, root_id, plan_json, created_at, expires_at, expires_epoch,
                status, committed_job_id, committed_at, source_kind, upload_id)
             VALUES ('00000000-0000-7000-8000-000000000401', 'admin', NULL, 'human',
                'local-admin', NULL, ?1, '{}', ?2, ?2, 1, 'open', NULL, NULL, 'root', NULL)",
            params![import_root_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO draft_previews(preview_id, draft_id, item_index, manifest_json,
                relative_path, content_sha256, generated_at)
             VALUES ('dpv_00000000000000000000000000000001',
                '00000000-0000-7000-8000-000000000401', 0, '{}',
                'derived/previews/dpv_00000000000000000000000000000001.png', 'sha', ?1)",
            params![now_text],
        )
        .unwrap();
    }
}

fn assert_restore_validation_errors(
    ws: &mut Workspace,
    info: &BackupInfo,
    restore_params: &BackupRestoreParams,
    result: &RestoreResult,
    target_str: &str,
) {
    // Idempotent replay and mismatched expected hash.
    let replay = ws
        .admin
        .admin_backup_restore(restore_params, Some("restore-key-1"))
        .expect("replay restore");
    assert_eq!(&replay, result);
    let reused = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: info.path.clone(),
            target_path: ws.tmp_path("another-target").to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        Some("restore-key-1"),
    ));
    assert_eq!(reused.code, ErrorCode::Conflict);
    assert_eq!(
        reused.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    let mismatch = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: ws
                    .tmp_path("mismatch-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: Some("0".repeat(64)),
            },
            None,
        ),
    );
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert_eq!(mismatch.details["field"], json!("expected_snapshot_sha256"));
    assert_eq!(
        mismatch.details["reason"],
        json!("snapshot_sha256_mismatch")
    );
    let target_exists = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: info.path.clone(),
            target_path: target_str.to_string(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(target_exists.code, ErrorCode::Conflict);
    assert_eq!(target_exists.details["reason"], json!("target_exists"));
    let overlap_target = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: ws
                    .library
                    .join("restore-inside")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ),
    );
    assert_eq!(overlap_target.details["reason"], json!("path_not_allowed"));
    let relative_target = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: info.path.clone(),
            target_path: "relative/target".to_string(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(relative_target.details["reason"], json!("invalid_path"));
    #[cfg(unix)]
    {
        let link_parent = ws.tmp_path("symlink-parent");
        std::os::unix::fs::symlink(ws.tmp_path("real-parent"), &link_parent).unwrap();
        fs::create_dir_all(ws.tmp_path("real-parent")).unwrap();
        let symlink_target = link_parent.join("child");
        let symlink_error = expect_api_error(ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: symlink_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ));
        assert_eq!(
            symlink_error.details["reason"],
            json!("symlink_not_allowed")
        );
    }
}

#[test]
fn backup_restore_rejects_inconsistent_catalogs_and_allows_purged_blobs() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(std::slice::from_ref(&version_a));
    let source = ws.tmp_path("backup-out").join("inconsistent-source");
    let info = ws.backup(&source, None);
    let backup_path = PathBuf::from(&info.path);

    // Metadata history gap.
    let copy = ws.tmp_path("bad-restores").join("history-gap");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE assets SET metadata_revision = metadata_revision + 5 WHERE asset_id = ?1",
            params![asset_a],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_history_gap = ws.tmp_path("restore-history-gap");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_history_gap,
        "reference_integrity_failed",
    );

    // Frame rect outside source bounds.
    let copy = ws.tmp_path("bad-restores").join("frame-bounds");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        let raw: String = db
            .query_row(
                "SELECT frame_map_json FROM asset_versions WHERE version_id = ?1",
                params![version_a],
                |row| row.get(0),
            )
            .unwrap();
        let mut frame_map: Value = serde_json::from_str(&raw).unwrap();
        frame_map["frames"][0]["rect"]["width"] = json!(9999);
        db.execute(
            "UPDATE asset_versions SET frame_map_json = ?1 WHERE version_id = ?2",
            params![serde_json::to_string(&frame_map).unwrap(), version_a],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_frame_bounds = ws.tmp_path("restore-frame-bounds");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_frame_bounds,
        "reference_integrity_failed",
    );

    // Dangling relation target.
    let copy = ws.tmp_path("bad-restores").join("relation-target");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute(
            "INSERT INTO asset_relations(asset_id, kind, target_asset_id, source_json)
             VALUES (?1, 'references', '00000000-0000-7000-8000-00000000ffff', '{}')",
            params![asset_a],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_relation_target = ws.tmp_path("restore-relation-target");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_relation_target,
        "reference_integrity_failed",
    );

    // Approval JSON is not parseable.
    let copy = ws.tmp_path("bad-restores").join("approval-json");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute(
            "INSERT INTO approvals(approval_id, action, requester_kind, requester_session_id,
                requester_principal_id, target_session_id, params_json, payload_digest,
                preview_digest, status, created_at, expires_at, expires_epoch)
             VALUES ('00000000-0000-7000-8000-000000000501', 'admin.retention.purge', 'admin',
                NULL, 'local-admin', NULL, '{broken', ?1, ?2, 'pending',
                '2026-12-19T10:00:00Z', '2026-12-19T11:00:00Z', 1766142000)",
            params!["a".repeat(64), "b".repeat(64)],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_approval_json = ws.tmp_path("restore-approval-json");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_approval_json,
        "reference_integrity_failed",
    );

    // Delivered export without a manifest is inconsistent.
    let copy = ws.tmp_path("bad-restores").join("delivery-state");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute(
            "INSERT INTO export_deliveries(delivery_id, job_id, owner_kind, owner_session_id,
                library_visible, root_id, target_relative_path, target_path, status,
                manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                processor_id, processor_version, item_count, output_count, total_bytes,
                created_at, started_at, delivered_at, failed_at, error_json)
             VALUES ('00000000-0000-7000-8000-000000000601',
                '00000000-0000-7000-8000-000000000701', 'admin', NULL, 1, '', '/tmp/x', '/tmp/x',
                'delivered', NULL, NULL, NULL, NULL, 'shiori-export-frames', '1', 0, 0, 0,
                '2026-12-19T10:00:00Z', '2026-12-19T10:00:00Z', '2026-12-19T10:00:00Z', NULL, NULL)",
            [],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_delivery_state = ws.tmp_path("restore-delivery-state");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_delivery_state,
        "reference_integrity_failed",
    );

    // The current Core library remains usable.
    let _ = ws.get_asset(&asset_a);
    ws.stop();

    // Purged assets do not require their blobs in the backup.
    let mut ws = Workspace::start();
    let (purged_asset, purged_version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&[purged_version]);
    let asset = ws.get_asset(&purged_asset);
    let blob_sha = asset.version.file_refs[0].blob_sha256.clone();
    let blob_path = ws
        .library
        .join("blobs")
        .join(&blob_sha[..2])
        .join(&blob_sha[2..4])
        .join(&blob_sha);
    let purge = ws
        .admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: purged_asset.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge asset");
    assert_eq!(purge.status, BatchStatus::Succeeded);
    wait_for("condition", Duration::from_secs(5), || !blob_path.exists());
    let destination = ws.tmp_path("backup-out").join("purged");
    let info = ws.backup(&destination, None);
    assert_eq!(info.blob_count, 0);
    assert_eq!(info.blob_bytes, 0);
    let manifest: Value =
        serde_json::from_slice(&fs::read(PathBuf::from(&info.path).join("backup.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["blobs"], json!([]));
    assert_eq!(manifest["counts"]["assets"], json!(1));
    assert_eq!(manifest["counts"]["file_refs"], json!(1));
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: info.path.clone(),
        })
        .expect("verify purged backup");
    assert!(verified.valid, "{verified:?}");
    let target = ws.tmp_path("restored-purged");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("restore purged backup");
    assert_eq!(restore.blobs_verified, 0);
    assert!(
        restore
            .warnings
            .iter()
            .any(|warning| warning.contains("purged")),
        "{restore:?}"
    );
    let db = Connection::open(target.join("catalog.db")).unwrap();
    let lifecycle: String = db
        .query_row(
            "SELECT lifecycle FROM assets WHERE asset_id = ?1",
            params![purged_asset],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(lifecycle, "purged");
}

#[test]
fn backup_restore_migrates_v13_backup_and_cleans_failed_migration() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(std::slice::from_ref(&version_a));
    let library = ws.library.clone();
    let original_library_id = ws.admin.server_info().unwrap().library_id;
    ws.stop();
    downgrade_to_v13(&library);

    let v13_backup = library.parent().unwrap().join("v13-backup");
    let snapshot_sha = build_backup_from_library(&library, &v13_backup, 13);

    // Use a fresh control Core to verify and restore the old-schema backup.
    let mut control = Workspace::start();
    let verified = control
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: v13_backup.to_string_lossy().into_owned(),
        })
        .expect("verify v13");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.library_schema_version, Some(13));
    assert_eq!(
        verified.snapshot_sha256.as_deref(),
        Some(snapshot_sha.as_str())
    );

    let target = control.tmp_path("v13-restored");
    let restored = control
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: v13_backup.to_string_lossy().into_owned(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(snapshot_sha.clone()),
            },
            None,
        )
        .expect("restore v13");
    assert_eq!(restored.library_id, original_library_id);
    assert_eq!(restored.library_schema_version, 23);
    assert!(
        restored
            .warnings
            .iter()
            .any(|warning| warning.contains("migrated from v13 to v23")),
        "{restored:?}"
    );
    {
        let db = Connection::open(target.join("catalog.db")).unwrap();
        let version: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 23);
        let policy: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'approval_policy'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(policy.contains("bulk_delete_threshold"));
        let restored_asset: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM assets WHERE asset_id = ?1",
                params![asset_a],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(restored_asset, 1);
        let meta: Value =
            serde_json::from_slice(&fs::read(target.join("library.json")).unwrap()).unwrap();
        assert_eq!(meta["schema_version"], json!(23));
    }
    let runtime3 = control.tmp_path("runtime-v13");
    let log3 = control.tmp_path("core-v13.log");
    let (mut proc3, mut admin3) = start_core_clock(&target, &runtime3, &log3, &control.clock);
    let asset = admin3
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get migrated")
        .items
        .into_iter()
        .next()
        .unwrap()
        .asset
        .expect("asset");
    assert_eq!(asset.current_version_id, version_a);
    proc3.stop();

    // Migration failure inside restore rolls back the staged catalog and
    // leaves no target or staging directory.
    let bad_backup = control.tmp_path("v13-bad-migration");
    copy_dir_recursive(&v13_backup, &bad_backup);
    {
        let db = Connection::open(bad_backup.join("catalog.db")).unwrap();
        db.execute("CREATE TABLE output_roots(x TEXT)", []).unwrap();
    }
    rehash_manifest(&bad_backup, |_| {});
    let bad_target = control.tmp_path("v13-bad-target");
    assert_restore_inconsistent(
        &mut control.admin,
        &bad_backup,
        &bad_target,
        "migration_failed",
    );
    let _ = control
        .admin
        .server_info()
        .expect("control core remains usable");
    control.stop();
}

#[test]
fn schema_v13_to_v15_migration_failure_rolls_back_and_retry_succeeds() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version_id));
    let library = ws.library.clone();
    let runtime = ws.runtime.clone();
    let log = ws.tmp_path("migration.log");
    ws.stop();
    downgrade_to_v13(&library);
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.execute("CREATE TABLE output_roots(x TEXT)", []).unwrap();
    }
    let mut proc = spawn_core(&library, &runtime, &log, &[]);
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("failed migration exits");
    assert!(!status.success());
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let version: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 13, "failed migration must roll back");
        let conflicting: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='output_roots'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(conflicting, 1);
        let v14_tables: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='approvals'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(v14_tables, 0);
        db.execute("DROP TABLE output_roots", []).unwrap();
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(13));
    let backups: Vec<String> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(backups[0].starts_with("migration-v13-to-v23-"));
    drop(proc);

    // Retrying succeeds and creates a fresh pre-migration backup.
    let (mut proc2, mut admin) = start_core(&library, &runtime, &log, &[]);
    let info = admin.server_info().expect("info");
    assert_eq!(info.library_schema_version, 23);
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        for table in ["transfer_receipts", "conflict_decisions"] {
            let present: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "{table} was not recreated by migration");
        }
        let epoch: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'event_stream_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(epoch, "0");
    }
    let backups: Vec<String> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups.len(), 2);
    assert!(
        backups
            .iter()
            .all(|name| name.starts_with("migration-v13-to-v23-"))
    );
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get after retry")
        .items
        .into_iter()
        .next()
        .unwrap()
        .asset
        .expect("asset");
    assert_eq!(asset.current_version_id, version_id);
    proc2.stop();
}

#[test]
fn migration_committed_catalog_with_stale_library_meta_restarts() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version_id));
    let library = ws.library.clone();
    ws.stop();
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(13);
    let mut bytes = serde_json::to_vec_pretty(&meta).unwrap();
    bytes.push(b'\n');
    fs::write(&meta_path, bytes).unwrap();

    let (mut proc, mut admin) = start_core(
        &library,
        &ws.runtime,
        &ws._log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    assert_eq!(
        admin.server_info().expect("info").library_schema_version,
        23
    );
    let meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset after restart")
        .items
        .into_iter()
        .next()
        .unwrap()
        .asset
        .expect("asset");
    assert_eq!(asset.current_version_id, version_id);
    proc.stop();
}
