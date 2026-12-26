use super::support::*;
use super::*;

#[test]
fn schema_v18_migration_backup_restore_and_content_rebuild() {
    let mut ws = Workspace::start();
    ws.write("docs/table.csv", b"key,value\nrow,legacy\n");
    ws.write("docs/note.md", b"# Keep\n\nmigrated content keyword\n");
    ws.write("image/atlas.png", &texture_png(64, 32));
    let png_single = encode_png(16, 16, &vec![128u8; 16 * 16 * 4]);
    ws.write("image/single.png", &png_single);
    let plan = ws.plan(vec![
        item("docs/table.csv"),
        item("docs/note.md"),
        item("image/single.png"),
    ]);
    assert_eq!(plan.success_count, 3, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let csv_id = commit.items[0].asset_id.clone().unwrap();
    let note_id = commit.items[1].asset_id.clone().unwrap();
    let png_id = commit.items[2].asset_id.clone().unwrap();
    let png_version = commit.items[2].version_id.clone().unwrap();

    // Update metadata, relation and collection membership.
    let updated = ws
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: csv_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Legacy Table".to_string()),
                        tags_add: Some(vec!["legacy-tag".to_string()]),
                        relations_add: Some(vec![RelationRef {
                            kind: RelationKind::References,
                            asset_id: note_id.clone(),
                        }]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("migrate-metadata"),
        )
        .expect("update metadata");
    assert_eq!(updated.success_count, 1);
    let collection_id = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "Legacy Collection".to_string(),
                    description: None,
                }],
            },
            Some("migrate-collection"),
        )
        .expect("create collection")
        .operations[0]
        .collection_id
        .clone()
        .unwrap();
    let added = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![csv_id.clone()],
                }],
            },
            Some("migrate-collection-add"),
        )
        .expect("add member");
    assert_eq!(added.success_count, 1);
    // Ensure search doc / content units exist before backup.
    let before_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("legacy".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search before migration");
    assert_eq!(before_search.items.len(), 1, "{before_search:?}");
    ws.stop();

    // Simulate a schema v17 library by removing v18 additions.
    {
        let conn = Connection::open(ws.library.join("catalog.db")).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS content_units;
             DROP TABLE IF EXISTS content_profiles;
             DROP TABLE IF EXISTS media_frames;
             DROP TABLE IF EXISTS timed_tracks;
             DROP TABLE IF EXISTS media_checkpoints;
             CREATE TABLE assets_downgraded AS SELECT * FROM assets;
             CREATE UNIQUE INDEX idx_assets_downgraded_pk ON assets_downgraded(asset_id);
             DROP TABLE assets;
             ALTER TABLE assets_downgraded RENAME TO assets;
             CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
             CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);
             DROP TABLE IF EXISTS asset_classes;
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (18, 19, 20, 21, 22, 23);
             INSERT INTO approvals(
                approval_id, action, requester_kind, requester_principal_id, params_json,
                payload_digest, preview_digest, status, created_at, expires_at, expires_epoch
             ) VALUES (
                '018f4c2a-0000-7000-8000-00000000ab01', 'assets.trash', 'ai',
                'legacy-agent', '{}', 'payload', 'preview', 'pending',
                '2026-12-23T11:00:00Z', '2026-12-23T13:00:00Z', 1798020000
             );",
        )
        .expect("downgrade to v17");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(17);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
    ws.restart();
    assert_eq!(
        ws.admin.server_info().expect("info").library_schema_version,
        23
    );
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v17-to-v23-")),
        "{backups:?}"
    );
    // v17 data (assets, versions, metadata, relations, collections, approvals)
    // survived the migration and the v18 registry is populated.
    let csv = ws.get_asset(&csv_id);
    assert_eq!(csv.metadata.fields.title.as_deref(), Some("Legacy Table"));
    assert!(
        csv.metadata
            .fields
            .relations
            .iter()
            .any(|relation| relation.kind == RelationKind::References
                && relation.asset_id == note_id)
    );
    assert!(csv.metadata.fields.collections.contains(&collection_id));
    let png = ws.get_asset(&png_id);
    assert_eq!(png.version.version_id, png_version);
    assert_eq!(png.version.frame_map.mode, FrameStructureMode::Single);
    let png_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: png_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect png");
    assert_eq!(png_inspect.profile.format_id, "png");
    assert_eq!(
        png_inspect.capability.preview_via.as_deref(),
        Some("previews.get")
    );
    assert_eq!(png_inspect.units_summary.total, 0);
    {
        let conn = Connection::open(ws.library.join("catalog.db")).unwrap();
        let classes: i64 = conn
            .query_row("SELECT COUNT(*) FROM asset_classes", [], |row| row.get(0))
            .unwrap();
        assert!(classes >= 7);
        let mut statement = conn.prepare("PRAGMA foreign_key_check").unwrap();
        let violations = statement
            .query_map([], |_| Ok(()))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(violations.is_empty());
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        let approval_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM approvals WHERE approval_id = '018f4c2a-0000-7000-8000-00000000ab01'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(approval_count, 1);
    }
    // Content derived data was dropped with v18 in the downgrade; content.inspect
    // re-derives it from the authoritative file package.
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: csv_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after migration");
    assert_eq!(inspect.profile.format_id, "csv");
    assert_eq!(inspect.units_summary.total, 4);
    // Re-derive the other document's content lazily as well.
    ws.admin
        .content_inspect(&ContentInspectParams {
            asset_id: note_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect note after migration");
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("migrated".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search after migration");
    assert_eq!(search.items.len(), 1, "{search:?}");
    assert_eq!(search.items[0].asset_id, note_id);

    assert_index_pause_resume_and_rebuild(&mut ws);

    // Backup creation, verification and negative validation for v18 schema.
    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup_dir = backup_parent.join("good");
    let info = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            Some("backup-v18"),
        )
        .expect("create backup");
    assert_eq!(info.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: info.path.clone(),
        })
        .expect("verify backup");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.library_schema_version, Some(23));

    assert_backup_validation_failures(&mut ws, Path::new(&info.path));

    // Valid restore: derived content is cleared and content.inspect re-derives
    // (or retains readable capability) on the restored library.
    let restore_target = ws._tmp.path().join("restored-library");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
            },
            Some("restore-v18"),
        )
        .expect("restore");
    assert_eq!(restore.library_schema_version, 23);
    assert!(restore.derived_cleared);
    let restore_runtime = ws._tmp.path().join("restored-runtime");
    let restore_log = ws._tmp.path().join("restored-core.log");
    let (mut proc, mut restored_admin) = CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        Path::new(&restore.library_path),
        &restore_runtime,
        &restore_log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
        ],
    );
    let restored_png = restored_admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: png_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("restored asset")
        .items[0]
        .asset
        .clone()
        .expect("asset");
    assert_eq!(restored_png.version.version_id, png_version);
    let restored_inspect = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id: csv_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("restored content inspect");
    assert_eq!(restored_inspect.profile.format_id, "csv");
    assert_eq!(restored_inspect.units_summary.total, 4);
    // Content tables were cleared by restore and re-derived from the
    // authoritative packages: the requested CSV inspect and the background
    // search reconciler repair all missing active profiles (CSV + note).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let conn = Connection::open(Path::new(&restore.library_path).join("catalog.db")).unwrap();
        let profile_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM content_profiles", [], |row| {
                row.get(0)
            })
            .unwrap();
        let distinct_versions: i64 = conn
            .query_row(
                "SELECT COUNT(DISTINCT version_id) FROM content_profiles",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let per_version_max: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(c), 0) FROM (SELECT COUNT(*) AS c FROM content_profiles GROUP BY version_id)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(per_version_max, 1, "profiles must be unique per version");
        if profile_count == 2 && distinct_versions == 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "restored content profiles not repaired: {profile_count}/{distinct_versions}"
        );
        drop(conn);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    proc.stop();
    ws.stop();
}

