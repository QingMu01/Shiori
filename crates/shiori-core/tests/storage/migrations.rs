use super::support::*;
use super::*;

#[test]
fn v1_library_migrates_to_v2_preserving_sessions_events_and_settings() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    fs::create_dir_all(&library).unwrap();
    let library_id = uuid::Uuid::new_v4().to_string();
    let session_id = uuid::Uuid::new_v4().to_string();
    let secret = "0123456789abcdef".repeat(4);
    let token = format!("shiori_{session_id}_{secret}");
    let token_hash = shiori_core::process::auth::sha256_hex(&token);
    let now = shiori_core::storage::time::now_rfc3339();
    let expires_epoch = shiori_core::storage::time::now_epoch() + 3600;
    let expires_at = shiori_core::storage::time::format_epoch(expires_epoch);
    {
        let conn = Connection::open(library.join("catalog.db")).expect("v1 catalog");
        conn.execute_batch(
            r#"
            CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );
            INSERT INTO schema_migrations(version, applied_at) VALUES (1, '2026-12-17T00:00:00Z');
            CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO settings(key, value) VALUES ('derived_paused', 'true');
            INSERT INTO settings(key, value) VALUES ('index_generation', '7');
            CREATE TABLE sessions (
                session_id TEXT PRIMARY KEY,
                token_sha256 TEXT NOT NULL UNIQUE,
                principal_kind TEXT NOT NULL CHECK (principal_kind IN ('ai', 'human')),
                principal_id TEXT NOT NULL,
                principal_display_name TEXT,
                adapter TEXT NOT NULL,
                client_name TEXT,
                tier TEXT NOT NULL CHECK (tier IN ('read_only', 'metadata_write', 'full_content_write')),
                scope_library_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_at TEXT NOT NULL,
                expires_epoch INTEGER NOT NULL,
                last_used_at TEXT,
                revoked_at TEXT,
                quota_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE TABLE audit_events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                at TEXT NOT NULL,
                principal_kind TEXT,
                principal_id TEXT,
                session_id TEXT,
                adapter TEXT,
                request_id TEXT,
                command TEXT NOT NULL,
                resource TEXT,
                result TEXT NOT NULL,
                error_code TEXT,
                detail_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE TABLE events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                event_type TEXT NOT NULL,
                at TEXT NOT NULL,
                data_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE TABLE idempotency (
                principal TEXT NOT NULL,
                method TEXT NOT NULL,
                idempotency_key TEXT NOT NULL,
                params_hash TEXT NOT NULL,
                result_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_epoch INTEGER NOT NULL,
                PRIMARY KEY (principal, method, idempotency_key)
            );
            CREATE TABLE outbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                acknowledged_at TEXT
            );
            "#,
        )
        .expect("create v1 schema");
        conn.execute(
            "INSERT INTO sessions(
                session_id, token_sha256, principal_kind, principal_id, principal_display_name,
                adapter, client_name, tier, scope_library_id, created_at, expires_at,
                expires_epoch, last_used_at, revoked_at, quota_json
             ) VALUES (?1, ?2, 'ai', 'legacy-agent', 'Legacy', 'mcp', NULL, 'read_only', ?3,
                       ?4, ?5, ?6, NULL, NULL, '{}')",
            rusqlite::params![
                session_id,
                token_hash,
                library_id,
                now,
                expires_at,
                expires_epoch
            ],
        )
        .expect("insert legacy session");
        conn.execute(
            "INSERT INTO events(event_type, at, data_json) VALUES ('session.changed', ?1, ?2)",
            rusqlite::params![
                now,
                json!({"session_id": session_id, "status": "active", "tier": "read_only"})
                    .to_string()
            ],
        )
        .expect("insert legacy event");
    }
    fs::write(
        library.join("library.json"),
        serde_json::to_vec_pretty(&json!({
            "library_id": library_id,
            "schema_version": 1,
            "created_at": now,
        }))
        .unwrap(),
    )
    .unwrap();

    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let info = admin.server_info().expect("server info after migration");
    assert_eq!(info.library_schema_version, 23);
    assert_eq!(info.library_id, library_id);
    assert_eq!(info.index_generation, 7);
    assert!(info.derived_paused);
    assert_eq!(info.event_seq, Some(1));

    // A pre-migration backup with catalog.db + library.json exists and opens.
    let backups_root = library.join("backups");
    let backup_dirs: Vec<PathBuf> = fs::read_dir(&backups_root)
        .expect("backups dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backup_dirs.len(), 1, "one migration backup expected");
    let backup_dir = &backup_dirs[0];
    assert!(
        backup_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v1-to-v23-")
    );
    let backup_meta: Value = serde_json::from_slice(
        &fs::read(backup_dir.join("library.json")).expect("backup library.json"),
    )
    .unwrap();
    assert_eq!(backup_meta["schema_version"], json!(1));
    let backup_db =
        Connection::open(backup_dir.join("catalog.db")).expect("open backup catalog.db");
    let backup_version: i64 = backup_db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(backup_version, 1);
    let backup_sessions: i64 = backup_db
        .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(backup_sessions, 1);

    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));

    let mut data_client = ApiClient::connect_data(&runtime, &token).expect("connect legacy token");
    let who = data_client.session_info().expect("legacy session info");
    assert_eq!(who.session.unwrap().session_id, session_id);
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(10),
        })
        .expect("legacy events");
    assert_eq!(events.events.len(), 1);
    assert_eq!(events.events[0].event_type, "session.changed");

    {
        let db = open_db(&library);
        let assets_table: String = db
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'assets'",
                [],
                |row| row.get(0),
            )
            .expect("assets table exists");
        assert_eq!(assets_table, "assets");
        let schema_version: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(schema_version, 23);
    }
    stop_core(proc);

    // Restarting an already-current library must not create another backup.
    let (proc2, mut admin2) = start_core(&library, &runtime, &log);
    assert_eq!(
        admin2
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backup_count = fs::read_dir(&backups_root)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .count();
    assert_eq!(backup_count, 1);
    stop_core(proc2);
}

