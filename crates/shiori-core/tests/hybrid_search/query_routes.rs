use super::corpus::*;
use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
fn frame_level_visual_route_truncates_strictly_to_top_k() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let mut specs = Vec::new();
    for index in 0..21 {
        let relative = format!("topk/f{index:02}.png");
        write_sequence_png(
            &workspace.root,
            &relative,
            1,
            [235, 235, 235],
            1,
            false,
            false,
        );
        let key: &'static str = Box::leak(format!("k{index:02}").into_boxed_str());
        specs.push(CorpusAsset {
            key,
            summary: "synthetic top-k fixture",
            relative_path: relative,
            metadata: empty_metadata(),
            frame_structure: sequence_structure(1, 12.0, false, true),
        });
    }
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let ids: Vec<String> = specs
        .iter()
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();
    set_settings(&mut admin, 100_000, 4);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::VisualEmbedding]);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let job = run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    wait_until("visual coverage", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("coverage search");
        (result.retrieval.coverage.visual_vector_indexed >= 21
            && result.retrieval.coverage.derived_features_indexed >= 21)
            .then_some(())
    });

    let mut cursor = None;
    let mut collected: Vec<(String, String)> = Vec::new();
    let mut saw_route_truncation = false;
    for _ in 0..25 {
        let result = search_with(
            &mut admin,
            Some("向上爆发特效"),
            missing_metadata_filter(),
            Some(1),
            cursor,
            Some(SearchResultLevel::Frame),
        )
        .expect("frame page");
        if result
            .truncation_reasons
            .iter()
            .any(|reason| reason == "route_top_k")
        {
            saw_route_truncation = true;
        }
        assert!(result.truncated);
        for card in &result.items {
            collected.push((
                card.asset_id.clone(),
                card.frame_key.clone().expect("frame key"),
            ));
        }
        cursor = result.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert!(cursor.is_none(), "pagination should terminate");
    assert!(
        saw_route_truncation,
        "frame-level visual route truncation must be reported"
    );
    assert_eq!(
        collected.len(),
        20,
        "only route Top-K visual frames may enter frame-level results"
    );
    let distinct: std::collections::HashSet<&String> =
        collected.iter().map(|(asset_id, _)| asset_id).collect();
    assert_eq!(distinct.len(), 20);

    // Equal similarities put the largest ID outside visual Top-K. Its lexical
    // hit must not acquire that excluded frame's similarity bonus.
    let outside = ids.iter().max().expect("21st ID");
    assert!(!distinct.contains(outside));
    let updated = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: outside.clone(),
                    expected_version: None,
                    expected_metadata_revision: 1,
                    patch: MetadataPatch {
                        title: Some("向上爆发特效".to_owned()),
                        ..Default::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("title update");
    assert_eq!(updated.items[0].status, UpdateMetadataItemStatus::Updated);
    let result = search_with(
        &mut admin,
        Some("向上爆发特效"),
        SearchFilters::default(),
        Some(5),
        None,
        None,
    )
    .expect("asset Top-K");
    let lexical_only = result
        .items
        .iter()
        .find(|card| card.asset_id == *outside)
        .expect("lexical card");
    assert!(
        lexical_only
            .reasons
            .iter()
            .any(|reason| reason.field == "title")
    );
    assert!(
        lexical_only
            .reasons
            .iter()
            .all(|reason| reason.kind != HitReasonKind::VisualVector)
    );
    let score = lexical_only
        .reasons
        .iter()
        .find(|reason| reason.field == "score")
        .expect("rerank score");
    assert!(score.detail.contains("evidence=0.1900"), "{score:?}");
    workspace.stop_core();
}

#[test]
fn search_documents_semantic_and_alias_drift_use_fresh_data_and_rebuild() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let neutral = assets["n_gray_up_bottom"].clone();
    let named = assets["named_upward"].clone();
    wait_derived_features(&workspace.library, &neutral.version_id);
    wait_derived_features(&workspace.library, &named.version_id);

    set_settings(&mut admin, 100_000, 2);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::SemanticAnalysis]);
    set_policy(
        &mut admin,
        TaskKind::SemanticAnalysis,
        true,
        true,
        Some("stub"),
    );
    let job = run_analysis_batch(
        &mut admin,
        TaskKind::SemanticAnalysis,
        std::slice::from_ref(&neutral.asset_id),
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    wait_until("initial semantic document", || {
        let db = db_conn(&workspace.library);
        let raw: Option<String> = db
            .query_row(
                "SELECT semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![neutral.asset_id],
                |row| row.get(0),
            )
            .ok();
        raw.filter(|text| text.contains("角色脚下"))
    });

    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    {
        let db = db_conn(&workspace.library);
        let digest: String = db
            .query_row(
                "SELECT input_digest FROM analysis_results
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1
                   AND version_id = ?2 AND frame_key = ''",
                rusqlite::params![neutral.asset_id, neutral.version_id],
                |row| row.get(0),
            )
            .expect("semantic digest");
        db.execute(
            "UPDATE analysis_results SET result_json = ?1
             WHERE task_kind = 'semantic_analysis' AND asset_id = ?2
               AND version_id = ?3 AND frame_key = '' AND input_digest = ?4",
            rusqlite::params![
                json!({
                    "summary": "银色星光魔法",
                    "description": "银色星光",
                    "tags": ["星光"],
                    "applicable_scenes": ["角色脚下"]
                })
                .to_string(),
                neutral.asset_id,
                neutral.version_id,
                digest
            ],
        )
        .expect("update semantic result");
    }
    let immediate_semantic = search_with(
        &mut admin,
        Some("银色星光"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("search fresh semantic while index stale");
    let semantic_card = immediate_semantic
        .items
        .iter()
        .find(|card| card.asset_id == neutral.asset_id)
        .expect("fresh semantic evidence must be searchable before rebuild");
    assert_eq!(
        semantic_card.processing.search_index,
        ProcessingState::Pending
    );
    assert!(immediate_semantic.retrieval.coverage.semantic_indexed >= 1);
    {
        let db = db_conn(&workspace.library);
        let raw: String = db
            .query_row(
                "SELECT semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![neutral.asset_id],
                |row| row.get(0),
            )
            .expect("semantic json");
        assert!(!raw.contains("银色星光"));
    }
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_until("rebuilt semantic document", || {
        let db = db_conn(&workspace.library);
        let raw: Option<String> = db
            .query_row(
                "SELECT semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![neutral.asset_id],
                |row| row.get(0),
            )
            .ok();
        raw.filter(|text| text.contains("银色星光"))
    });
    wait_until("semantic search index ready", || {
        let result = search_with(
            &mut admin,
            Some("银色星光"),
            missing_metadata_filter(),
            Some(10),
            None,
            None,
        )
        .expect("semantic search after rebuild");
        result
            .items
            .iter()
            .find(|card| card.asset_id == neutral.asset_id)
            .filter(|card| card.processing.search_index == ProcessingState::Ready)
            .cloned()
    });

    // Controlled-term alias change with the same version and metadata revision.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived for alias");
    {
        let db = db_conn(&workspace.library);
        db.execute(
            "UPDATE controlled_terms SET aliases_json = ?1 WHERE canonical = '灰白'",
            rusqlite::params![
                json!([
                    "gray",
                    "grey",
                    "gray-white",
                    "grey-white",
                    "gray white",
                    "grey white",
                    "white",
                    "silver"
                ])
                .to_string()
            ],
        )
        .expect("update controlled terms");
    }
    let immediate_alias = search_with(
        &mut admin,
        Some("silver"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("search fresh alias while index stale");
    let alias_card = immediate_alias
        .items
        .iter()
        .find(|card| card.asset_id == named.asset_id)
        .expect("fresh controlled-term alias must be searchable before rebuild");
    assert_eq!(alias_card.processing.search_index, ProcessingState::Pending);
    assert!(
        immediate_alias
            .interpretation
            .alias_matches
            .iter()
            .any(|alias| alias.canonical == "灰白" && alias.matched == "silver")
    );
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived for alias");
    wait_until("rebuilt alias document", || {
        let db = db_conn(&workspace.library);
        let raw: Option<String> = db
            .query_row(
                "SELECT aliases_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![named.asset_id],
                |row| row.get(0),
            )
            .ok();
        raw.filter(|text| text.contains("silver"))
    });
    wait_until("alias search index ready", || {
        let result = search_with(
            &mut admin,
            Some("silver"),
            SearchFilters::default(),
            Some(10),
            None,
            None,
        )
        .expect("alias search after rebuild");
        result
            .items
            .iter()
            .find(|card| card.asset_id == named.asset_id)
            .filter(|card| card.processing.search_index == ProcessingState::Ready)
            .cloned()
    });
    workspace.stop_core();
}

#[test]
fn schema_v8_to_v9_upgrade_backfills_v2_derived_stats_and_rebuilds_documents() {
    let mut workspace = make_workspace();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let neutral = assets["n_gray_up_bottom"].clone();
    let named = assets["named_upward"].clone();
    wait_derived_features(&workspace.library, &neutral.version_id);
    wait_derived_features(&workspace.library, &named.version_id);
    let version_ids = vec![neutral.version_id.clone(), named.version_id.clone()];
    workspace.stop_core();

    {
        let db = db_conn(&workspace.library);
        for version_id in &version_ids {
            db.execute(
                "UPDATE derived_outputs
                 SET cache_key = 'legacy-v1-' || cache_key,
                     processor_version = '1',
                     manifest_json = NULL
                 WHERE output_kind = 'version_stats' AND version_id = ?1",
                rusqlite::params![version_id],
            )
            .expect("downgrade derived stats");
        }
        let old_aliases = json!([
            "upward_burst",
            "upward burst",
            "gray",
            "grey",
            "gray-white",
            "grey-white",
            "burst"
        ])
        .to_string();
        db.execute(
            "UPDATE search_documents SET aliases_json = ?1 WHERE asset_id = ?2",
            rusqlite::params![old_aliases, named.asset_id],
        )
        .expect("write stale aliases");
        db.execute(
            "UPDATE controlled_terms SET aliases_json = ?1 WHERE canonical = '灰白'",
            rusqlite::params![json!(["gray", "grey", "gray-white", "grey-white"]).to_string()],
        )
        .expect("write old controlled terms");
        db.execute(
            "INSERT OR REPLACE INTO settings(key, value) VALUES ('search_documents_reconcile', 'false')",
            [],
        )
        .expect("reset reconcile flag");
        db.execute("ALTER TABLE search_documents DROP COLUMN ocr_json", [])
            .expect("drop v10 column");
        db.execute("ALTER TABLE search_documents DROP COLUMN semantic_json", [])
            .expect("drop v9 column");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS upload_files;
             DROP TABLE IF EXISTS upload_sessions;
             DROP TABLE IF EXISTS tag_promotion_tags;
             DROP TABLE IF EXISTS collection_members;
             DROP TABLE IF EXISTS collections;
             DROP TABLE IF EXISTS asset_relations;
             DROP TABLE IF EXISTS tag_promotions;
             DROP TABLE IF EXISTS field_policies;
             ALTER TABLE import_drafts DROP COLUMN upload_id;
             ALTER TABLE import_drafts DROP COLUMN source_kind;
             ALTER TABLE assets DROP COLUMN trashed_at_epoch;
             DELETE FROM settings WHERE key IN ('trash_retention_policy', 'tag_promotion_policy', 'trash_retention_seconds', 'retention_updated_at');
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
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
",
        )
        .expect("drop post-v8 schema additions");
        db.execute_batch(
            "DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version >= 9",
        )
        .expect("downgrade schema marker");
    }
    let meta_path = workspace.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(8);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let mut admin = workspace.start_core();
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        shiori_core::storage::db::CURRENT_SCHEMA_VERSION
    );
    wait_until("v2 derived features backfill", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("coverage search");
        (result.retrieval.coverage.derived_features_indexed >= 2).then_some(())
    });
    {
        let db = db_conn(&workspace.library);
        for version_id in &version_ids {
            let count: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM derived_outputs
                     WHERE version_id = ?1 AND output_kind = 'version_stats'
                       AND processor_id = 'shiori-derived-stats'
                       AND processor_version = '2'
                       AND manifest_json IS NOT NULL",
                    rusqlite::params![version_id],
                    |row| row.get(0),
                )
                .expect("v2 stats count");
            assert_eq!(count, 1, "v2 derived stats expected for {version_id}");
        }
    }
    let graph = search_with(
        &mut admin,
        Some("灰"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("derived evidence search after upgrade");
    let card = graph
        .items
        .iter()
        .find(|card| card.asset_id == neutral.asset_id)
        .expect("derived color evidence should route the neutral asset");
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Derived),
        "reasons: {:?}",
        card.reasons
    );
    wait_until("rebuilt v9 search documents", || {
        let db = db_conn(&workspace.library);
        let row: Option<(String, Option<String>)> = db
            .query_row(
                "SELECT aliases_json, semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![named.asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        row.filter(|(aliases, semantic)| {
            aliases.contains("white")
                && aliases.contains("explosion")
                && semantic.as_deref() == Some("{}")
        })
        .map(|_| ())
    });
    // Authority was not modified by derived backfill or migration.
    let view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: named.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset view")
        .items[0]
        .asset
        .clone()
        .expect("asset");
    assert_eq!(view.metadata_revision, 1);
    assert_eq!(view.current_version_id, named.version_id);
    assert_eq!(view.metadata.fields.title.as_deref(), Some("向上爆发"));
    assert_eq!(view.metadata.fields.tags, named.metadata.tags);
    workspace.stop_core();
}

