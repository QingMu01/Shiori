use super::support::*;
use super::*;

#[test]
fn metadata_updates_batches_history_permissions_and_validation() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let second = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let ro = issue_session(&mut admin, "meta-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut admin, "meta-mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(&mut admin, "meta-fw", CapabilityTier::FullContentWrite);
    let mut ro_client = ApiClient::connect_data(&runtime, &ro.token).unwrap();
    let mut mw_client = ApiClient::connect_data(&runtime, &mw.token).unwrap();
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    let initial = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("initial get")
        .items[0]
        .asset
        .clone()
        .expect("asset view");
    assert_eq!(initial.metadata_revision, 1);
    assert_eq!(initial.metadata.revision, 1);
    assert_eq!(initial.metadata.history.len(), 1);
    assert_eq!(initial.metadata.history[0].revision, 1);
    assert_eq!(
        initial.metadata.field_sources.get("title").unwrap().kind,
        shiori_api::FieldSourceKind::Import
    );

    metadata_permission_and_dry_run(&mut ro_client, &mut mw_client, &library, &seeded);
    metadata_update_history_idempotency(
        &mut admin,
        &mut mw_client,
        &library,
        &seeded,
        &mw.session.session_id,
    );
    metadata_mixed_validation_and_stale_version(&mut mw_client, &seeded);
    metadata_tier_trashed_and_old_version(
        &mut admin,
        &mut mw_client,
        &mut fw_client,
        &seeded,
        &second,
    );
    stop_core(proc);
}

fn metadata_permission_and_dry_run(
    ro_client: &mut ApiClient,
    mw_client: &mut ApiClient,
    library: &Path,
    seeded: &test_support::SeedAssetResult,
) {
    // Permission tiers.
    let denied_ro = expect_api_error(ro_client.call_value(
        "assets.update_metadata",
        json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "x"}}]}),
        None,
    ));
    assert_eq!(denied_ro.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied_ro
            .details
            .get("required_tier")
            .and_then(Value::as_str),
        Some("metadata_write")
    );

    // Dry run does not persist or consume idempotency.
    let dry = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: Some(seeded.version_id.clone()),
                    patch: MetadataPatch {
                        title: Some("新标题".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-dry-key"),
        )
        .expect("dry run");
    assert!(dry.dry_run);
    assert_eq!(
        dry.items[0].status,
        shiori_api::UpdateMetadataItemStatus::WouldUpdate
    );
    assert!(!dry.items[0].applied);
    assert_eq!(dry.items[0].changed_fields, vec!["title"]);
    assert_eq!(dry.items[0].metadata_revision, Some(1));
    assert!(dry.items[0].metadata.is_some());
    {
        let db = open_db(library);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'meta-dry-key'"
            ),
            0
        );
    }
}

