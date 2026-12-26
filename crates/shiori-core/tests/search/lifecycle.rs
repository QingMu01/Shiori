use super::support::*;
use super::*;

fn assert_paused_fallback(
    data: &mut ApiClient,
    workspace: &Workspace,
    assets: &HashMap<SampleCode, ImportedAsset>,
) {
    // While derived is paused and the index is empty, authoritative fallback works.
    let paused_target = search(
        data,
        Some("向上爆发"),
        target_filters(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: None,
            inline: Some(true),
            columns: None,
            max_size: None,
        }),
    )
    .expect("paused target");
    assert_eq!(paused_target.items.len(), 1);
    assert_eq!(
        paused_target.items[0].asset_id,
        assets[&SampleCode::A].asset_id
    );
    assert_eq!(paused_target.retrieval.coverage.total_active, 4);
    assert_eq!(paused_target.retrieval.coverage.lexical_indexed, 0);
    assert!(paused_target.items[0].processing.derived_paused);
    assert_eq!(
        paused_target.items[0].processing.search_index,
        shiori_api::ProcessingState::Pending
    );
    assert_eq!(
        paused_target.items[0].processing.previews,
        shiori_api::ProcessingState::Pending
    );
    assert!(paused_target.items[0].inline_preview.is_none());
    assert!(paused_target.truncated);
    assert!(
        paused_target
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_not_ready")
    );
    assert!(
        paused_target
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("paused"))
    );
    {
        let db = open_db(&workspace.library);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM search_documents"), 0);
        assert!(
            count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL"
            ) >= 4
        );
    }

    // Facets also work from authoritative data while paused.
    let paused_facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "asset_class".to_string(),
                "playback_frame_count".to_string(),
            ]),
        })
        .expect("paused facets");
    assert_eq!(paused_facets.fields[0].values[0].value, "frame_sequence");
    assert_eq!(paused_facets.fields[0].values[0].count, 3);
}

fn apply_paused_mutations(
    admin: &mut ApiClient,
    workspace: &Workspace,
    root_id: &str,
    assets: &HashMap<SampleCode, ImportedAsset>,
) -> String {
    // Update A metadata (old terms must stop matching), replace C content
    // (old sequence facts must stop matching), trash and purge B.
    let a = assets[&SampleCode::A].clone();
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        title: Some("新标题".to_string()),
                        summary: Some("新摘要".to_string()),
                        description: Some("新描述".to_string()),
                        tags_remove: Some(vec![
                            "向上爆发".to_string(),
                            "灰白".to_string(),
                            "爆发".to_string(),
                        ]),
                        tags_add: Some(vec!["新标签".to_string()]),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update A metadata");

    let c = assets[&SampleCode::C].clone();
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: c.asset_id.clone(),
                expected_version: c.version_id.clone(),
                root_id: Some(root_id.to_string()),
                source: "d/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace C content");
    let c_new_version = replaced.current_version_id.clone();
    assert_ne!(c_new_version, c.version_id);

    let b = assets[&SampleCode::B].clone();
    admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: b.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash B");
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z'
             WHERE asset_id = ?1",
            rusqlite::params![b.asset_id],
        )
        .unwrap();
    }
    admin
        .admin_maintenance_gc(
            &shiori_api::GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc purges B");
    let b_view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: b.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get B after purge");
    assert!(!b_view.items[0].ok);
    c_new_version
}

