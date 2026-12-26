use super::support::*;
use super::*;

#[test]
fn search_service_auto_sync_corrupt_snapshot_rebuild_and_concurrency() {
    let mut ws = Workspace::start();
    let (a, _a_v) = ws.import_sample(SampleCode::A, "Zephyr Alpha", "zephyr alpha", &["group-a"]);
    let (b, _b_v) = ws.import_sample(SampleCode::B, "Zephyr Beta", "zephyr beta", &["group-b"]);
    ws.wait_index_settled();
    ws.admin
        .admin_search_service_sync(None)
        .expect("initial sync");
    let ready = ws._tmp.path().join("search-auto.ready");
    let (mut service, endpoint) = SearchProc::start(&ws.snapshot_path(), &ready);
    ws.set_service(true, Some(&endpoint));
    let initial = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&initial).len(), 2);
    assert_service_used(&initial);

    // Metadata update bumps the generation; the next query detects the stale
    // local snapshot and synchronizes outside the database lock.
    let asset_a = ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get a");
    let revision = asset_a.items[0].asset.as_ref().unwrap().metadata_revision;
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: revision,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Quartz Alpha".to_string()),
                        summary: Some("quartz alpha".to_string()),
                        description: Some("quartz alpha description".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update a");
    ws.wait_index_settled();
    let after_update = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_update), vec![b.clone()]);
    assert_service_used(&after_update);
    let quartz = search_full(&mut ws.admin, "quartz");
    assert_eq!(search_ids(&quartz), vec![a.clone()]);
    assert_service_used(&quartz);
    let status = ws.admin.admin_search_service_get().expect("status");
    assert!(status.snapshot_in_sync);
    assert_eq!(
        status.snapshot_index_generation,
        Some(after_update.index_generation)
    );

    // Index rebuild clears derived documents and bumps the generation; the
    // next query rebuilds the snapshot on demand and still serves results.
    ws.admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::Search),
            },
            None,
        )
        .expect("rebuild search index");
    ws.wait_index_settled();
    let after_rebuild = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_rebuild), vec![b.clone()]);
    assert_service_used(&after_rebuild);
    assert!(ws.snapshot_path().exists());

    // Deleting or corrupting the snapshot is repaired before the service call.
    fs::remove_file(ws.snapshot_path()).expect("delete snapshot");
    let after_delete = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_delete), vec![b.clone()]);
    assert_service_used(&after_delete);
    assert!(load_snapshot_file(&ws.snapshot_path()).is_ok());

    fs::write(ws.snapshot_path(), b"{not-valid-json").expect("corrupt snapshot");
    let after_corrupt = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_corrupt), vec![b.clone()]);
    assert_service_used(&after_corrupt);
    assert!(load_snapshot_file(&ws.snapshot_path()).is_ok());

    // Concurrent queries and admin sync calls use atomic snapshot replacement
    // and stay consistent.
    let mut handles = Vec::new();
    for _ in 0..4 {
        let runtime = ws.runtime.clone();
        let expected_b = b.clone();
        handles.push(std::thread::spawn(move || {
            let mut client = ApiClient::connect_admin(&runtime).expect("connect admin");
            for _ in 0..5 {
                let result = search_full(&mut client, "zephyr");
                assert_eq!(search_ids(&result), vec![expected_b.clone()]);
                assert_service_used(&result);
            }
        }));
    }
    let runtime = ws.runtime.clone();
    handles.push(std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime).expect("connect admin");
        for _ in 0..3 {
            let sync = client
                .admin_search_service_sync(None)
                .expect("concurrent sync");
            assert!(sync.document_count >= 2);
        }
    }));
    for handle in handles {
        handle.join().expect("join concurrent worker");
    }
    let snapshot = load_snapshot_file(&ws.snapshot_path()).expect("snapshot remains valid");
    assert_eq!(
        snapshot.library_id,
        ws.admin.admin_server_info().unwrap().server.library_id
    );
    service.stop();
    assert!(!ready.exists(), "ready file must be removed on shutdown");
}

// ---------------------------------------------------------------------------
// 5. Standalone `shiori-search` protocol, limits and deployment safety
// ---------------------------------------------------------------------------

#[test]
fn search_service_large_result_truncation_falls_back_with_parity() {
    let mut ws = Workspace::start();
    // Keep derived consumption paused so importing 201 fixtures does not
    // spend the test budget on background preview/index work; lexical search
    // and snapshot materialization fall back to authoritative metadata.
    ws.admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let mut items = Vec::new();
    for index in 0..201 {
        let relative = format!("bulk/doc_{index:03}.bin");
        ws.write(&relative, b"opaque");
        items.push(ImportManifestItem {
            source: relative,
            files: None,
            metadata: Some(MetadataFields {
                title: Some(format!("Bulk {index}")),
                summary: Some("bulkneedle summary".to_string()),
                description: Some(format!("bulkneedle description {index}")),
                tags: vec!["bulk".to_string()],
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: None,
        });
    }
    for chunk in items.chunks(100) {
        ws.import_items(chunk.to_vec());
    }

    let baseline = search_full(&mut ws.admin, "bulkneedle");
    assert_eq!(baseline.items.len(), 50);

    ws.admin.admin_search_service_sync(None).expect("sync");
    let ready = ws._tmp.path().join("search-large.ready");
    let (mut service, endpoint) = SearchProc::start(&ws.snapshot_path(), &ready);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(endpoint.clone()),
            },
            None,
        )
        .expect("enable service");
    let result = search_full(&mut ws.admin, "bulkneedle");
    assert_eq!(search_ids(&result), search_ids(&baseline));
    assert_eq!(result.has_more, baseline.has_more);
    assert_eq!(result.truncated, baseline.truncated);
    assert_eq!(result.truncation_reasons, baseline.truncation_reasons);
    assert_service_fallback(&result, Some("truncated"));

    service.stop();
    assert!(!ready.exists(), "ready file must be cleaned on shutdown");
}