fn assert_index_pause_resume_and_rebuild(ws: &mut Workspace) {
    // Index pause/resume and rebuild keep content searchable.
    ws.admin
        .admin_maintenance_pause_index(Some("pause-index"))
        .expect("pause index");
    let paused_rebuild = expect_api_error(ws.admin.admin_maintenance_rebuild_index(
        &RebuildIndexParams { scope: None },
        Some("rebuild-paused"),
    ));
    assert_eq!(paused_rebuild.code, ErrorCode::Conflict);
    assert_eq!(paused_rebuild.details["reason"], json!("index_paused"));
    let paused_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("migrated".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search while index paused");
    assert_eq!(paused_search.items.len(), 1, "{paused_search:?}");
    ws.admin
        .admin_maintenance_resume_index(Some("resume-index"))
        .expect("resume index");
    let rebuild = ws
        .admin
        .admin_maintenance_rebuild_index(&RebuildIndexParams { scope: None }, Some("rebuild-all"))
        .expect("rebuild index");
    assert!(rebuild.cleared_search_documents >= 1);
    assert!(rebuild.search_documents_reconcile);
    let rebuilt_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("migrated".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search after rebuild");
    assert_eq!(rebuilt_search.items.len(), 1, "{rebuilt_search:?}");
}

fn assert_backup_validation_failures(ws: &mut Workspace, backup_path: &Path) {
    // Missing content_units table must invalidate the backup.
    let missing_table = ws._tmp.path().join("bad-missing-table");
    copy_dir_recursive(backup_path, &missing_table);
    {
        let conn = Connection::open(missing_table.join("catalog.db")).unwrap();
        conn.execute_batch("DROP TABLE content_units;").unwrap();
    }
    rehash_backup_manifest(&missing_table, |_| {});
    let verify_bad = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_table.to_string_lossy().into_owned(),
        })
        .expect("verify bad table");
    assert!(!verify_bad.valid);
    assert!(
        verify_bad
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"),
        "{verify_bad:?}"
    );
    let restore_bad = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: missing_table.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-table")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ),
    );
    assert_eq!(restore_bad.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_bad.details["reason"], json!("backup_invalid"));
    // Missing content column must invalidate the backup.
    let missing_column = ws._tmp.path().join("bad-missing-column");
    copy_dir_recursive(backup_path, &missing_column);
    {
        let conn = Connection::open(missing_column.join("catalog.db")).unwrap();
        conn.execute_batch("ALTER TABLE content_profiles DROP COLUMN limitations_json;")
            .unwrap();
    }
    rehash_backup_manifest(&missing_column, |_| {});
    let verify_col = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_column.to_string_lossy().into_owned(),
        })
        .expect("verify bad column");
    assert!(!verify_col.valid);
    assert!(
        verify_col
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"),
        "{verify_col:?}"
    );
    // Missing search_documents.content_json must also invalidate the backup.
    let missing_content_json = ws._tmp.path().join("bad-missing-content-json");
    copy_dir_recursive(backup_path, &missing_content_json);
    {
        let conn = Connection::open(missing_content_json.join("catalog.db")).unwrap();
        conn.execute_batch("ALTER TABLE search_documents DROP COLUMN content_json;")
            .unwrap();
    }
    rehash_backup_manifest(&missing_content_json, |_| {});
    let verify_content_json = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_content_json.to_string_lossy().into_owned(),
        })
        .expect("verify missing content_json");
    assert!(!verify_content_json.valid);
    assert!(
        verify_content_json
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"),
        "{verify_content_json:?}"
    );
    let restore_content_json = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: missing_content_json.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-content-json")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ),
    );
    assert_eq!(restore_content_json.code, ErrorCode::InvalidRequest);
    assert_eq!(
        restore_content_json.details["reason"],
        json!("backup_invalid")
    );
    // Orphan content unit row (foreign key violation) must be detected.
    let orphan = ws._tmp.path().join("bad-orphan");
    copy_dir_recursive(backup_path, &orphan);
    {
        let conn = Connection::open(orphan.join("catalog.db")).unwrap();
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        conn.execute(
            "UPDATE content_units SET version_id = '018f4c2a-0000-7000-8000-00000000ffff' WHERE rowid = (SELECT MIN(rowid) FROM content_units)",
            [],
        )
        .unwrap();
    }
    rehash_backup_manifest(&orphan, |_| {});
    let verify_orphan = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: orphan.to_string_lossy().into_owned(),
        })
        .expect("verify orphan");
    assert!(!verify_orphan.valid);
    assert!(
        verify_orphan
            .issues
            .iter()
            .any(|issue| issue.code == "foreign_key_violation"),
        "{verify_orphan:?}"
    );
}