#[test]
fn dimension_mismatch_notes_are_emitted_even_with_vector_hits() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let neutral = assets["n_gray_up_bottom"].clone();
    let named = assets["named_upward"].clone();
    let ids = vec![neutral.asset_id.clone(), named.asset_id.clone()];
    set_settings(&mut admin, 100_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 2, 2);
    {
        let db = db_conn(&workspace.library);
        db.execute(
            "UPDATE analysis_vectors SET dimensions = 9, vector_json = ?1
             WHERE task_kind = 'text_embedding' AND asset_id = ?2",
            rusqlite::params![
                json!([0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1]).to_string(),
                neutral.asset_id
            ],
        )
        .expect("mutate text vector dimensions");
        db.execute(
            "UPDATE analysis_vectors SET dimensions = 9, vector_json = ?1
             WHERE task_kind = 'visual_embedding' AND asset_id = ?2 AND frame_key = 'f00'",
            rusqlite::params![
                json!([0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1]).to_string(),
                neutral.asset_id
            ],
        )
        .expect("mutate visual vector dimensions");
    }
    let result = search_with(
        &mut admin,
        Some("灰白向上爆发"),
        missing_metadata_filter(),
        Some(50),
        None,
        None,
    )
    .expect("search with mixed vector dimensions");
    assert!(!result.items.is_empty());
    assert!(
        result
            .retrieval
            .modes_used
            .contains(&RetrievalMode::TextVector)
            || result
                .retrieval
                .modes_used
                .contains(&RetrievalMode::VisualVector)
    );
    assert!(
        result
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("text vector dimensions do not match")),
        "notes: {:?}",
        result.retrieval.notes
    );
    assert!(
        result
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("visual vector dimensions do not match")),
        "notes: {:?}",
        result.retrieval.notes
    );
    workspace.stop_core();
}

