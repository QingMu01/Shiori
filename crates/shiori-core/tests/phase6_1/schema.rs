use super::support::*;
use super::*;

#[test]
fn schema_v21_to_v22_migration_and_backup_receipt_validation() {
    let mut ws = Workspace::start();
    let src = ws._tmp.path().join("art.png");
    fs::write(&src, tiny_png(1)).unwrap();
    ws.write("art.png", &tiny_png(1));
    let (asset_id, _) = import_one(&mut ws, item("art.png"));
    ws.stop();

    // Simulate a schema v21 library: drop the v22 table and marker.
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute_batch(
            "DROP TABLE transfer_receipts;
             DROP TABLE conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (22, 23);",
        )
        .expect("downgrade schema");
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(21);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    ws.restart();
    let info = ws.admin.admin_server_info().expect("info after migration");
    assert_eq!(info.server.library_schema_version, 23);
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v21-to-v23-")),
        "{backups:?}"
    );
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let created: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name = 'transfer_receipts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(created, 1);
    }
    assert_eq!(ws.get_asset(&asset_id).asset_id, asset_id);

    // A receipt row is authoritative state preserved through backup/restore.
    write_receipt_direct(&ws.library.join("catalog.db"));
    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("v22").to_string_lossy().into_owned(),
            },
            Some("backup-v22"),
        )
        .expect("create backup");
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("verify backup");
    assert!(verified.valid, "{verified:?}");

    // Missing table in a v22 catalog is rejected.
    let bad_table = ws._tmp.path().join("bad-v22-table");
    copy_dir_recursive(Path::new(&backup.path), &bad_table);
    {
        let db = Connection::open(bad_table.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE transfer_receipts;").unwrap();
    }
    rehash_backup_manifest(&bad_table, |_| {});
    let verify_bad = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_table.to_string_lossy().into_owned(),
        })
        .expect("verify bad table");
    assert!(!verify_bad.valid);
    assert!(
        verify_bad
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("schema v22")
                        && detail.contains("transfer_receipts"))),
        "{verify_bad:?}"
    );

    // Row-level integrity (invalid direction/state pair or JSON) is rejected.
    let bad_row = ws._tmp.path().join("bad-v22-row");
    copy_dir_recursive(Path::new(&backup.path), &bad_row);
    {
        let db = Connection::open(bad_row.join("catalog.db")).unwrap();
        db.execute_batch(
            "UPDATE transfer_receipts SET state = 'imported', detail_json = '\"bad\"'
             WHERE transfer_id = 'direct-transfer-1'",
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_row, |_| {});
    let verify_bad_row = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_row.to_string_lossy().into_owned(),
        })
        .expect("verify bad row");
    assert!(!verify_bad_row.valid);
    assert!(
        verify_bad_row
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("transfer_receipts rows")
                        && detail.contains("direction/state"))),
        "{verify_bad_row:?}"
    );

    // Malformed receipt timestamps are rejected by verify and restore.
    let bad_timestamp = ws._tmp.path().join("bad-v22-timestamp");
    copy_dir_recursive(Path::new(&backup.path), &bad_timestamp);
    {
        let db = Connection::open(bad_timestamp.join("catalog.db")).unwrap();
        db.execute_batch(
            "UPDATE transfer_receipts
             SET created_at = 'not-a-timestamp', updated_at = '2026-12-24T00:00:00Z'
             WHERE transfer_id = 'direct-transfer-1'",
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_timestamp, |_| {});
    let verify_bad_timestamp = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_timestamp.to_string_lossy().into_owned(),
        })
        .expect("verify bad timestamp");
    assert!(!verify_bad_timestamp.valid);
    assert!(
        verify_bad_timestamp.issues.iter().any(|issue| {
            issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("invalid RFC3339 timestamps"))
        }),
        "{verify_bad_timestamp:?}"
    );
    let timestamp_restore_error = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: bad_timestamp.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-timestamp-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-timestamp"),
        ),
    );
    assert_eq!(timestamp_restore_error.code, ErrorCode::InvalidRequest);
    assert!(
        serde_json::to_string(&timestamp_restore_error.details)
            .unwrap_or_default()
            .contains("invalid RFC3339 timestamps"),
        "{timestamp_restore_error:?}"
    );

    let bad_restore = ws._tmp.path().join("bad-v22-restore");
    copy_dir_recursive(Path::new(&backup.path), &bad_restore);
    {
        let db = Connection::open(bad_restore.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE transfer_receipts SET package_digest = 'not-a-digest'
             WHERE transfer_id = 'direct-transfer-1'",
            [],
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_restore, |_| {});
    let restore_error = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: bad_restore.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-v22-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-v22"),
        ),
    );
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    let restore_detail = serde_json::to_string(&restore_error.details).unwrap_or_default();
    assert!(
        restore_detail.contains("transfer_receipts rows"),
        "{restore_error:?}"
    );

    let restored_target = ws._tmp.path().join("restored-v22");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restored_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v22"),
        )
        .expect("restore v22");
    assert_eq!(restored.library_schema_version, 23);
    let restored_db = Connection::open(restored_target.join("catalog.db")).unwrap();
    let count: i64 = restored_db
        .query_row("SELECT COUNT(*) FROM transfer_receipts", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1, "restore must preserve transfer receipts");
}