fn metadata_update_history_idempotency(
    admin: &mut ApiClient,
    mw_client: &mut ApiClient,
    library: &Path,
    seeded: &test_support::SeedAssetResult,
    session_id: &str,
) {
    let session_id = session_id.to_string();
    // Real update: patch merge, tags add/remove, field sources and history.
    let patch: MetadataPatch = serde_json::from_value(json!({
        "title": "新标题",
        "tags_add": ["新", "灰白"],
        "tags_remove": ["爆发"],
    }))
    .unwrap();
    let audit_before = {
        let db = open_db(library);
        audit_count(&db, "assets.update_metadata")
    };
    let updated = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: Some(seeded.version_id.clone()),
                    patch,
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-key"),
        )
        .expect("update metadata");
    assert!(!updated.dry_run);
    assert_eq!(updated.status, shiori_api::BatchStatus::Succeeded);
    let item = &updated.items[0];
    assert!(item.ok);
    assert!(item.applied);
    assert_eq!(item.status, shiori_api::UpdateMetadataItemStatus::Updated);
    assert_eq!(item.changed_fields, vec!["title", "tags"]);
    assert_eq!(item.metadata_revision, Some(2));
    let view = item.metadata.as_ref().expect("metadata view");
    assert_eq!(view.revision, 2);
    assert_eq!(view.fields.title.as_deref(), Some("新标题"));
    assert_eq!(view.fields.tags, vec!["向上爆发", "灰白", "新"]);
    assert_eq!(view.history.len(), 2);
    assert_eq!(view.history[1].revision, 2);
    assert_eq!(view.history[1].changes.len(), 2);
    assert_eq!(view.history[1].changes[0].field, "title");
    assert_eq!(view.history[1].changes[1].field, "tags");
    let title_source = view.field_sources.get("title").expect("title source");
    assert_eq!(title_source.kind, shiori_api::FieldSourceKind::Ai);
    assert_eq!(title_source.principal_id.as_deref(), Some("meta-mw"));
    assert_eq!(
        title_source.session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(title_source.adapter.as_deref(), Some("mcp"));
    assert_eq!(
        title_source.based_on_version_id.as_deref(),
        Some(seeded.version_id.as_str())
    );
    assert_eq!(
        view.field_sources.get("title").unwrap().written_at,
        view.history[1].at
    );
    {
        let db = open_db(library);
        assert_eq!(audit_count(&db, "assets.update_metadata"), audit_before + 1);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'meta-key' AND principal = '{}'",
                    session_id
                )
            ),
            1
        );
    }
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .unwrap();
    assert!(events.events.iter().any(|event| {
        event.event_type == "asset.metadata_updated"
            && event.data["asset_id"] == json!(seeded.asset_id)
    }));

    // Replaying the same key and params returns the original result.
    let replay = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: Some(seeded.version_id.clone()),
                    patch: serde_json::from_value(json!({
                        "title": "新标题",
                        "tags_add": ["新", "灰白"],
                        "tags_remove": ["爆发"],
                    }))
                    .unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-key"),
        )
        .expect("replay metadata");
    assert_eq!(replay, updated);

    // Unchanged patch with same revision does not bump revision/history/audit,
    // but still records the successful response for idempotent replay.
    let audit_before_same = {
        let db = open_db(library);
        audit_count(&db, "assets.update_metadata")
    };
    let unchanged = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 2,
                    expected_version: Some(seeded.version_id.clone()),
                    patch: serde_json::from_value(json!({"title":"新标题","tags_add":["新"]}))
                        .unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-unchanged-key"),
        )
        .expect("unchanged metadata");
    assert_eq!(
        unchanged.items[0].status,
        shiori_api::UpdateMetadataItemStatus::Unchanged
    );
    assert!(!unchanged.items[0].applied);
    assert!(unchanged.items[0].changed_fields.is_empty());
    assert_eq!(unchanged.items[0].metadata_revision, Some(2));
    {
        let db = open_db(library);
        assert_eq!(
            audit_count(&db, "assets.update_metadata"),
            audit_before_same
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'meta-unchanged-key'"
            ),
            1
        );
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT metadata_revision FROM assets WHERE asset_id = '{}'",
                    seeded.asset_id
                )
            ),
            2
        );
    }
    let unchanged_replay = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 2,
                    expected_version: Some(seeded.version_id.clone()),
                    patch: serde_json::from_value(json!({"title":"新标题","tags_add":["新"]}))
                        .unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-unchanged-key"),
        )
        .expect("unchanged metadata replay");
    assert_eq!(unchanged_replay, unchanged);
}