#[test]
fn search_rechecks_session_and_catalog_after_query_embedding() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let specs: Vec<_> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| matches!(spec.key, "named_upward" | "named_red"))
        .collect();
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    set_settings(&mut admin, 100, 2);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    let ids: Vec<_> = assets.values().map(|item| item.asset_id.clone()).collect();
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 2, 0);
    admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");

    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "reader".into(),
                display_name: None,
            },
            adapter: "mcp".into(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("reader");
    let start_search = |query: &'static str| {
        let mut reader =
            ApiClient::connect_data(&workspace.runtime, issued.token.clone()).expect("reader");
        let pending = Arc::new(std::sync::Barrier::new(2));
        server.config.lock().unwrap().query_barrier = Some(Arc::clone(&pending));
        let handle = std::thread::spawn(move || {
            reader.assets_search(&SearchParams {
                query: Some(query.into()),
                ..Default::default()
            })
        });
        wait_until("query reached provider", || {
            server
                .config
                .lock()
                .unwrap()
                .query_barrier
                .is_none()
                .then_some(())
        });
        (pending, handle)
    };

    let (pending, search) = start_search("赤红下坠");
    let trash = admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: assets["named_red"].asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    pending.wait();
    assert_eq!(trash.status, BatchStatus::Succeeded);
    let result = search.join().unwrap().expect("search after deletion");
    assert!(
        result
            .items
            .iter()
            .all(|card| card.asset_id != assets["named_red"].asset_id)
    );
    assert_eq!(result.retrieval.coverage.total_active, 1);
    assert_eq!(server.calls_with_task("query_embedding"), 1);

    let (pending, search) = start_search("向上爆发");
    admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: issued.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    pending.wait();
    let error = expect_api_error(search.join().unwrap());
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    assert_eq!(error.details["reason"], "session_revoked");
    assert_eq!(server.calls_with_task("query_embedding"), 2);
    workspace.stop_core();
}