#[test]
fn failed_migration_rolls_back_all_pending_steps_and_keeps_v1_library() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    fs::create_dir_all(&library).unwrap();
    let library_id = uuid::Uuid::new_v4().to_string();
    let now = shiori_core::storage::time::now_rfc3339();
    {
        let conn = Connection::open(library.join("catalog.db")).expect("v1 catalog");
        conn.execute_batch(
            r#"
            CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );
            INSERT INTO schema_migrations(version, applied_at) VALUES (1, '2026-12-17T00:00:00Z');
            CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO settings(key, value) VALUES ('derived_paused', 'false');
            INSERT INTO settings(key, value) VALUES ('index_generation', '0');
            -- A v1 catalog already carrying manifest_json makes V3's ALTER fail
            -- after V2 has already run, exercising rollback across steps.
            CREATE TABLE derived_outputs (
                cache_key TEXT PRIMARY KEY,
                output_kind TEXT NOT NULL,
                asset_id TEXT,
                version_id TEXT,
                processor_id TEXT NOT NULL,
                processor_version TEXT NOT NULL,
                relative_path TEXT NOT NULL,
                content_sha256 TEXT NOT NULL,
                generated_at TEXT NOT NULL,
                manifest_json TEXT
            );
            "#,
        )
        .expect("create v1 schema with conflicting derived_outputs");
    }
    fs::write(
        library.join("library.json"),
        serde_json::to_vec_pretty(&json!({
            "library_id": library_id,
            "schema_version": 1,
            "created_at": now,
        }))
        .unwrap(),
    )
    .unwrap();

    let mut proc = spawn_core(&library, &runtime, &log, &[]);
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core exits on migration failure");
    assert!(!status.success(), "migration failure must abort startup");

    {
        let db = open_db(&library);
        let schema_version: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(schema_version, 1, "schema_migrations must remain at v1");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM schema_migrations"), 1);
        for table in [
            "assets",
            "asset_versions",
            "version_file_refs",
            "blobs",
            "import_drafts",
            "draft_previews",
            "controlled_terms",
            "search_documents",
        ] {
            let present: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 0, "table {table} must not survive rollback");
        }
        let derived_columns: Vec<String> = {
            let mut statement = db
                .prepare("SELECT name FROM pragma_table_info('derived_outputs')")
                .unwrap();
            statement
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<String>>>()
                .unwrap()
        };
        assert!(derived_columns.iter().any(|name| name == "manifest_json"));
        assert_eq!(derived_columns.len(), 10);
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(1));
    assert_eq!(meta["library_id"], json!(library_id));

    let backups_root = library.join("backups");
    let backup_dirs: Vec<PathBuf> = fs::read_dir(&backups_root)
        .expect("backups dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(
        backup_dirs.len(),
        1,
        "pre-migration backup must be retained"
    );
    assert!(
        backup_dirs[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v1-to-v23-")
    );
    let backup_db =
        Connection::open(backup_dirs[0].join("catalog.db")).expect("open backup catalog.db");
    let backup_version: i64 = backup_db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(backup_version, 1);
}