#[test]
fn replace_content_stages_single_source_snapshot() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_CONTENT_SOURCE_DELAY_MS", "250")]);
    ws.write("docs/initial.txt", b"initial\n");
    let plan = ws.plan(vec![item("docs/initial.txt")]);
    assert_eq!(plan.success_count, 1, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let asset_id = commit.items[0].asset_id.clone().unwrap();
    let initial_version = commit.items[0].version_id.clone().unwrap();
    let root_id = ws.add_root();
    let old_bytes = b"alpha old snapshot\n";
    ws.write("docs/replacement.txt", old_bytes);
    let source_path = ws.root.join("docs/replacement.txt");
    let writer_path = source_path.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        fs::write(&writer_path, b"beta new snapshot\n").expect("mutate source");
    });
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: initial_version,
                root_id: Some(root_id),
                upload_id: None,
                source: "docs/replacement.txt".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-snapshot"),
        )
        .expect("replace content");
    writer.join().expect("writer thread");
    assert!(replaced.applied);
    assert_eq!(
        fs::read(&source_path).expect("source after race"),
        b"beta new snapshot\n"
    );
    let expected_sha = shiori_core::process::auth::sha256_hex(old_bytes);
    let asset = ws.get_asset(&asset_id);
    let file_ref = &asset.version.file_refs[0];
    assert_eq!(file_ref.blob_sha256, expected_sha);
    assert_eq!(file_ref.size_bytes, old_bytes.len() as u64);
    assert_eq!(asset.version.technical_facts.sha256, expected_sha);
    let blob_path = ws
        .library
        .join("blobs")
        .join(&expected_sha[0..2])
        .join(&expected_sha[2..4])
        .join(&expected_sha);
    assert_eq!(fs::read(&blob_path).expect("blob bytes"), old_bytes);
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id,
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect replaced");
    assert_eq!(inspect.profile.format_id, "plain_text");
    let unit_texts: Vec<&str> = inspect
        .units
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter_map(|unit| unit.text_preview.as_deref())
        .collect();
    assert_eq!(unit_texts, vec!["alpha old snapshot"]);
    ws.stop();
}
