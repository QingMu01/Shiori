use super::support::*;
use super::*;

#[test]
fn schema_v15_new_library_and_v14_migration() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    let info = ws.admin.server_info().expect("server info");
    assert_eq!(info.library_schema_version, 23);
    {
        let db = open_db(&ws.library);
        for table in ["candidate_sets", "candidate_items", "job_history"] {
            let present: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "table {table}");
        }
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('jobs')
                 WHERE name IN ('cancel_requested_at', 'cancel_reason')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 2);
    }
    let library = ws.library.clone();
    ws.stop();
    // Downgrade the catalog to schema v14 by removing the v15 additions.
    {
        let db = open_db(&library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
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
             DELETE FROM schema_migrations WHERE version IN (15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade to v14");
    }
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(14);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let runtime = ws.runtime.clone();
    let log = ws.log.clone();
    let (mut proc, mut admin) = CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        &library,
        &runtime,
        &log,
        &[],
    );
    assert_eq!(
        admin.server_info().expect("info").library_schema_version,
        23
    );
    let backups: Vec<String> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(
        backups[0].starts_with("migration-v14-to-v23-"),
        "{backups:?}"
    );
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset after migration")
        .items
        .into_iter()
        .next()
        .and_then(|item| item.asset)
        .expect("asset");
    assert_eq!(asset.current_version_id, version_id);
    proc.stop();
}

// ---------------------------------------------------------------------------
// 2. session.capabilities
// ---------------------------------------------------------------------------

#[test]
fn session_capabilities_per_tier_and_admin() {
    let mut ws = Workspace::start();
    let admin_caps = ws.admin.session_capabilities().expect("admin capabilities");
    assert!(admin_caps.is_admin);
    assert_eq!(admin_caps.effective_tier, None);
    assert!(admin_caps.session.is_none());
    assert_eq!(admin_caps.job_scope.view, JobViewScope::All);
    assert_eq!(admin_caps.job_scope.cancel, JobCancelScope::All);
    assert!(
        admin_caps
            .allowed_methods
            .iter()
            .any(|m| m == "admin.shutdown")
    );
    for method in [
        "session.capabilities",
        "candidates.create",
        "candidates.update_metadata",
        "assets.find_similar",
        "jobs.cancel",
    ] {
        assert!(
            admin_caps.allowed_methods.iter().any(|m| m == method),
            "admin missing {method}"
        );
    }
    assert_eq!(admin_caps.candidate_sets.max_sets, 16);
    assert_eq!(admin_caps.candidate_sets.max_capacity, 200);
    assert_eq!(admin_caps.candidate_sets.default_ttl_seconds, 86400);
    assert_eq!(
        admin_caps.library_id,
        ws.admin.server_info().unwrap().library_id
    );
    let admin_json = serde_json::to_string(&admin_caps).unwrap();
    assert!(!admin_json.contains("shiori_"));

    let (_, _, mut read_only) = ws.issue_session("reader", CapabilityTier::ReadOnly);
    let (_, _, mut meta_write) = ws.issue_session("writer", CapabilityTier::MetadataWrite);
    let (_, _, mut full_write) = ws.issue_session("full", CapabilityTier::FullContentWrite);

    let ro = read_only.session_capabilities().expect("ro caps");
    assert!(!ro.is_admin);
    assert_eq!(ro.effective_tier, Some(CapabilityTier::ReadOnly));
    assert_eq!(ro.job_scope.view, JobViewScope::OwnOrLibraryVisible);
    assert_eq!(ro.job_scope.cancel, JobCancelScope::Own);
    for allowed in [
        "assets.get",
        "assets.search",
        "assets.find_similar",
        "jobs.cancel",
        "candidates.create",
        "candidates.update",
        "candidates.delete",
        "session.capabilities",
    ] {
        assert!(
            ro.allowed_methods.iter().any(|m| m == allowed),
            "ro missing {allowed}"
        );
    }
    for denied in [
        "assets.update_metadata",
        "candidates.update_metadata",
        "assets.trash",
        "assets.import.commit",
        "assets.save_as",
    ] {
        assert!(
            !ro.allowed_methods.iter().any(|m| m == denied),
            "ro leaked {denied}"
        );
    }
    assert!(!ro.allowed_methods.iter().any(|m| m.starts_with("admin.")));

    let mw = meta_write.session_capabilities().expect("mw caps");
    assert!(
        mw.allowed_methods
            .iter()
            .any(|m| m == "assets.update_metadata")
    );
    assert!(
        mw.allowed_methods
            .iter()
            .any(|m| m == "candidates.update_metadata")
    );
    assert!(!mw.allowed_methods.iter().any(|m| m == "assets.trash"));
    assert!(!mw.allowed_methods.iter().any(|m| m == "assets.save_as"));

    let fw = full_write.session_capabilities().expect("fw caps");
    for allowed in [
        "assets.trash",
        "assets.import.commit",
        "assets.save_as",
        "assets.move",
    ] {
        assert!(
            fw.allowed_methods.iter().any(|m| m == allowed),
            "fw missing {allowed}"
        );
    }
    assert!(!fw.allowed_methods.iter().any(|m| m.starts_with("admin.")));
    // Tokens are never part of capabilities.
    let ro_json = serde_json::to_string(&ro).unwrap();
    assert!(!ro_json.contains("shiori_"));
    assert!(!ro_json.contains("token"));
}

// ---------------------------------------------------------------------------
// 3. candidate sets: management, isolation, limits and expiry
// ---------------------------------------------------------------------------