fn assert_paused_replay(
    data: &mut ApiClient,
    assets: &HashMap<SampleCode, ImportedAsset>,
    c_new_version: &str,
) {
    let a = assets[&SampleCode::A].clone();
    let b = assets[&SampleCode::B].clone();
    let c = assets[&SampleCode::C].clone();
    // Replay queries while paused: B gone, A old terms gone, C old structure gone.
    let search_old_terms = search(
        data,
        Some("灰白"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("old terms after change");
    let mut old_term_ids = search_ids(&search_old_terms);
    old_term_ids.sort();
    let mut expected_remaining = vec![c.asset_id.clone(), assets[&SampleCode::D].asset_id.clone()];
    expected_remaining.sort();
    assert_eq!(old_term_ids, expected_remaining);
    assert!(!old_term_ids.contains(&a.asset_id));
    assert!(!old_term_ids.contains(&b.asset_id));

    let search_new_title = search(
        data,
        Some("新标题"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("new title");
    assert_eq!(search_ids(&search_new_title), vec![a.asset_id.clone()]);
    assert_eq!(search_new_title.items[0].version_id, a.version_id);
    assert_eq!(search_new_title.retrieval.coverage.total_active, 3);
    assert_eq!(search_new_title.retrieval.coverage.lexical_indexed, 0);

    let grid_search = search(
        data,
        None,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Grid),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("grid");
    assert_eq!(search_ids(&grid_search), vec![a.asset_id.clone()]);
    let static_search = search(
        data,
        None,
        SearchFilters {
            asset_class: Some(AssetClass::StaticImage),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("static");
    let mut static_ids = search_ids(&static_search);
    static_ids.sort();
    let mut expected_static = vec![c.asset_id.clone(), assets[&SampleCode::D].asset_id.clone()];
    expected_static.sort();
    assert_eq!(static_ids, expected_static);
    let c_card = static_search
        .items
        .iter()
        .find(|card| card.asset_id == c.asset_id)
        .expect("C card");
    assert_eq!(c_card.version_id, c_new_version);
    assert_eq!(
        c_card.facts.frame_structure_mode,
        FrameStructureMode::Single
    );
    assert_eq!(c_card.facts.slot_count, 1);
    assert_eq!(c_card.facts.playback_frame_count, None);
    assert_eq!(c_card.facts.fps, None);
    assert_eq!(c_card.facts.loop_play, None);
    let old_structure = search(
        data,
        None,
        SearchFilters {
            playback_frame_count: Some(7),
            loop_play: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("old C structure");
    assert!(
        old_structure
            .items
            .iter()
            .all(|card| card.asset_id != c.asset_id)
    );
}

fn resume_and_verify_index(
    admin: &mut ApiClient,
    data: &mut ApiClient,
    workspace: &Workspace,
    assets: &HashMap<SampleCode, ImportedAsset>,
) {
    let a = assets[&SampleCode::A].clone();
    // Resume derived processing; outbox drains, documents become fresh.
    let generation_before_resume = admin.server_info().expect("server info").index_generation;
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_index_ready(&workspace.library, 3);
    wait_search_coverage(admin, 3);
    let generation_after_resume = admin.server_info().expect("server info").index_generation;
    assert!(generation_after_resume > generation_before_resume);
    let after_resume = search(
        data,
        Some("新标题"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("after resume");
    assert_eq!(search_ids(&after_resume), vec![a.asset_id.clone()]);
    assert_eq!(after_resume.retrieval.coverage.lexical_indexed, 3);
    assert_eq!(
        after_resume.items[0].processing.search_index,
        shiori_api::ProcessingState::Ready
    );
}

fn assert_reads_have_no_side_effects(
    data: &mut ApiClient,
    workspace: &Workspace,
    assets: &HashMap<SampleCode, ImportedAsset>,
) {
    let a = assets[&SampleCode::A].clone();
    // Search/facets do not create revisions, events or audit rows.
    let before_revision: i64 = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT metadata_revision FROM assets WHERE asset_id = ?1",
            rusqlite::params![a.asset_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    let before_events: i64 = {
        let db = open_db(&workspace.library);
        count(&db, "SELECT COALESCE(MAX(seq), 0) FROM events")
    };
    let before_audit: i64 = {
        let db = open_db(&workspace.library);
        count(&db, "SELECT COUNT(*) FROM audit_events")
    };
    for _ in 0..2 {
        let _ =
            search(data, Some("向上爆发"), target_filters(), None, None, None).expect("read query");
        let _ = data
            .facets_list(&FacetsListParams {
                filters: None,
                fields: None,
            })
            .expect("read facets");
    }
    {
        let db = open_db(&workspace.library);
        let after_revision: i64 = db
            .query_row(
                "SELECT metadata_revision FROM assets WHERE asset_id = ?1",
                rusqlite::params![a.asset_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(after_revision, before_revision);
        assert_eq!(
            count(&db, "SELECT COALESCE(MAX(seq), 0) FROM events"),
            before_events
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM audit_events"),
            before_audit
        );
    }
}

#[test]
fn lifecycle_version_index_lag_rebuild_and_read_only_side_effects() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause before import");
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let manifest_bytes = fs::read(&workspace.manifest_path).expect("manifest");
    let manifest: ImportManifest = serde_json::from_slice(&manifest_bytes).expect("manifest");
    let (_, imported) = import_manifest(&mut admin, &root_id, manifest);
    let assets: HashMap<SampleCode, ImportedAsset> = SampleCode::ALL
        .iter()
        .zip(imported)
        .map(|(code, asset)| (*code, asset))
        .collect();
    let session = issue_session(&mut admin, "lifecycle-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    assert_paused_fallback(&mut data, &workspace, &assets);

    let c_new_version = apply_paused_mutations(&mut admin, &workspace, &root_id, &assets);
    assert_paused_replay(&mut data, &assets, &c_new_version);

    resume_and_verify_index(&mut admin, &mut data, &workspace, &assets);
    assert_reads_have_no_side_effects(&mut data, &workspace, &assets);

    // Clear derived directory and index rows with Core stopped so Windows
    // does not block deleting files the worker had open; restart and reconnect,
    // then verify authority fallback and worker rebuild. The worker may race
    // with the first query, so accept either missing or already-rebuilt state.
    let generation_before_rebuild = admin.server_info().unwrap().index_generation;
    proc.stop();
    fs::remove_dir_all(workspace.library.join("derived")).expect("remove derived dir");
    {
        let db = open_db(&workspace.library);
        db.execute("DELETE FROM search_documents", []).unwrap();
    }
    let (mut restarted_proc, mut restarted_admin) =
        start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let mut restarted_data =
        ApiClient::connect_data(&workspace.runtime, &session.token).expect("data after restart");
    let missing_index = search(
        &mut restarted_data,
        Some("新标题"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("fallback after index clear");
    assert_eq!(
        search_ids(&missing_index),
        vec![assets[&SampleCode::A].asset_id.clone()]
    );
    if missing_index.retrieval.coverage.lexical_indexed == 0 {
        assert_eq!(
            missing_index.items[0].processing.search_index,
            shiori_api::ProcessingState::Missing
        );
    } else {
        assert_eq!(missing_index.retrieval.coverage.lexical_indexed, 3);
        assert_eq!(
            missing_index.items[0].processing.search_index,
            shiori_api::ProcessingState::Ready
        );
    }
    wait_index_ready(&workspace.library, 3);
    wait_until(Duration::from_secs(5), || {
        restarted_admin
            .server_info()
            .map(|info| info.index_generation > generation_before_rebuild)
            .unwrap_or(false)
    });
    let rebuilt = search(
        &mut restarted_data,
        Some("新标题"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("after rebuild");
    assert_eq!(rebuilt.retrieval.coverage.lexical_indexed, 3);
    assert_eq!(
        rebuilt.items[0].processing.search_index,
        shiori_api::ProcessingState::Ready
    );

    restarted_proc.stop();
}

#[test]
fn derived_pause_backlog_replay_is_idempotent_and_generation_monotonic() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let a = assets[&SampleCode::A].clone();
    let generation0 = admin.server_info().unwrap().index_generation;

    admin.admin_maintenance_pause_derived(None).expect("pause");
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        title: Some("暂停更新".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update while paused");
    std::thread::sleep(Duration::from_millis(200));
    {
        let db = open_db(&workspace.library);
        assert!(
            count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL"
            ) >= 1
        );
        let (title, revision): (String, i64) = db
            .query_row(
                "SELECT title, metadata_revision FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![a.asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(title, "向上爆发");
        assert_eq!(revision, 1);
        // Duplicate pending outbox entries represent a replayed index update.
        let now = shiori_core::storage::time::now_rfc3339();
        db.execute(
            "INSERT INTO outbox(kind, payload_json, created_at) VALUES ('derived.metadata_stats', ?1, ?2)",
            rusqlite::params![
                json!({"asset_id": a.asset_id, "metadata_revision": 2}).to_string(),
                now
            ],
        )
        .unwrap();
    }
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume");
    wait_index_ready(&workspace.library, 4);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT title, metadata_revision FROM search_documents WHERE asset_id = ?1",
            rusqlite::params![a.asset_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .map(|(title, revision)| title == "暂停更新" && revision == 2)
        .unwrap_or(false)
    });
    {
        let db = open_db(&workspace.library);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM search_documents"), 4);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM search_documents WHERE asset_id = '{}'",
                    a.asset_id
                )
            ),
            1
        );
    }
    let generation1 = admin.server_info().unwrap().index_generation;
    assert!(generation1 > generation0);

    let generation2 = admin.server_info().unwrap().index_generation;
    assert!(generation2 >= generation1);
    proc.stop();
}
