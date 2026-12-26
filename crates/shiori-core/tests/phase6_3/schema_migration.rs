use super::support::*;
use super::*;

#[test]
fn schema_v22_to_v23_migration_backup_and_conflict_decision_validation() {
    let mut ws = Workspace::start();
    ws.write("art.png", &texture_png(16, 8));
    let (asset_id, version_id) = import_one(&mut ws, metadata_item("art.png", "schema23", vec![]));
    // revision 2 by admin, then a merge conflict resolved local => decision row.
    ws.admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Human,
                id: "schema-writer".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue");
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("current title".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update metadata");
    let merged = ws
        .admin
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                1,
                2,
                json!({"title": "local title"}),
                Some(json!([{"field": "title", "decision": "local"}])),
                false,
            ),
            None,
        )
        .expect("merge metadata");
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    assert_eq!(merged.revision, Some(3));
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM conflict_decisions", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
        let epoch: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'event_stream_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(epoch, "0");
    }

    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).expect("backup parent");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("v23").to_string_lossy().into_owned(),
            },
            Some("backup-v23"),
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

    // Missing conflict_decisions table is rejected.
    let bad_table = ws._tmp.path().join("bad-v23-table");
    copy_dir_recursive(Path::new(&backup.path), &bad_table);
    {
        let db = Connection::open(bad_table.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE conflict_decisions;").unwrap();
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
        verify_bad.issues.iter().any(|issue| {
            issue.code == "catalog_integrity_failed"
                && issue.detail.as_deref().is_some_and(|detail| {
                    detail.contains("schema v23") && detail.contains("conflict_decisions")
                })
        }),
        "{verify_bad:?}"
    );

    // Missing required column is rejected before row validation.
    let bad_column = ws._tmp.path().join("bad-v23-column");
    copy_dir_recursive(Path::new(&backup.path), &bad_column);
    {
        let db = Connection::open(bad_column.join("catalog.db")).unwrap();
        db.execute_batch("ALTER TABLE conflict_decisions DROP COLUMN detail_json;")
            .unwrap();
    }
    rehash_backup_manifest(&bad_column, |_| {});
    let verify_column = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_column.to_string_lossy().into_owned(),
        })
        .expect("verify missing column");
    assert!(!verify_column.valid);
    assert!(
        verify_column.issues.iter().any(|issue| {
            issue.code == "catalog_integrity_failed"
                && issue.detail.as_deref().is_some_and(|detail| {
                    detail.contains("schema v23 tables/columns")
                        && detail.contains("conflict_decisions.detail_json")
                })
        }),
        "{verify_column:?}"
    );

    // Malformed decision rows (timestamp / kind / JSON / required fields) are rejected.
    for (name, sql, needle) in [
        (
            "timestamp",
            "UPDATE conflict_decisions SET created_at = 'not-a-time'",
            "invalid RFC3339 created_at",
        ),
        (
            "kind",
            "PRAGMA ignore_check_constraints = ON; UPDATE conflict_decisions SET kind = 'bogus';",
            "invalid kind",
        ),
        (
            "choices",
            "UPDATE conflict_decisions SET choices_json = '{\"bad\":1}'",
            "invalid choices_json",
        ),
        (
            "actor",
            "UPDATE conflict_decisions SET actor_json = '\"bad\"'",
            "invalid actor_json",
        ),
        (
            "detail",
            "UPDATE conflict_decisions SET detail_json = '[]'",
            "invalid detail_json",
        ),
        (
            "required",
            "UPDATE conflict_decisions SET asset_id = '', kind = 'metadata'",
            "empty asset_id",
        ),
    ] {
        let bad = ws._tmp.path().join(format!("bad-v23-{name}"));
        copy_dir_recursive(Path::new(&backup.path), &bad);
        {
            let db = Connection::open(bad.join("catalog.db")).unwrap();
            db.execute_batch(sql).unwrap();
        }
        rehash_backup_manifest(&bad, |_| {});
        let result = ws
            .admin
            .admin_backup_verify(&BackupVerifyParams {
                path: bad.to_string_lossy().into_owned(),
            })
            .expect("verify bad row");
        assert!(!result.valid, "{name}");
        assert!(
            result.issues.iter().any(|issue| {
                issue.detail.as_deref().is_some_and(|detail| {
                    detail.contains("conflict_decisions rows") && detail.contains(needle)
                })
            }),
            "{name}: {result:?}"
        );
    }
    let bad_restore = ws._tmp.path().join("bad-v23-restore");
    copy_dir_recursive(Path::new(&backup.path), &bad_restore);
    {
        let db = Connection::open(bad_restore.join("catalog.db")).unwrap();
        db.execute_batch("UPDATE conflict_decisions SET choices_json = '{\"bad\":1}'")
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
                    .join("restore-bad-v23-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-v23"),
        ),
    );
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert!(
        serde_json::to_string(&restore_error.details)
            .unwrap_or_default()
            .contains("conflict_decisions rows"),
        "{restore_error:?}"
    );

    let restored_target = ws._tmp.path().join("restored-v23");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restored_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v23"),
        )
        .expect("restore v23");
    assert_eq!(restored.library_schema_version, 23);
    {
        let db = Connection::open(restored_target.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM conflict_decisions", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1, "restore preserves conflict decisions");
        let epoch: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'event_stream_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(epoch, "1", "restore bumps the event stream epoch");
    }

    // Simulate a v22 library: drop v23 artifacts and marker, then migrate.
    ws.stop();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute_batch(
            "DROP TABLE conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version = 23;",
        )
        .unwrap();
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(22);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
    ws.restart();
    let info = ws.admin.admin_server_info().expect("info");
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
            .any(|name| name.starts_with("migration-v22-to-v23-")),
        "{backups:?}"
    );
    let asset = ws.get_asset(&asset_id);
    assert_eq!(asset.asset_id, asset_id);
    assert_eq!(asset.selected_version_id, version_id);
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='conflict_decisions'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    let epoch: String = db
        .query_row(
            "SELECT value FROM settings WHERE key = 'event_stream_epoch'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(epoch, "0");
}