#[test]
fn fresh_library_does_not_create_migration_backup() {
    let (_tmp, library, runtime, log, _samples_root) = make_workspace();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("fresh library info")
            .library_schema_version,
        23
    );
    stop_core(proc);
    assert!(
        !library.join("backups").exists(),
        "fresh libraries must not create migration backups"
    );
}

#[test]
fn schema_v13_migrates_to_v15_with_backup_preserved_rows_and_idempotent_restart() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let asset_count_before = {
        let db = open_db(&library);
        count(&db, "SELECT COUNT(*) FROM assets")
    };
    {
        let db = open_db(&library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS approvals;
             DROP TABLE IF EXISTS asset_derivations;
             DROP TABLE IF EXISTS export_delivery_items;
             DROP TABLE IF EXISTS export_deliveries;
             DROP TABLE IF EXISTS session_output_roots;
             DROP TABLE IF EXISTS output_roots;
             DELETE FROM settings WHERE key = 'approval_policy';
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
             DELETE FROM settings WHERE key = \'access_generation\';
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
             DELETE FROM schema_migrations WHERE version IN (14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade to schema v13");
    }
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(13);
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
            .starts_with("migration-v13-to-v23-")
    );
    let backup_meta: Value = serde_json::from_slice(
        &fs::read(backups[0].join("library.json")).expect("backup library.json"),
    )
    .unwrap();
    assert_eq!(backup_meta["schema_version"], json!(13));
    {
        let backup_db = Connection::open(backups[0].join("catalog.db")).expect("backup db");
        let version: i64 = backup_db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 13);
        let has_approvals: i64 = backup_db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'approvals'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_approvals, 0);
    }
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
        .expect("asset preserved");
    assert_eq!(asset.current_version_id, seeded.version_id);
    {
        let db = open_db(&library);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM assets"),
            asset_count_before
        );
        for table in [
            "output_roots",
            "session_output_roots",
            "export_deliveries",
            "export_delivery_items",
            "asset_derivations",
            "approvals",
        ] {
            let present: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "table {table} must exist after v14 migration");
        }
        let policy: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'approval_policy'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            policy,
            "{\"bulk_delete_threshold\":10,\"approval_ttl_seconds\":3600,\"restricted_field_approval\":true,\"max_pending_per_session\":20}"
        );
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));
    stop_core(proc);

    // Restarting an already current library does not create another backup.
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backup_count = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .count();
    assert_eq!(backup_count, 1);
    stop_core(proc);
}