fn metadata_mixed_validation_and_stale_version(
    mw_client: &mut ApiClient,
    seeded: &test_support::SeedAssetResult,
) {
    // Per-item validation errors and partial success.
    let mixed = mw_client.call_value(
        "assets.update_metadata",
        json!({
            "items": [
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"sha256": "x"}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"title": null}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"title": "x".repeat(257)}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"tags_add": ["a"], "tags_remove": ["a"]}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"summary": "合法的摘要"}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"summary": "过期"}},
                {"asset_id": uuid::Uuid::new_v4().to_string(), "expected_metadata_revision": 1, "patch": {"title": "x"}},
            ]
        }),
        None,
    )
    .expect("mixed batch");
    assert_eq!(mixed["status"], json!("partial"));
    assert_eq!(mixed["success_count"], json!(1));
    assert_eq!(mixed["failure_count"], json!(6));
    assert_eq!(
        mixed["items"][0]["error"]["details"]["field"],
        json!("sha256")
    );
    assert_eq!(
        mixed["items"][0]["error"]["details"]["reason"],
        json!("field_not_writable")
    );
    assert_eq!(
        mixed["items"][1]["error"]["details"]["reason"],
        json!("invalid_type")
    );
    assert_eq!(
        mixed["items"][2]["error"]["details"]["reason"],
        json!("too_long")
    );
    assert_eq!(
        mixed["items"][3]["error"]["details"]["reason"],
        json!("tag_conflict")
    );
    assert_eq!(mixed["items"][4]["ok"], json!(true));
    assert_eq!(mixed["items"][4]["metadata_revision"], json!(3));
    assert_eq!(mixed["items"][5]["error"]["code"], json!("stale_revision"));
    assert_eq!(
        mixed["items"][5]["error"]["details"]["current"]["metadata_revision"],
        json!(3)
    );
    assert!(mixed["items"][5]["error"]["details"]["current"]["metadata"].is_object());
    assert_eq!(mixed["items"][6]["error"]["code"], json!("not_found"));

    let stale_version = mw_client
        .call_value(
            "assets.update_metadata",
            json!({"items":[{
                "asset_id": seeded.asset_id,
                "expected_metadata_revision": 3,
                "expected_version": uuid::Uuid::new_v4().to_string(),
                "patch": {"notes": "version check"}
            }]}),
            None,
        )
        .expect("stale version batch");
    assert_eq!(
        stale_version["items"][0]["error"]["code"],
        json!("stale_version")
    );
    assert_eq!(
        stale_version["items"][0]["error"]["details"]["current"]["current_version_id"],
        json!(seeded.version_id)
    );
}

fn metadata_tier_trashed_and_old_version(
    admin: &mut ApiClient,
    mw_client: &mut ApiClient,
    fw_client: &mut ApiClient,
    seeded: &test_support::SeedAssetResult,
    second: &test_support::SeedAssetResult,
) {
    // Full tier and admin are allowed; trashed and purged assets are rejected.
    let full_ok = fw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 3,
                    expected_version: None,
                    patch: serde_json::from_value(json!({"notes": "OK"})).unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("full tier update");
    assert_eq!(
        full_ok.items[0].status,
        shiori_api::UpdateMetadataItemStatus::WouldUpdate
    );
    let admin_ok = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 3,
                    expected_version: None,
                    patch: serde_json::from_value(json!({"notes": "OK"})).unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("admin update");
    assert_eq!(
        admin_ok.items[0].status,
        shiori_api::UpdateMetadataItemStatus::WouldUpdate
    );

    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash second");
    let trashed_batch = mw_client
        .call_value(
            "assets.update_metadata",
            json!({"items":[{"asset_id": second.asset_id, "expected_metadata_revision": 1, "patch": {"title": "x"}}]}),
            None,
        )
        .expect("trashed batch returns per-item error");
    assert_eq!(
        trashed_batch["items"][0]["error"]["code"],
        json!("conflict")
    );
    assert_eq!(
        trashed_batch["items"][0]["error"]["details"]["reason"],
        json!("asset_not_active")
    );

    // Older selected version still returns current metadata.
    let old_version_view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: Some(seeded.version_id.clone()),
            }],
            include_suggestions: None,
        })
        .expect("old version get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(old_version_view.selected_version_id, seeded.version_id);
    assert_eq!(old_version_view.metadata_revision, 3);
}