#[test]
fn full_filename_lookup_preserves_spelling_filters_and_budget() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let mut specs = Vec::new();
    for mut spec in corpus_specs(&workspace.root) {
        let path = match spec.key {
            "named_upward" => "named/upward_burst.png",
            "n_gray_up_24fps" => "neutral/UPWARD_BURST.PNG",
            "n_blue_up" => "neutral/opaque 30fps peak.png",
            "n_red_up" => {
                spec.metadata.title = Some("upward_burst.png".into());
                "neutral/upward-burst.png"
            }
            _ => continue,
        };
        if spec.relative_path != path {
            fs::rename(
                workspace.root.join(&spec.relative_path),
                workspace.root.join(path),
            )
            .unwrap();
            spec.relative_path = path.into();
        }
        specs.push(spec);
    }
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let ids: Vec<_> = assets
        .values()
        .map(|asset| asset.asset_id.clone())
        .collect();
    set_settings(&mut admin, 100, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![
            TaskKind::TextEmbedding,
            TaskKind::VisualEmbedding,
            TaskKind::MultimodalRerank,
        ],
    );
    for task in [TaskKind::TextEmbedding, TaskKind::VisualEmbedding] {
        set_policy(&mut admin, task, true, true, Some("stub"));
        assert_eq!(
            run_analysis_batch(&mut admin, task, &ids).status,
            JobStatus::Succeeded
        );
    }
    wait_vector_coverage(&mut admin, 4, 4);
    let mut params = SearchParams {
        query: Some("  upward_burst.png  ".into()),
        limit: Some(1),
        ..Default::default()
    };
    for key in ["named_upward", "n_gray_up_24fps", "n_red_up"] {
        let page = admin.assets_search(&params).unwrap();
        assert_eq!(page.items[0].asset_id, assets[key].asset_id);
        assert_eq!(page.retrieval.modes_used, [RetrievalMode::Lexical]);
        assert!(page.items[0].reasons.iter().any(|r| r.field == "filename"));
        params.cursor = page.next_cursor;
    }
    assert!(params.cursor.is_none());
    params.query = Some("UPWARD_BURST.PNG".into());
    params.result_level = Some(SearchResultLevel::Frame);
    let frame = admin.assets_search(&params).unwrap();
    assert_eq!(frame.items[0].asset_id, assets["n_gray_up_24fps"].asset_id);
    params.filters.fps = Some(12.0);
    let filtered = admin.assets_search(&params).unwrap();
    assert_eq!(filtered.items[0].asset_id, assets["named_upward"].asset_id);
    params.query = Some("opaque 30fps peak.png".into());
    let literal = admin.assets_search(&params).unwrap();
    assert_eq!(literal.items[0].asset_id, assets["n_blue_up"].asset_id);
    assert_eq!(literal.interpretation.terms, ["opaque 30fps peak.png"]);
    assert_eq!(literal.interpretation.effective_filters, params.filters);
    assert!(literal.interpretation.soft_intents.is_empty());
    assert_eq!(server.calls_with_task("query_embedding"), 0);
    assert_eq!(server.calls_with_task("multimodal_rerank"), 0);
    params.query = Some("upward burst 12fps".into());
    admin.assets_search(&params).unwrap();
    assert_eq!(server.calls_with_task("query_embedding"), 2);
    workspace.stop_core();
}

