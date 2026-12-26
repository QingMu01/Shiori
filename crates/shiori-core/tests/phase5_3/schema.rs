use super::support::*;
use super::*;

#[test]
fn schema_v20_to_v21_migration_backup_restore_lazy_rebuild_and_index_rebuild() {
    let mut ws = Workspace::start();
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", true, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    let (asset_id, version_id) = import_one(
        &mut ws,
        item_with_files(
            "models/hero.gltf",
            vec![("texture", "models/hero_tex.png", "hero_tex.png")],
        ),
    );
    let original_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selector: Some(ModelPreviewSelector {
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("original model preview");
    let original_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: original_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("original read");
    let original_image_sha = original_read.image_sha256.clone();
    let original_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("original inspect");
    let original_units_total = original_inspect.units_summary.total;

    // frame_structure.detect returns an explicit unsupported capability for model packages.
    let root_id = ws.add_root();
    let detect_error = expect_api_error(ws.admin.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: "models/hero.gltf".to_string(),
        },
    ));
    assert_eq!(detect_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        detect_error.details["reason"],
        json!("unsupported_asset_class")
    );
    let capability = detect_error.details["capability"].clone();
    assert_eq!(capability["asset_class"], json!("model"));
    assert_eq!(capability["format_id"], json!("gltf_json"));
    assert_eq!(capability["preview_via"], json!("content.preview"));

    ws.stop();
    // Simulate a schema v20 library: remove v21 marker and restore the reserved model row.
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute_batch(
            "DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (21, 22, 23);
             UPDATE asset_classes
             SET support_status = 'reserved',
                 description = 'Reserved for 3D, Spine and Live2D model packages (phase 5.3).'
             WHERE class_id = 'model';",
        )
        .expect("downgrade schema");
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(20);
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
            .any(|name| name.starts_with("migration-v20-to-v23-")),
        "{backups:?}"
    );
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let status: String = db
            .query_row(
                "SELECT support_status FROM asset_classes WHERE class_id = 'model'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "supported");
        let profiles: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM content_profiles WHERE version_id = ?1",
                [&version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            profiles, 1,
            "content profile data preserved across migration"
        );
    }
    let migrated_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after migration");
    assert_eq!(migrated_inspect.capability.format_id, "gltf_json");
    assert_eq!(migrated_inspect.units_summary.total, original_units_total);
    assert_eq!(ws.get_asset(&asset_id).current_version_id, version_id);

    // Backup v21 validation and negative checks for the model class row.
    let backup_parent = ws._tmp.path().join("backup-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("good").to_string_lossy().into_owned(),
            },
            Some("backup-v21"),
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

    let bad_model = ws._tmp.path().join("bad-v21-model");
    copy_dir_recursive(Path::new(&backup.path), &bad_model);
    {
        let db = Connection::open(bad_model.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE asset_classes SET support_status = 'reserved' WHERE class_id = 'model'",
            [],
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_model, |_| {});
    let verify_bad = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_model.to_string_lossy().into_owned(),
        })
        .expect("verify bad model class");
    assert!(!verify_bad.valid);
    assert!(
        verify_bad
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue.detail.as_deref().is_some_and(
                    |detail| detail.contains("schema v21") && detail.contains("model")
                )),
        "{verify_bad:?}"
    );

    let bad_restore = ws._tmp.path().join("bad-v21-restore");
    copy_dir_recursive(Path::new(&backup.path), &bad_restore);
    {
        let db = Connection::open(bad_restore.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE asset_classes SET support_status = 'reserved' WHERE class_id = 'model'",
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
                    .join("restore-bad-v21-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-v21"),
        ),
    );
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("backup_path"));
    let restore_detail = serde_json::to_string(&restore_error.details).unwrap_or_default();
    assert!(
        restore_detail.contains("schema v21") && restore_detail.contains("model"),
        "{restore_error:?}"
    );

    // Restore a good backup to a new path; derived content is cleared and lazily rebuilt.
    let restore_target = ws._tmp.path().join("restored-v21");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v21"),
        )
        .expect("restore backup");
    assert_eq!(restore.library_schema_version, 23);
    assert!(restore.derived_cleared);
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        for table in ["content_profiles", "content_units", "derived_outputs"] {
            let count: i64 = db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "restored {table} must be cleared");
        }
    }
    let restored_runtime = ws._tmp.path().join("restored-runtime");
    let restored_log = ws._tmp.path().join("restored-core.log");
    let (mut restored_proc, mut restored_admin) = start_core(
        &restore_target,
        &restored_runtime,
        &restored_log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
        ],
    );
    let restored_info = restored_admin.admin_server_info().expect("restored info");
    assert_eq!(restored_info.server.library_schema_version, 23);
    // Lazy content rebuild from the restored authoritative package.
    let restored_inspect = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("restored inspect lazy rebuild");
    assert_eq!(restored_inspect.capability.format_id, "gltf_json");
    assert_eq!(restored_inspect.units_summary.total, original_units_total);
    assert_eq!(
        restored_inspect.profile.statistics["triangle_count"],
        json!(4)
    );
    let restored_preview = restored_admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selector: Some(ModelPreviewSelector {
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("restored preview");
    let restored_read = restored_admin
        .previews_read(&PreviewReadParams {
            preview_id: restored_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("restored preview read");
    assert_eq!(restored_read.image_sha256, original_image_sha);

    // Search documents reconcile from the rebuilt content units.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = search_model(
            &mut restored_admin,
            Some("hero_quad"),
            SearchFilters::default(),
        );
        if result.items.iter().any(|item| item.asset_id == asset_id) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "restored search timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }

    // Index rebuild clears preview caches/documents; content and previews recover.
    let rebuild = restored_admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::Search),
            },
            Some("rebuild-model-index"),
        )
        .expect("rebuild index");
    assert!(rebuild.cleared_search_documents >= 1);
    assert!(rebuild.cleared_derived_outputs >= 1);
    assert!(rebuild.removed_preview_files >= 1);
    let missing_old = expect_api_error(restored_admin.previews_read(&PreviewReadParams {
        preview_id: restored_preview.preview.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(missing_old.code, ErrorCode::NotFound);
    let rebuilt_preview = restored_admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selector: Some(ModelPreviewSelector {
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("preview after rebuild");
    let rebuilt_read = restored_admin
        .previews_read(&PreviewReadParams {
            preview_id: rebuilt_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read after rebuild");
    assert_eq!(rebuilt_read.image_sha256, original_image_sha);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = search_model(
            &mut restored_admin,
            Some("hero_quad"),
            SearchFilters::default(),
        );
        if result.items.iter().any(|item| item.asset_id == asset_id) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "rebuilt search timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    let restored_inspect_after = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id,
            version_id: Some(version_id),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect after rebuild");
    assert_eq!(
        restored_inspect_after.units_summary.total,
        original_units_total
    );
    restored_proc.stop();
}