// ---------------------------------------------------------------------------
// Lifecycle, retention and GC
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_retention_gc_and_orphan_cleanup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let second = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    assert_eq!(seeded.blob_sha256, second.blob_sha256);
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let fw = issue_session(&mut admin, "gc-fw", CapabilityTier::FullContentWrite);
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    // Dry-run trash reports planned purge_after without writing.
    let dry = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: Some(seeded.version_id.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("dry trash");
    assert!(dry.dry_run);
    assert_eq!(
        dry.items[0].status,
        shiori_api::LifecycleItemStatus::WouldTrash
    );
    assert!(!dry.items[0].applied);
    assert!(dry.items[0].changed);
    assert_eq!(
        dry.items[0].lifecycle.as_ref().unwrap().status,
        shiori_api::LifecycleState::Active
    );
    let planned_purge = dry.items[0].purge_after.clone().expect("planned purge");

    let trashed = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: Some(seeded.version_id.clone()),
                    placement: None,
                }],
            },
            Some("trash-key"),
        )
        .expect("trash");
    assert_eq!(trashed.status, shiori_api::BatchStatus::Succeeded);
    let item = &trashed.items[0];
    assert!(item.ok && item.applied && item.changed);
    assert_eq!(item.status, shiori_api::LifecycleItemStatus::Trashed);
    let lifecycle = item.lifecycle.as_ref().unwrap();
    assert_eq!(lifecycle.status, shiori_api::LifecycleState::Trashed);
    let trashed_at = lifecycle.trashed_at.clone().unwrap();
    let purge_after = lifecycle.purge_after.clone().unwrap();
    assert_eq!(Some(&planned_purge), item.purge_after.as_ref());
    assert_eq!(purge_after, planned_purge);
    assert_eq!(chrono_delta_seconds(&trashed_at, &purge_after), 604800);
    let replay = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: Some(seeded.version_id.clone()),
                    placement: None,
                }],
            },
            Some("trash-key"),
        )
        .expect("trash replay");
    assert_eq!(replay, trashed);

    // Trashing again is unchanged and preserves original timestamps.
    let again = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash again");
    assert_eq!(
        again.items[0].status,
        shiori_api::LifecycleItemStatus::Unchanged
    );
    assert!(!again.items[0].changed && !again.items[0].applied);
    assert_eq!(
        again.items[0]
            .lifecycle
            .as_ref()
            .unwrap()
            .purge_after
            .as_deref(),
        Some(purge_after.as_str())
    );

    // Assets.get exposes trashed lifecycle; metadata write rejects trashed.
    let view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(view.lifecycle.status, shiori_api::LifecycleState::Trashed);
    assert_eq!(
        view.lifecycle.purge_after.as_deref(),
        Some(purge_after.as_str())
    );
    let conflict = admin.call_value(
        "assets.update_metadata",
        json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "x"}}]}),
        None,
    );
    match conflict {
        Ok(value) => {
            let error = &value["items"][0]["error"];
            assert_eq!(error["code"], json!("conflict"));
            assert_eq!(error["details"]["reason"], json!("asset_not_active"));
        }
        Err(other) => panic!("unexpected error: {other:?}"),
    }

    // Dry-run restore reports current lifecycle and no purge_after.
    let dry_restore = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("dry restore");
    assert_eq!(
        dry_restore.items[0].status,
        shiori_api::LifecycleItemStatus::WouldRestore
    );
    assert_eq!(
        dry_restore.items[0].lifecycle.as_ref().unwrap().status,
        shiori_api::LifecycleState::Trashed
    );
    assert!(dry_restore.items[0].purge_after.is_none());

    let restored = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: Some(seeded.version_id.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore");
    assert_eq!(
        restored.items[0].status,
        shiori_api::LifecycleItemStatus::Restored
    );
    assert!(restored.items[0].applied && restored.items[0].changed);
    assert_eq!(
        restored.items[0].lifecycle.as_ref().unwrap().status,
        shiori_api::LifecycleState::Active
    );
    let restored_again = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore again");
    assert_eq!(
        restored_again.items[0].status,
        shiori_api::LifecycleItemStatus::Unchanged
    );

    // Stale expected_version in a batch is per-item and does not block others.
    let partial = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    shiori_api::LifecycleItemRequest {
                        asset_id: seeded.asset_id.clone(),
                        expected_version: Some(uuid::Uuid::new_v4().to_string()),
                        placement: None,
                    },
                    shiori_api::LifecycleItemRequest {
                        asset_id: second.asset_id.clone(),
                        expected_version: Some(second.version_id.clone()),
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("partial trash");
    assert_eq!(partial.status, shiori_api::BatchStatus::Partial);
    assert_eq!(partial.success_count, 1);
    assert_eq!(partial.failure_count, 1);
    assert_eq!(
        partial.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleVersion
    );
    assert_eq!(
        partial.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("current")
            .unwrap()["current_version_id"],
        json!(seeded.version_id)
    );

    // Both assets still share their blob; trashing/purging one must not remove it.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z' WHERE asset_id IN (?1, ?2)",
            [&seeded.asset_id, &second.asset_id],
        )
        .unwrap();
    }
    let gc_first = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            Some("gc-shared"),
        )
        .expect("gc shared");
    assert!(gc_first.removed_blobs >= 1);
    // The shared blob is still referenced by the active asset until it is purged.
    // Both assets were trashed and set expired above, so both purge now and the
    // unreferenced blob is collected.
    assert_eq!(
        gc_first.removed_blob_hashes,
        vec![seeded.blob_sha256.clone()]
    );
    assert!(!blob_path(&library, &seeded.blob_sha256).exists());
    // Replaying GC with the same key returns the original counts.
    let gc_replay = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            Some("gc-shared"),
        )
        .expect("gc replay");
    assert_eq!(gc_replay, gc_first);

    // Purged assets are not found for get or content.read.
    for (id, version) in [
        (&seeded.asset_id, &seeded.version_id),
        (&second.asset_id, &second.version_id),
    ] {
        let get = admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: id.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .unwrap();
        assert_eq!(
            get.items[0].error.as_ref().unwrap().code,
            ErrorCode::NotFound
        );
        let read = expect_api_error(admin.content_read(&ContentReadParams {
            ordinal: None,
            asset_id: id.clone(),
            version_id: Some(version.clone()),
            file_role: None,
            offset: None,
            max_bytes: None,
        }));
        assert_eq!(read.code, ErrorCode::NotFound);
    }

    // Orphan blobs and stale tmp files respect min_age and protection rules.
    let orphan_hash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let orphan_path = blob_path(&library, orphan_hash);
    fs::create_dir_all(orphan_path.parent().unwrap()).unwrap();
    fs::write(&orphan_path, b"orphan").unwrap();
    let tmp_residue = library.join("tmp").join("stale-residue.tmp");
    fs::write(&tmp_residue, b"residue").unwrap();
    let gc_keep_young = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(3600),
            },
            None,
        )
        .expect("gc young");
    assert_eq!(gc_keep_young.removed_blobs, 0);
    assert!(orphan_path.exists());
    assert!(tmp_residue.exists());
    let gc_clean = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc clean");
    assert_eq!(gc_clean.removed_blobs, 1);
    assert_eq!(gc_clean.removed_blob_hashes, vec![orphan_hash.to_string()]);
    assert_eq!(gc_clean.removed_tmp_files, 1);
    assert!(!orphan_path.exists());
    assert!(!tmp_residue.exists());

    // Capability checks for lifecycle commands.
    let ro = issue_session(&mut admin, "gc-ro", CapabilityTier::ReadOnly);
    let mut ro_client = ApiClient::connect_data(&runtime, &ro.token).unwrap();
    let denied = expect_api_error(ro_client.call_value(
        "assets.trash",
        json!({"items":[{"asset_id": seeded.asset_id}]}),
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);

    stop_core(proc);
}
