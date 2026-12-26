use super::support::*;
use super::*;

#[test]
fn schema_v19_migration_backup_restore_and_lazy_rebuild() {
    let mut ws = Workspace::start();
    ws.write("notes/schema.txt", b"timed schema keyword alpha beta");
    let (asset_id, version_id) = ws.import_one("notes/schema.txt");
    let before_asset = ws.get_asset(&asset_id);
    ws.stop();

    downgrade_to_v18(&ws.library);
    ws.restart();
    let info = ws.admin.admin_server_info().expect("server info");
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
            .any(|name| name.starts_with("migration-v18-to-v23-")),
        "{backups:?}"
    );
    // Existing asset, version and content units survived; new tables are empty.
    let after_asset = ws.get_asset(&asset_id);
    assert_eq!(
        after_asset.current_version_id,
        before_asset.current_version_id
    );
    assert_eq!(after_asset.asset_class, AssetClass::Document);
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect preserved content");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert!(inspect.units_summary.total > 0);
    assert!(inspect.tracks.is_empty());
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let schema: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(schema, 23);
        for table in ["timed_tracks", "media_frames", "media_checkpoints"] {
            let count: i64 = db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('content_units')
                 WHERE name IN ('track_id', 'start_ms', 'end_ms')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 3);
        let support: String = db
            .query_row(
                "SELECT support_status FROM asset_classes WHERE class_id = 'timed_media'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(support, "supported");

        // Insert derived timed rows to prove restore clears them.
        db.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        db.execute(
            "INSERT INTO timed_tracks(
                version_id, track_id, stream_index, kind, codec, time_base_num,
                time_base_den, start_pts, metadata_json, created_at
             ) VALUES (?1, 'v0', 0, 'video', 'dummy', 1, 1000, 0, '{}', ?2)",
            params![version_id, TEST_CLOCK],
        )
        .unwrap();
        db.execute(
            "INSERT INTO media_frames(
                version_id, track_id, frame_key, decode_index, source_pts_ticks,
                keyframe, sample_roles_json, created_at
             ) VALUES (?1, 'v0', 'f0000', 0, 0, 1, '[]', ?2)",
            params![version_id, TEST_CLOCK],
        )
        .unwrap();
        db.execute(
            "INSERT INTO media_checkpoints(
                checkpoint_key, version_id, track_id, stage, status, cursor_json, updated_at
             ) VALUES ('cp1', ?1, 'v0', 'probe', 'done', '{}', ?2)",
            params![version_id, TEST_CLOCK],
        )
        .unwrap();
    }

    // v19 backup verification and negative validation for new tables/columns.
    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup_dir = backup_parent.join("good");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            Some("backup-v19"),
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
    assert_eq!(verified.library_schema_version, Some(23));

    let backup_path = PathBuf::from(&backup.path);
    let missing_table = ws._tmp.path().join("bad-missing-timed-table");
    copy_dir_recursive(&backup_path, &missing_table);
    {
        let db = Connection::open(missing_table.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE media_checkpoints;").unwrap();
    }
    let verify_missing = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_table.to_string_lossy().into_owned(),
        })
        .expect("verify missing table");
    assert!(!verify_missing.valid);
    assert!(
        verify_missing
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("schema v19")
                        && detail.contains("media_checkpoints"))),
        "{verify_missing:?}"
    );

    let missing_column = ws._tmp.path().join("bad-missing-timed-column");
    copy_dir_recursive(&backup_path, &missing_column);
    {
        let db = Connection::open(missing_column.join("catalog.db")).unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP INDEX IF EXISTS idx_content_units_timed;
             ALTER TABLE content_units DROP COLUMN track_id;",
        )
        .unwrap();
    }
    let verify_column = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_column.to_string_lossy().into_owned(),
        })
        .expect("verify missing column");
    assert!(!verify_column.valid);
    assert!(
        verify_column
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("schema v19")
                        && detail.contains("content_units.track_id"))),
        "{verify_column:?}"
    );

    // Restore clears derived content/timed tables; content inspect lazily
    // re-derives the text profile and units from the immutable package.
    let restore_target = ws._tmp.path().join("restored-library");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v19"),
        )
        .expect("restore");
    assert_eq!(restore.library_schema_version, 23);
    assert!(restore.derived_cleared);
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        for table in [
            "timed_tracks",
            "media_frames",
            "media_checkpoints",
            "content_profiles",
            "content_units",
        ] {
            let count: i64 = db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "restore should clear {table}");
        }
    }
    let restore_runtime = ws._tmp.path().join("restored-runtime");
    let restore_log = ws._tmp.path().join("restored-core.log");
    let (mut proc, mut restored_admin) = CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        &restore_target,
        &restore_runtime,
        &restore_log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    let rebuilt = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect rebuilt");
    assert_eq!(rebuilt.profile.parse_state, ContentParseState::Parsed);
    assert!(rebuilt.units_summary.total > 0);
    proc.stop();
}

// ---------------------------------------------------------------------------
// Placeholder video tests
// ---------------------------------------------------------------------------
