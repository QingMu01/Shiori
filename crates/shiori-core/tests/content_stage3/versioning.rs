use super::support::*;
use super::*;

#[test]
fn schema_v11_migrates_to_v12_with_backup_and_backfill() {
    let mut workspace = make_workspace();
    let env_day1 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:00Z"),
    ];
    let mut admin = workspace.start_core_env(&env_day1);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let asset = import_static(
        &mut admin,
        &root_id,
        MetadataFields {
            title: Some("migrate-v12".to_string()),
            ..MetadataFields::default()
        },
    );
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash before downgrade");
    workspace.stop_core();

    {
        let db = open_db(&workspace.library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS upload_files;
             DROP TABLE IF EXISTS upload_sessions;
             ALTER TABLE import_drafts DROP COLUMN upload_id;
             ALTER TABLE import_drafts DROP COLUMN source_kind;
             ALTER TABLE assets DROP COLUMN trashed_at_epoch;
             DELETE FROM settings WHERE key IN ('trash_retention_seconds', 'retention_updated_at');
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
             DELETE FROM schema_migrations WHERE version IN (12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade schema to v11");
    }
    let meta_path = workspace.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(11);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let mut admin = workspace.start_core_env(&env_day1);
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
        backup_name.starts_with("migration-v11-to-v23-"),
        "{backup_name}"
    );
    {
        let db = open_db(&workspace.library);
        let epoch: i64 = db
            .query_row(
                "SELECT trashed_at_epoch FROM assets WHERE asset_id = ?1",
                rusqlite::params![asset.asset_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(epoch, 1_767_225_600);
        let retention: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'trash_retention_seconds'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retention, "604800");
        let has_upload_tables: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('upload_sessions', 'upload_files')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_upload_tables, 2);
        let draft_has_columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('import_drafts')
                 WHERE name IN ('source_kind', 'upload_id')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(draft_has_columns, 2);
    }
    let policy = admin.admin_retention_get().expect("retention get");
    assert_eq!(policy.trash_retention_seconds, 604800);
    let item = asset_get_item(&mut admin, &asset.asset_id);
    assert!(item.ok);
    assert_eq!(
        item.asset.unwrap().lifecycle.status,
        LifecycleState::Trashed
    );
    workspace.stop_core();
}

// ---------------------------------------------------------------------------
// version-bound AI metadata invalidation
// ---------------------------------------------------------------------------

