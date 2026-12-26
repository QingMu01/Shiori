use super::support::*;
use super::*;

#[test]
fn schema_v10_migrates_to_v11_with_default_policies_and_backup() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let asset = import_static(
        &mut admin,
        &root_id,
        SampleCode::D.relative_path(),
        MetadataFields {
            title: Some("迁移素材".to_string()),
            tags: vec!["灰白".to_string()],
            ..MetadataFields::default()
        },
    );
    proc.stop();

    {
        let db = open_db(&workspace.library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS collection_members;
             DROP TABLE IF EXISTS collections;
             DROP TABLE IF EXISTS asset_relations;
             DROP TABLE IF EXISTS tag_promotions;
             DROP TABLE IF EXISTS field_policies;
             DELETE FROM settings WHERE key = 'tag_promotion_policy';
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
             DELETE FROM schema_migrations WHERE version IN (11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade schema to v10");
    }
    let meta_path = workspace.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(10);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(workspace.library.join("backups"))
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
            .starts_with("migration-v10-to-v23-")
    );

    let policies = admin.admin_field_policy_list().expect("policies");
    assert_eq!(policies.policies.len(), 10);
    assert!(
        policies
            .policies
            .iter()
            .all(|policy| policy.mode == FieldPolicyMode::Open)
    );
    let promotion = admin.admin_tag_promotion_get().expect("promotion policy");
    assert!(!promotion.enabled);
    assert_eq!(promotion.min_confidence, 0.8);
    let preserved = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(preserved.metadata.fields.title.as_deref(), Some("迁移素材"));
    assert_eq!(preserved.metadata.fields.tags, vec!["灰白".to_string()]);
    assert!(
        admin
            .collections_list(&CollectionsListParams::default())
            .expect("collections")
            .collections
            .is_empty()
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// multi-batch tag promotion attribution, rollback and invalidation
// ---------------------------------------------------------------------------

#[test]
fn schema_v12_migrates_to_v13_with_tag_ownership_backfill() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let imported = import_items(
        &mut admin,
        &root_id,
        vec![ImportManifestItem {
            source: SampleCode::A.relative_path().to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some("迁移晋升素材".to_string()),
                ..MetadataFields::default()
            }),
            frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
            placement: None,
        }],
    );
    let asset_id = imported[0].asset_id.clone();
    let version_id = imported[0].version_id.clone();
    proc.stop();

    let at = "2026-12-19T10:00:00Z";
    let source_json = json!({
        "kind": "system",
        "written_at": at,
        "based_on_version_id": version_id,
        "review_status": "unreviewed",
        "policy": "tag_promotion",
        "promotion_batch": "legacy-batch"
    })
    .to_string();
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE assets SET tags_json = ?1, metadata_revision = 2 WHERE asset_id = ?2",
            rusqlite::params![json!(["灰白"]).to_string(), asset_id],
        )
        .expect("seed tags");
        db.execute(
            "INSERT OR REPLACE INTO metadata_field_sources(asset_id, field, source_json)
             VALUES (?1, 'tags', ?2)",
            rusqlite::params![asset_id, source_json],
        )
        .expect("seed source");
        db.execute(
            "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
             VALUES (?1, 2, ?2, ?3, ?4)",
            rusqlite::params![
                asset_id,
                at,
                source_json,
                json!([{"field": "tags", "before": null, "after": ["灰白"]}]).to_string()
            ],
        )
        .expect("seed history");
        db.execute(
            "INSERT INTO tag_promotions(
                batch_key, asset_id, version_id, from_revision, to_revision, tags_json,
                source_json, created_at
             ) VALUES ('legacy-batch', ?1, ?2, 1, 2, ?3, '{}', ?4)",
            rusqlite::params![asset_id, version_id, json!(["灰白"]).to_string(), at],
        )
        .expect("seed promotion");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS tag_promotion_tags;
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
             DELETE FROM schema_migrations WHERE version IN (13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade schema to v12");
    }
    let meta_path = workspace.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(12);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    assert_eq!(
        admin.server_info().expect("info").library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(workspace.library.join("backups"))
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
        backup_name.starts_with("migration-v12-to-v23-"),
        "{backup_name}"
    );
    {
        let db = open_db(&workspace.library);
        let ownership: Vec<(String, String, Option<String>, Option<String>)> = {
            let mut statement = db
                .prepare(
                    "SELECT tag, batch_key, taken_over_at, reverted_at
                     FROM tag_promotion_tags WHERE asset_id = ?1 ORDER BY promotion_id, tag",
                )
                .unwrap();
            statement
                .query_map(rusqlite::params![asset_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert_eq!(
            ownership,
            vec![("灰白".to_string(), "legacy-batch".to_string(), None, None)]
        );
    }
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(asset.metadata.fields.tags, vec!["灰白".to_string()]);
    let mut spec = samples::sample_frame_structure(SampleCode::A);
    spec.sequences.as_mut().unwrap()[0].fps = Some(24.0);
    admin
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: asset.current_version_id.clone(),
                frame_structure: spec,
                dry_run: None,
            },
            None,
        )
        .expect("invalidate migrated promotion");
    let after = get_asset(&mut admin, &asset_id);
    assert!(after.metadata.fields.tags.is_empty());
    assert_eq!(
        after.metadata.field_sources["tags"].policy.as_deref(),
        Some("tag_promotion_invalidate")
    );
    let records = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: Some("legacy-batch".to_string()),
            asset_id: Some(asset_id.clone()),
        })
        .expect("records");
    assert_eq!(records.promotions.len(), 1);
    assert!(records.promotions[0].reverted_at.is_some());
    proc.stop();
}