#[test]
fn visual_duplicates_collapse_before_paging_and_preserve_playback_variants() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let mut specs: Vec<_> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| {
            matches!(
                spec.key,
                "n_gray_up_bottom" | "n_gray_up_24fps" | "n_gray_up_8f_loop" | "n_gray_up_top"
            )
        })
        .collect();
    let mut copy = specs[0].clone();
    copy.key = "near_copy";
    copy.relative_path = "neutral/copy.png".into();
    write_sequence_png(
        &workspace.root,
        &copy.relative_path,
        7,
        [234, 234, 234],
        1,
        false,
        false,
    );
    specs.push(copy);
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    set_settings(&mut admin, 100, 3);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::VisualEmbedding]);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let ids: Vec<_> = assets.values().map(|item| item.asset_id.clone()).collect();
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 0, 5);
    for item in assets.values() {
        wait_derived_features(&workspace.library, &item.version_id);
    }
    let all = admin.assets_search(&SearchParams::default()).unwrap();
    assert_eq!(all.items.len(), 5);
    let mut cursor = None;
    let mut cards = Vec::new();
    loop {
        let page = search_with(
            &mut admin,
            Some("适合角色脚下的灰白色向上爆发特效"),
            missing_metadata_filter(),
            Some(2),
            cursor,
            None,
        )
        .expect("visual page");
        cards.extend(page.items);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(cards.len(), 4);
    let representative = cards
        .iter()
        .find(|card| {
            card.reasons
                .iter()
                .any(|reason| reason.field == "near_duplicates")
        })
        .expect("collapsed copy");
    assert!(
        [
            &assets["near_copy"].asset_id,
            &assets["n_gray_up_bottom"].asset_id
        ]
        .contains(&&representative.asset_id)
    );
    for key in ["n_gray_up_24fps", "n_gray_up_8f_loop", "n_gray_up_top"] {
        assert!(
            cards
                .iter()
                .any(|card| card.asset_id == assets[key].asset_id)
        );
    }
    workspace.stop_core();
}