#[test]
fn version_change_invalidates_stale_ai_fields_and_keeps_human_values() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let ai_session = issue_session(&mut admin, "ai-describer", CapabilityTier::MetadataWrite);
    let mut ai = ApiClient::connect_data(&workspace.runtime, &ai_session.token).expect("ai client");
    let human_session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Human,
                id: "human-describer".to_string(),
                display_name: None,
            },
            adapter: "cli".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue human session");
    let mut human =
        ApiClient::connect_data(&workspace.runtime, &human_session.token).expect("human client");

    let grid_plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::A.relative_path(),
                    None,
                    samples::sample_frame_structure(SampleCode::A),
                )],
                None,
            ),
            None,
        )
        .expect("plan grid");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: grid_plan.draft_id,
            },
            None,
        )
        .expect("commit grid");
    let job = wait_job(&mut admin, &commit.job_id);
    let JobResult::ImportCommit(imported) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    let asset_id = imported.items[0].asset_id.clone().unwrap();
    let version_id = imported.items[0].version_id.clone().unwrap();

    let check_invalidated =
        |admin: &mut ApiClient, ai: &mut ApiClient, word: &str, asset_id: &str| {
            let detail = get_asset(admin, asset_id);
            assert!(detail.metadata.fields.description.is_none());
            let source = detail
                .metadata
                .field_sources
                .get("description")
                .expect("description source");
            assert_eq!(source.policy.as_deref(), Some("version_invalidate"));
            assert_eq!(
                source.based_on_version_id.as_deref(),
                Some(detail.current_version_id.as_str())
            );
            let history = detail.metadata.history.last().expect("history");
            assert!(
                history
                    .changes
                    .iter()
                    .any(|change| change.field == "description" && change.after.is_null())
            );
            let found = settings_search(admin, Some(word));
            assert!(
                found.iter().all(|hit| hit != asset_id),
                "stale hit for {word}"
            );
            let missing = admin
                .assets_search(&SearchParams {
                    filters: SearchFilters {
                        missing_fields: Some(vec!["description".to_string()]),
                        ..SearchFilters::default()
                    },
                    ..SearchParams::default()
                })
                .expect("missing search");
            assert!(missing.items.iter().any(|card| card.asset_id == asset_id));
            let coverage = admin
                .analysis_coverage(&AnalysisCoverageParams {
                    asset_ids: Some(vec![asset_id.to_string()]),
                    collection_id: None,
                })
                .expect("coverage");
            assert_eq!(coverage.authoritative_descriptions.covered, 0);
            let pre = fill_description(
                ai,
                asset_id,
                detail.metadata_revision,
                &detail.current_version_id,
                "新版可重新补写 boundword",
                true,
            );
            assert!(pre.items[0].ok, "{:?}", pre.items[0].error);
            assert_eq!(pre.items[0].status, UpdateMetadataItemStatus::WouldUpdate);
            assert_eq!(pre.items[0].changed_fields, vec!["description"]);
            assert!(pre.items[0].skipped_fields.is_empty());
        };

    // 1) Write on v1, then FPS-only structure update -> v2 invalidates it.
    let v1_detail = get_asset(&mut admin, &asset_id);
    let written = fill_description(
        &mut ai,
        &asset_id,
        v1_detail.metadata_revision,
        &version_id,
        "旧画面描述 oldword",
        false,
    );
    assert!(written.items[0].applied);
    assert_eq!(
        search_asset_ids(&mut admin, "oldword"),
        vec![asset_id.clone()]
    );
    let detail = get_asset(&mut admin, &asset_id);
    assert_eq!(
        detail.metadata.field_sources["description"]
            .based_on_version_id
            .as_deref(),
        Some(version_id.as_str())
    );
    assert_eq!(
        detail.metadata.field_sources["description"].kind,
        FieldSourceKind::Ai
    );

    let mut spec = samples::sample_frame_structure(SampleCode::A);
    spec.sequences.as_mut().unwrap()[0].fps = Some(24.0);
    let changed = admin
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: version_id.clone(),
                frame_structure: spec,
                dry_run: None,
            },
            None,
        )
        .expect("fps update");
    assert_eq!(changed.status, SetFrameStructureStatus::Updated);
    let v2 = changed.new_version_id.clone().expect("v2");
    assert_ne!(v2, version_id);
    check_invalidated(&mut admin, &mut ai, "oldword", &asset_id);
    let audits = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            command: Some("metadata.version_invalidate".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(audits.events.len(), 1);

    // Rewrite for v2, then replace content -> v3 invalidates it as well.
    let v2_detail = get_asset(&mut admin, &asset_id);
    let rewritten = fill_description(
        &mut ai,
        &asset_id,
        v2_detail.metadata_revision,
        &v2,
        "第二版描述 secondword",
        false,
    );
    assert!(rewritten.items[0].applied);
    assert_eq!(
        search_asset_ids(&mut admin, "secondword"),
        vec![asset_id.clone()]
    );
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: v2.clone(),
                root_id: Some(root_id.clone()),
                upload_id: None,
                source: SampleCode::D.relative_path().to_string(),
                files: None,
                frame_structure: Some(single_spec()),
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace content");
    let v3 = replaced.new_version_id.clone().expect("v3");
    check_invalidated(&mut admin, &mut ai, "secondword", &asset_id);

    // New version can be filled again; restoring an old version invalidates it.
    let v3_detail = get_asset(&mut admin, &asset_id);
    let rewritten = fill_description(
        &mut ai,
        &asset_id,
        v3_detail.metadata_revision,
        &v3,
        "第三版描述 thirdword",
        false,
    );
    assert!(rewritten.items[0].applied);
    assert_eq!(
        search_asset_ids(&mut admin, "thirdword"),
        vec![asset_id.clone()]
    );
    let restored = admin
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: v3.clone(),
                version_id: version_id.clone(),
                dry_run: None,
            },
            None,
        )
        .expect("restore version");
    assert_eq!(restored.status, RestoreVersionStatus::Restored);
    check_invalidated(&mut admin, &mut ai, "thirdword", &asset_id);
    let new_detail = get_asset(&mut admin, &asset_id);
    let written = fill_description(
        &mut ai,
        &asset_id,
        new_detail.metadata_revision,
        &new_detail.current_version_id,
        "恢复后新版描述 newword",
        false,
    );
    assert!(written.items[0].applied);
    assert_eq!(
        search_asset_ids(&mut admin, "newword"),
        vec![asset_id.clone()]
    );
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: Some(vec![asset_id.clone()]),
            collection_id: None,
        })
        .expect("coverage after rewrite");
    assert_eq!(coverage.authoritative_descriptions.covered, 1);
    let audits = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            command: Some("metadata.version_invalidate".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit all");
    assert_eq!(audits.events.len(), 3);

    // Human-written descriptions remain asset-level across version changes.
    let human_asset = import_single_via_root(&mut admin, &root_id, SampleCode::D.relative_path());
    let human_detail = get_asset(&mut admin, &human_asset.asset_id);
    let human_write = human
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: human_asset.asset_id.clone(),
                    expected_metadata_revision: human_detail.metadata_revision,
                    expected_version: Some(human_detail.current_version_id.clone()),
                    mode: Some(MetadataUpdateMode::FillMissing),
                    patch: MetadataPatch {
                        description: Some("人工维护 humanword".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("human description");
    assert!(human_write.items[0].applied);
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: human_asset.asset_id.clone(),
                expected_version: human_detail.current_version_id.clone(),
                root_id: Some(root_id.clone()),
                upload_id: None,
                source: SampleCode::D.relative_path().to_string(),
                files: None,
                frame_structure: Some(single_spec()),
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace human asset");
    assert!(replaced.applied);
    let kept = get_asset(&mut admin, &human_asset.asset_id);
    assert_eq!(
        kept.metadata.fields.description.as_deref(),
        Some("人工维护 humanword")
    );
    assert_eq!(
        kept.metadata.field_sources["description"].kind,
        FieldSourceKind::Human
    );
    assert_eq!(
        search_asset_ids(&mut admin, "humanword"),
        vec![human_asset.asset_id.clone()]
    );
    workspace.stop_core();
}
