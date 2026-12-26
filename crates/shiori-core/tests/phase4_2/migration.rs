use super::support::*;
use super::*;

#[test]
fn schema_v15_rows_migrate_to_v16_with_external_and_pinned_defaults() {
    let mut ws = Workspace::start();
    let assets = ws.import_codes(&[SampleCode::D]);
    let d_id = assets[&SampleCode::D].asset_id.clone();
    let version_id = assets[&SampleCode::D].version_id.clone();
    ws.stop();
    {
        let db = open_db(&ws.library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS analysis_index_heads;
             DROP INDEX IF EXISTS idx_analysis_units_active_target;
             DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
             ALTER TABLE analysis_providers DROP COLUMN deployment;
             ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;
             ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;
             ALTER TABLE analysis_outbound_log DROP COLUMN external;
             ALTER TABLE analysis_usage DROP COLUMN external;
             CREATE UNIQUE INDEX idx_analysis_units_active_target
                 ON analysis_units(
                     task_kind, asset_id, version_id, frame_key, input_digest,
                     COALESCE(provider_id, ''), COALESCE(model, ''), COALESCE(model_version, '')
                 )
                 WHERE status IN ('queued', 'running');
             CREATE UNIQUE INDEX idx_analysis_units_queued_scope
                 ON analysis_units(task_kind, asset_id, version_id, frame_key)
                 WHERE status = 'queued';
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
             DELETE FROM schema_migrations WHERE version IN (16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade catalog to v15");
        db.execute(
            "INSERT INTO analysis_providers(
                provider_id, kind, endpoint, model, version, capabilities_json,
                cost_cents_per_call, api_key_env, enabled, created_at, updated_at
             ) VALUES ('legacy-provider', 'http_json', 'http://127.0.0.1:1/analyze',
                       'legacy-model', '1', '[\"text_embedding\"]', 7, NULL, 1,
                       '2026-12-23T10:00:00Z', '2026-12-23T10:00:00Z')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, attempts, provider_id, model, model_version,
                created_at, updated_at, started_at, finished_at
             ) VALUES ('text_embedding', ?1, ?2, '', 'legacy-digest', 'manual',
                       'succeeded', 1, 'legacy-provider', 'legacy-model', '1',
                       '2026-12-23T10:00:00Z', '2026-12-23T10:00:01Z',
                       '2026-12-23T10:00:00Z', '2026-12-23T10:00:01Z')",
            rusqlite::params![d_id, version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_usage(
                day, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, cost_cents,
                status, created_at, settled_at, failure_reason
             ) VALUES ('2026-12-23', NULL, 1, 'text_embedding', ?1, ?2, '',
                       'legacy-provider', 'legacy-model', '1', 'legacy-digest', 7,
                       'succeeded', '2026-12-23T10:00:01Z', '2026-12-23T10:00:02Z', NULL)",
            rusqlite::params![d_id, version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_outbound_log(
                at, job_id, unit_id, task_kind, asset_id, version_id, frame_key,
                provider_id, model, model_version, input_digest, endpoint,
                http_status, outcome, duration_ms, request_bytes, response_bytes
             ) VALUES ('2026-12-23T10:00:01Z', NULL, 1, 'text_embedding', ?1, ?2, '',
                       'legacy-provider', 'legacy-model', '1', 'legacy-digest',
                       'http://127.0.0.1:1/analyze', 200, 'succeeded', 1, 1, 1)",
            rusqlite::params![d_id, version_id],
        )
        .unwrap();
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&std::fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(15);
    std::fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    ws.start_core(&[]);
    assert_eq!(
        ws.admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = std::fs::read_dir(ws.library.join("backups"))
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
            .starts_with("migration-v15-to-v23-")
    );
    let db = open_db(&ws.library);
    let provider: (String, String, i64, String) = db
        .query_row(
            "SELECT deployment, local_capabilities_json, shared_image_text_space, model
             FROM analysis_providers WHERE provider_id = 'legacy-provider'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        provider,
        (
            "external".to_string(),
            "[]".to_string(),
            0,
            "legacy-model".to_string()
        )
    );
    let unit: (String, String, i64) = db
        .query_row(
            "SELECT status, provider_id, provider_pinned FROM analysis_units
             WHERE input_digest = 'legacy-digest'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        unit,
        ("succeeded".to_string(), "legacy-provider".to_string(), 0)
    );
    let usage: (String, i64, i64) = db
        .query_row(
            "SELECT status, cost_cents, external FROM analysis_usage
             WHERE input_digest = 'legacy-digest'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(usage, ("succeeded".to_string(), 7, 1));
    let outbound_external: i64 = db
        .query_row(
            "SELECT external FROM analysis_outbound_log WHERE input_digest = 'legacy-digest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(outbound_external, 1);
    let heads_table: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name = 'analysis_index_heads'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(heads_table, 1);
}