#[test]
fn multimodal_rerank_checks_shortlist_budget_and_output() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let specs: Vec<_> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| {
            matches!(
                spec.key,
                "n_gray_up_bottom" | "n_gray_up_top" | "n_gray_up_24fps" | "n_gray_up_8f_loop"
            )
        })
        .collect();
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let target = &assets["n_gray_up_bottom"];
    let top = &assets["n_gray_up_top"];
    let ids: Vec<_> = assets.values().map(|item| item.asset_id.clone()).collect();
    set_settings(&mut admin, 100, 2);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::VisualEmbedding]);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 0, 4);
    for item in assets.values() {
        wait_derived_features(&workspace.library, &item.version_id);
    }

    let query = "适合角色脚下的灰白色向上爆发特效 7帧 12 FPS 单次播放 峰值";
    let search = |client: &mut ApiClient| {
        search_with(
            client,
            Some(query),
            missing_metadata_filter(),
            Some(2),
            None,
            None,
        )
        .expect("shortlist")
    };
    let initial = search(&mut admin);
    assert_eq!(initial.items.len(), 2);
    assert_eq!(initial.items[0].asset_id, target.asset_id);
    assert_eq!(initial.items[0].version_id, target.version_id);
    assert_eq!(initial.items[0].matched_frame_key.as_deref(), Some("f03"));
    assert_eq!(initial.items[0].facts.playback_frame_count, Some(7));
    assert_eq!(initial.items[0].facts.fps, Some(12.0));
    assert_eq!(initial.items[0].facts.loop_play, Some(false));
    assert_eq!(server.calls_with_task("multimodal_rerank"), 0);

    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::VisualEmbedding, TaskKind::MultimodalRerank],
    );
    server.config.lock().unwrap().rerank_scores = Some(json!([0.0, 1.0]));
    let reordered = search(&mut admin);
    assert_eq!(reordered.items[0].asset_id, top.asset_id);
    assert!(
        reordered.items[0]
            .reasons
            .iter()
            .any(|reason| reason.field == "multimodal_rerank")
    );
    let call = server
        .calls()
        .into_iter()
        .find(|call| call["task_kind"] == "multimodal_rerank")
        .unwrap();
    let frames = call["input"]["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0]["version_id"], target.version_id);
    assert_eq!(frames[1]["version_id"], top.version_id);
    assert!(frames.iter().all(|frame| frame["frame_key"] == "f03"));
    let audit: String = db_conn(&workspace.library)
        .query_row(
            "SELECT detail_json FROM audit_events WHERE resource = ?1",
            [format!(
                "query:{}",
                call["unit"]["input_digest"].as_str().unwrap()
            )],
            |row| row.get(0),
        )
        .expect("audited shortlist");
    assert!(audit.contains(&target.version_id) && audit.contains(&top.version_id));
    assert!(!audit.contains("角色脚下") && !audit.contains("image_base64"));

    for bad in [json!([0.1]), json!([2.0, 0.0]), json!([0.5, "bad"])] {
        server.config.lock().unwrap().rerank_scores = Some(bad);
        let fallback = search(&mut admin);
        assert_eq!(fallback.items[0].asset_id, target.asset_id);
        assert!(
            fallback
                .retrieval
                .notes
                .iter()
                .any(|note| note.contains("provider_invalid_schema"))
        );
    }
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    let rerank_entries: Vec<_> = usage
        .entries
        .iter()
        .filter(|entry| entry.task_kind == TaskKind::MultimodalRerank)
        .collect();
    assert_eq!(rerank_entries.len(), 4);
    assert_eq!(rerank_entries[0].status, "succeeded");
    assert!(
        rerank_entries[1..]
            .iter()
            .all(|entry| entry.status == "failed")
    );
    assert_eq!(usage.reserved_cents, 0);
    set_settings(&mut admin, usage.spent_cents + 1, 2);
    let fallback = search(&mut admin);
    assert_eq!(fallback.items[0].asset_id, target.asset_id);
    assert!(
        fallback
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("multimodal rerank unavailable: budget_exhausted"))
    );
    assert_eq!(server.calls_with_task("multimodal_rerank"), 4);
    set_settings(&mut admin, 100, 2);
    let page = |client: &mut ApiClient, cursor| {
        search_with(
            client,
            Some(query),
            missing_metadata_filter(),
            Some(1),
            cursor,
            None,
        )
    };
    server.config.lock().unwrap().rerank_scores = Some(json!([0.0, 1.0]));
    let first = page(&mut admin, None).expect("first page");
    assert_eq!(first.items[0].asset_id, top.asset_id);
    let next = first.next_cursor.expect("second page cursor");
    let second = page(&mut admin, Some(next.clone())).expect("stable ranking");
    assert_eq!(second.items[0].asset_id, target.asset_id);
    server.config.lock().unwrap().rerank_scores = Some(json!([1.0, 0.0]));
    let stale = expect_api_error(page(&mut admin, Some(next)));
    assert_eq!(stale.details["reason"], "invalid_cursor");
    let calls = server.calls_with_task("multimodal_rerank");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        false,
        Some("stub"),
    );
    let unauthorized = search(&mut admin);
    assert!(unauthorized.items.is_empty());
    assert_eq!(server.calls_with_task("multimodal_rerank"), calls);
    workspace.stop_core();
}
