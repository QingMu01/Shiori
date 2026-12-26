use super::support::*;
use super::*;

#[test]
fn schema_v6_file_refs_migrate_to_v7_with_ordinals_and_backup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    {
        let db = open_db(&library);
        let row: (String, String, String, String, i64, Option<String>) = db
            .query_row(
                "SELECT role, name, mime, blob_sha256, size_bytes, technical_facts_json
                 FROM version_file_refs WHERE version_id = ?1",
                [&seeded.version_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .expect("existing file ref");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE version_file_refs;
             CREATE TABLE version_file_refs (
                 version_id TEXT NOT NULL REFERENCES asset_versions(version_id) ON DELETE CASCADE,
                 role TEXT NOT NULL,
                 ordinal INTEGER NOT NULL DEFAULT 0,
                 name TEXT NOT NULL,
                 mime TEXT NOT NULL,
                 blob_sha256 TEXT NOT NULL,
                 size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
                 technical_facts_json TEXT,
                 PRIMARY KEY (version_id, role)
             );
             CREATE INDEX idx_file_refs_blob ON version_file_refs(blob_sha256);",
        )
        .expect("recreate v6 file refs");
        db.execute(
            "INSERT INTO version_file_refs(
                version_id, role, ordinal, name, mime, blob_sha256, size_bytes, technical_facts_json
             ) VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7),
                      (?1, 'attachment', 1, 'extra.png', ?4, ?5, ?6, ?7)",
            rusqlite::params![seeded.version_id, row.0, row.1, row.2, row.3, row.4, row.5,],
        )
        .expect("insert v6 file refs");
        db.execute("ALTER TABLE search_documents DROP COLUMN ocr_json", [])
            .expect("drop v10 ocr_json");
        db.execute("ALTER TABLE search_documents DROP COLUMN semantic_json", [])
            .expect("drop v9 semantic_json");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS upload_files;
             DROP TABLE IF EXISTS upload_sessions;
             DROP TABLE IF EXISTS tag_promotion_tags;
             ALTER TABLE import_drafts DROP COLUMN upload_id;
             ALTER TABLE import_drafts DROP COLUMN source_kind;
             ALTER TABLE assets DROP COLUMN trashed_at_epoch;
             DELETE FROM settings WHERE key IN ('trash_retention_seconds', 'retention_updated_at');
             DROP TABLE IF EXISTS candidate_items;
             DROP TABLE IF EXISTS candidate_sets;
             DROP TABLE IF EXISTS job_history;
             ALTER TABLE jobs DROP COLUMN cancel_requested_at;
             ALTER TABLE jobs DROP COLUMN cancel_reason;
             DROP TABLE IF EXISTS analysis_index_heads;
             DROP INDEX IF EXISTS idx_analysis_units_active_target;
             DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
             ALTER TABLE analysis_providers DROP COLUMN deployment;
             ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;
             ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;
             ALTER TABLE analysis_outbound_log DROP COLUMN external;
             ALTER TABLE analysis_usage DROP COLUMN external;
             DROP TABLE IF EXISTS asset_rights_history;
             DROP TABLE IF EXISTS asset_rights;
             DROP TABLE IF EXISTS access_rules;
             DELETE FROM settings WHERE key = 'access_generation';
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
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
",
        )
        .expect("drop v12 schema additions");
        db.execute_batch(
            "DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23)",
        )
        .expect("downgrade schema marker");
    }
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(6);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (proc, mut admin) = start_core(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(
        backups[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v6-to-v23-")
    );

    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(asset.version.file_refs.len(), 2);
    assert_eq!(
        asset.version.file_refs[0].role,
        shiori_api::FileRole::Primary
    );
    assert_eq!(asset.version.file_refs[0].ordinal, 0);
    assert_eq!(
        asset.version.file_refs[1].role,
        shiori_api::FileRole::Attachment
    );
    assert_eq!(asset.version.file_refs[1].ordinal, 0);
    assert_eq!(asset.version.file_refs[1].name, "extra.png");
    let content = admin
        .content_read(&ContentReadParams {
            asset_id: seeded.asset_id,
            version_id: None,
            file_role: Some(shiori_api::FileRole::Attachment),
            ordinal: Some(0),
            offset: None,
            max_bytes: None,
        })
        .expect("migrated attachment read");
    assert_eq!(content.name, "extra.png");
    stop_core(proc);
}

#[test]
fn schema_v9_ocr_policies_migrate_to_v10_preserving_rows_and_backup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE analysis_policies
             SET enabled = 1, trigger = 'auto', provider_id = 'legacy-provider',
                 outbound_authorized = 1
             WHERE task_kind = 'text_embedding'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest, trigger,
                status, attempts, provider_id, model, model_version,
                created_at, updated_at, started_at, finished_at
             ) VALUES ('semantic_analysis', ?1, ?2, '', 'legacy-digest', 'manual',
                       'succeeded', 1, 'legacy-provider', 'legacy-model', '1',
                       '2026-12-17T10:00:00Z', '2026-12-17T10:00:01Z',
                       '2026-12-17T10:00:00Z', '2026-12-17T10:00:01Z')",
            rusqlite::params![seeded.asset_id, seeded.version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_results(
                task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, result_json, created_at
             ) VALUES ('semantic_analysis', ?1, ?2, '', 'legacy-digest',
                       'legacy-provider', 'legacy-model', '1', '{\"summary\":\"legacy\"}',
                       '2026-12-17T10:00:01Z')",
            rusqlite::params![seeded.asset_id, seeded.version_id],
        )
        .unwrap();
    }
    downgrade_library_to_v9(&library);

    let (proc, mut admin) = start_core(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backups.len(), 1);
    let backup_name = backups[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert!(
        backup_name.starts_with("migration-v9-to-v23-"),
        "unexpected backup name {backup_name}"
    );
    let backup_meta: Value = serde_json::from_slice(
        &fs::read(backups[0].join("library.json")).expect("backup library.json"),
    )
    .unwrap();
    assert_eq!(backup_meta["schema_version"], json!(9));
    {
        let backup_db = Connection::open(backups[0].join("catalog.db")).expect("backup db");
        let version: i64 = backup_db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 9);
        let ocr_policies: i64 = backup_db
            .query_row(
                "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'ocr'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(ocr_policies, 0);
        let backup_has_ocr_json: i64 = backup_db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('search_documents') WHERE name = 'ocr_json'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(backup_has_ocr_json, 0);
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));

    let db = open_db(&library);
    let schema_version: i64 = db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(schema_version, 23);
    let ocr_policy: (i64, String, i64) = db
        .query_row(
            "SELECT enabled, trigger, outbound_authorized
             FROM analysis_policies WHERE task_kind = 'ocr'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(ocr_policy, (0, "manual".to_string(), 0));
    let legacy_policy: (i64, String, Option<String>, i64) = db
        .query_row(
            "SELECT enabled, trigger, provider_id, outbound_authorized
             FROM analysis_policies WHERE task_kind = 'text_embedding'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        legacy_policy,
        (
            1,
            "auto".to_string(),
            Some("legacy-provider".to_string()),
            1
        )
    );
    let legacy_unit_status: String = db
        .query_row(
            "SELECT status FROM analysis_units
             WHERE task_kind = 'semantic_analysis' AND input_digest = 'legacy-digest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(legacy_unit_status, "succeeded");
    let legacy_result: String = db
        .query_row(
            "SELECT result_json FROM analysis_results
             WHERE task_kind = 'semantic_analysis' AND input_digest = 'legacy-digest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(legacy_result.contains("legacy"));
    let has_ocr_json: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('search_documents') WHERE name = 'ocr_json'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(has_ocr_json, 1);

    let ocr_policy_view = admin
        .analysis_policy_get(&shiori_api::GetAnalysisPolicyParams {
            task_kind: shiori_api::TaskKind::Ocr,
        })
        .expect("ocr policy after migration");
    assert_eq!(ocr_policy_view.task_kind, shiori_api::TaskKind::Ocr);
    assert!(!ocr_policy_view.enabled);
    assert_eq!(ocr_policy_view.trigger, shiori_api::AnalysisTrigger::Manual);
    let updated = admin
        .analysis_policy_set(
            &shiori_api::AnalysisPolicy {
                task_kind: shiori_api::TaskKind::Ocr,
                enabled: false,
                trigger: shiori_api::AnalysisTrigger::Manual,
                windows: None,
                provider_id: None,
                outbound_authorized: false,
            },
            None,
        )
        .expect("ocr policy set after v10 check rebuild");
    assert_eq!(updated.task_kind, shiori_api::TaskKind::Ocr);
    stop_core(proc);
}

#[test]
fn failed_schema_v9_to_v10_migration_rolls_back_and_keeps_backup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    {
        let db = open_db(&library);
        db.execute(
            "INSERT INTO analysis_results(
                task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, result_json, created_at
             ) VALUES ('semantic_analysis', ?1, ?2, '', 'legacy-digest',
                       'legacy-provider', 'legacy-model', '1', '{\"summary\":\"legacy\"}',
                       '2026-12-17T10:00:01Z')",
            rusqlite::params![seeded.asset_id, seeded.version_id],
        )
        .unwrap();
    }
    downgrade_library_to_v9(&library);
    {
        let db = open_db(&library);
        db.execute_batch("CREATE TABLE analysis_policies_v10 (placeholder TEXT);")
            .expect("force v10 migration conflict");
    }

    let mut proc = spawn_core(&library, &runtime, &log, &[]);
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core exits on migration failure");
    assert!(
        !status.success(),
        "v10 migration failure must abort startup"
    );

    let db = open_db(&library);
    let schema_version: i64 = db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(schema_version, 9, "schema_migrations must remain at v9");
    let ocr_policies: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'ocr'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(ocr_policies, 0);
    let has_ocr_json: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('search_documents') WHERE name = 'ocr_json'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(has_ocr_json, 0);
    let legacy_result: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_results
             WHERE task_kind = 'semantic_analysis' AND input_digest = 'legacy-digest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(legacy_result, 1);
    let backup_dirs: Vec<PathBuf> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backup_dirs.len(), 1);
    assert!(
        backup_dirs[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v9-to-v23-")
    );
    let backup_db =
        Connection::open(backup_dirs[0].join("catalog.db")).expect("open backup catalog.db");
    let backup_version: i64 = backup_db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(backup_version, 9);
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(9));
}

#[test]
fn schema_v9_to_v10_migration_marks_search_rebuild_before_worker_runs() {
    let (_tmp, library, _runtime, _log, samples_root) = make_workspace();
    seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    downgrade_library_to_v9(&library);
    {
        let mut db = open_db(&library);
        let version = shiori_core::storage::db::migrate(&mut db).expect("apply v10 migration");
        assert_eq!(version, 23);
        let reconcile: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reconcile, "true");
        let ocr_default: (i64, String, i64) = db
            .query_row(
                "SELECT enabled, trigger, outbound_authorized
                 FROM analysis_policies WHERE task_kind = 'ocr'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(ocr_default, (0, "manual".to_string(), 0));
        let has_ocr_json: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('search_documents') WHERE name = 'ocr_json'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_ocr_json, 1);
    }
}
