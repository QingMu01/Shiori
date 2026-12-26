use super::support::*;
use super::*;

#[test]
fn schema_v19_to_v20_preserves_analysis_and_adds_transcription() {
    let mut ws = Workspace::start();
    ws.admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::Ocr,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: None,
                outbound_authorized: true,
            },
            Some("ocr-policy-before"),
        )
        .expect("set ocr policy");
    let policies_before = ws.admin.analysis_policy_list().expect("policy list");
    assert!(
        policies_before
            .policies
            .iter()
            .any(|policy| policy.task_kind == TaskKind::Transcription)
    );
    ws.stop();

    // Simulate a v19 library: remove the v20 migration marker, derived media
    // index state and the new transcription policy row.
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute_batch(
            "INSERT INTO analysis_units(
                unit_id, task_kind, asset_id, version_id, input_digest, trigger, status,
                created_at, updated_at
             ) VALUES (50, 'text_embedding', 'a', 'v', 'digest', 'manual', 'queued', 't', 't');
             DELETE FROM analysis_units WHERE unit_id = 50;
             DROP TABLE IF EXISTS media_index_state;
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DELETE FROM schema_migrations WHERE version IN (20, 21, 22, 23);",
        )
        .unwrap();
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(19);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    ws.restart();
    let info = ws.admin.admin_server_info().expect("info after migration");
    assert_eq!(info.server.library_schema_version, 23);
    let policies = ws.admin.analysis_policy_list().expect("policies");
    let ocr = policies
        .policies
        .iter()
        .find(|policy| policy.task_kind == TaskKind::Ocr)
        .expect("ocr policy preserved");
    assert!(ocr.enabled);
    assert!(ocr.outbound_authorized);
    let transcription = policies
        .policies
        .iter()
        .find(|policy| policy.task_kind == TaskKind::Transcription)
        .expect("transcription policy seeded");
    assert!(!transcription.enabled);
    assert_eq!(transcription.trigger, AnalysisTrigger::Manual);
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v19-to-v23-")),
        "{backups:?}"
    );
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('media_index_state')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 9);
        let sequence: i64 = db
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM sqlite_sequence WHERE name = 'analysis_units'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            sequence >= 50,
            "analysis_units AUTOINCREMENT sequence was not preserved: {sequence}"
        );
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

    // Provider set accepts transcription and rejects unsupported switch tasks.
    let stub = ProviderStub::start();
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let switch_error = expect_api_error(ws.admin.analysis_switch_preview(&AnalysisSwitchParams {
        targets: vec![AnalysisSwitchTarget {
            task_kind: TaskKind::Transcription,
            provider_id: "stub".to_string(),
        }],
        asset_ids: None,
        asset_class: None,
        collection_id: None,
        retry_failed: None,
    }));
    assert_eq!(switch_error.code, ErrorCode::InvalidRequest);
    assert_eq!(switch_error.details["reason"], json!("unsupported_task"));
    let activate_error = expect_api_error(ws.admin.analysis_switch_activate(
        &AnalysisSwitchActivateParams {
            task_kind: TaskKind::Transcription,
            provider_id: "stub".to_string(),
            expected_generation: None,
            allow_partial: None,
        },
        Some("activate-transcription"),
    ));
    assert_eq!(activate_error.code, ErrorCode::InvalidRequest);
    assert_eq!(activate_error.details["reason"], json!("unsupported_task"));

    // Backup v20 validation and negative checks for the new table/policy.
    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("good").to_string_lossy().into_owned(),
            },
            Some("backup-v20"),
        )
        .expect("create backup");
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("verify");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.library_schema_version, Some(23));

    let missing_table = ws._tmp.path().join("bad-v20-table");
    copy_dir_recursive(Path::new(&backup.path), &missing_table);
    {
        let db = Connection::open(missing_table.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE media_index_state;").unwrap();
    }
    let verify_table = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_table.to_string_lossy().into_owned(),
        })
        .expect("verify missing table");
    assert!(!verify_table.valid);
    assert!(
        verify_table
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("schema v20")
                        && detail.contains("media_index_state"))),
        "{verify_table:?}"
    );

    let missing_policy = ws._tmp.path().join("bad-v20-policy");
    copy_dir_recursive(Path::new(&backup.path), &missing_policy);
    {
        let db = Connection::open(missing_policy.join("catalog.db")).unwrap();
        db.execute_batch("DELETE FROM analysis_policies WHERE task_kind = 'transcription';")
            .unwrap();
    }
    let verify_policy = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_policy.to_string_lossy().into_owned(),
        })
        .expect("verify missing policy");
    assert!(!verify_policy.valid);
    assert!(
        verify_policy
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("analysis_policies.transcription"))),
        "{verify_policy:?}"
    );

    let bad_restore = ws._tmp.path().join("bad-v20-restore");
    copy_dir_recursive(Path::new(&backup.path), &bad_restore);
    {
        let db = Connection::open(bad_restore.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE media_index_state;").unwrap();
    }
    let restore_error = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: bad_restore.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-v20-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-v20"),
        ),
    );
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("backup_path"));
    let reason = restore_error.details["reason"].as_str().unwrap_or("");
    assert!(
        reason == "backup_invalid" || reason == "backup_inconsistent",
        "{restore_error:?}"
    );
    let restore_detail = serde_json::to_string(&restore_error.details).unwrap_or_default();
    assert!(
        restore_detail.contains("schema v20") && restore_detail.contains("media_index_state"),
        "{restore_error:?}"
    );

    let restore_target = ws._tmp.path().join("restored-v20");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v20"),
        )
        .expect("restore");
    assert_eq!(restore.library_schema_version, 23);
    assert!(restore.derived_cleared);
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM media_index_state", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
        let policy: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'transcription'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(policy, 1);
    }
}
