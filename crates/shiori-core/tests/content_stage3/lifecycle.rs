use super::support::*;
use super::*;

#[test]
fn move_assets_placement_uniqueness_conflicts_and_events() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let first = import_static(
        &mut admin,
        &root_id,
        MetadataFields {
            title: Some("first-move".to_string()),
            ..MetadataFields::default()
        },
    );
    let second = import_single_via_root(&mut admin, &root_id, SampleCode::A.relative_path());

    // Dry run move.
    let dry = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: Some(true),
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    expected_placement: Some(Placement {
                        path: "/".to_string(),
                    }),
                    placement: Placement {
                        path: "/characters/hero".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move dry");
    assert_eq!(dry.status, BatchStatus::Succeeded);
    assert_eq!(dry.items[0].status, MoveAssetItemStatus::WouldMove);
    assert!(dry.items[0].changed);
    assert!(!dry.items[0].applied);
    assert_eq!(
        dry.items[0].placement.as_ref().unwrap().path,
        "/characters/hero"
    );
    assert_eq!(get_asset(&mut admin, &first.asset_id).placement.path, "/");

    // Pause index so the move outbox entry stays queued for inspection.
    admin
        .admin_maintenance_pause_index(None)
        .expect("pause index for move");
    // Formal move keeps metadata revision and version unchanged.
    let before = get_asset(&mut admin, &first.asset_id);
    let moved = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: Some(first.version_id.clone()),
                    expected_placement: Some(Placement {
                        path: "/".to_string(),
                    }),
                    placement: Placement {
                        path: "/characters/hero".to_string(),
                    },
                }],
            },
            Some("move-1"),
        )
        .expect("move");
    assert_eq!(moved.items[0].status, MoveAssetItemStatus::Moved);
    assert!(moved.items[0].applied);
    let after = get_asset(&mut admin, &first.asset_id);
    assert_eq!(after.placement.path, "/characters/hero");
    assert_eq!(after.metadata_revision, before.metadata_revision);
    assert_eq!(after.current_version_id, first.version_id);
    {
        let db = open_db(&workspace.library);
        let kinds: Vec<String> = {
            let mut statement = db
                .prepare(
                    "SELECT kind FROM outbox
                     WHERE acknowledged_at IS NULL AND payload_json LIKE ?1 ORDER BY id ASC",
                )
                .unwrap();
            statement
                .query_map(rusqlite::params![format!("%{}%", first.asset_id)], |row| {
                    row.get(0)
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<String>>>()
                .unwrap()
        };
        assert!(kinds.contains(&"derived.metadata_stats".to_string()));
    }
    admin
        .admin_maintenance_resume_index(None)
        .expect("resume index after move");
    // Event and audit detail include placements.
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("events");
    let moved_event = events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.moved"
                && event.data.get("asset_id").and_then(Value::as_str) == Some(&first.asset_id)
        })
        .expect("asset.moved event");
    assert_eq!(
        moved_event.data["placement"]["path"],
        json!("/characters/hero")
    );
    assert_eq!(moved_event.data["previous_placement"]["path"], json!("/"));
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(first.asset_id.clone()),
            command: Some("assets.move".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(audit.events.len(), 1);
    assert_eq!(
        audit.events[0].detail["placement"]["path"],
        json!("/characters/hero")
    );

    // Implicit nested path allowed; moving another asset to an occupied path conflicts.
    let nested = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/characters/hero/idle".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("nested move");
    assert_eq!(nested.items[0].status, MoveAssetItemStatus::Moved);
    let conflict = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: Some(true),
                items: vec![MoveAssetItem {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/characters/hero".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("conflict move");
    assert_eq!(conflict.items[0].status, MoveAssetItemStatus::Failed);
    let error = conflict.items[0].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        error
            .details
            .get("current_asset_id")
            .and_then(Value::as_str),
        Some(first.asset_id.as_str())
    );

    // Root is shared; both can move to root.
    let root_move = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![
                    MoveAssetItem {
                        asset_id: first.asset_id.clone(),
                        expected_version: None,
                        expected_placement: None,
                        placement: Placement {
                            path: "/".to_string(),
                        },
                    },
                    MoveAssetItem {
                        asset_id: second.asset_id.clone(),
                        expected_version: None,
                        expected_placement: None,
                        placement: Placement {
                            path: "/".to_string(),
                        },
                    },
                ],
            },
            None,
        )
        .expect("root move");
    assert_eq!(root_move.status, BatchStatus::Succeeded);
    assert!(
        root_move
            .items
            .iter()
            .all(|item| item.status == MoveAssetItemStatus::Moved)
    );
    assert_eq!(get_asset(&mut admin, &first.asset_id).placement.path, "/");
    assert_eq!(get_asset(&mut admin, &second.asset_id).placement.path, "/");

    // Unchanged move.
    let unchanged = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("unchanged move");
    assert_eq!(unchanged.items[0].status, MoveAssetItemStatus::Unchanged);
    assert!(!unchanged.items[0].changed);

    // expected_placement mismatch, stale version, invalid path, trashed, purged.
    let move_to_new = MoveAssetItem {
        asset_id: first.asset_id.clone(),
        expected_version: None,
        expected_placement: Some(Placement {
            path: "/not-current".to_string(),
        }),
        placement: Placement {
            path: "/new-place".to_string(),
        },
    };
    let expected_changed = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![move_to_new.clone()],
            },
            None,
        )
        .expect("expected placement");
    let err = expected_changed.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("placement_changed")
    );
    assert_eq!(err.details["current"]["placement"]["path"], json!("/"));

    let stale = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: Some("00000000-0000-0000-0000-000000000000".to_string()),
                    expected_placement: None,
                    placement: Placement {
                        path: "/stale".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("stale");
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleVersion
    );

    let invalid_path = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/trailing/".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("invalid path");
    let err = invalid_path.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("invalid_placement_path")
    );

    // Trashed asset cannot move.
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let trashed = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/x".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("trashed move");
    assert_eq!(
        trashed.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("asset_not_active")
    );

    // Purged asset returns not_found with asset_purged.
    admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge");
    let purged = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/x".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("purged move");
    let err = purged.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("asset_purged")
    );
    workspace.stop_core();
}

// ---------------------------------------------------------------------------
// Lifecycle with paused index, restore placement and purge markers
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_restore_with_index_paused_placement_conflict_and_purge_markers() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);
    // Unique PNGs give deterministic search terms and independent blobs.
    let mut png_a = empty_rgba(32, 32);
    fill_rect(&mut png_a, 32, 4, 4, 24, 24, [10, 20, 30, 255]);
    write_png(&workspace.samples_root, "life/a.png", 32, 32, &png_a);
    let mut png_b = empty_rgba(32, 32);
    fill_rect(&mut png_b, 32, 4, 4, 24, 24, [200, 20, 30, 255]);
    write_png(&workspace.samples_root, "life/b.png", 32, 32, &png_b);

    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![
                    ImportManifestItem {
                        source: "life/a.png".to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some("paused-index-alpha".to_string()),
                            ..MetadataFields::default()
                        }),
                        placement: None,
                        frame_structure: Some(single_spec()),
                    },
                    ImportManifestItem {
                        source: "life/b.png".to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some("paused-index-beta".to_string()),
                            ..MetadataFields::default()
                        }),
                        placement: None,
                        frame_structure: Some(single_spec()),
                    },
                ],
                None,
            ),
            None,
        )
        .expect("plan");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(&mut admin, &commit.job_id);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("{other:?}"),
    };
    let asset_a = result.items[0].asset_id.clone().unwrap();
    let asset_b = result.items[1].asset_id.clone().unwrap();

    // Warm the on-demand preview cache before pausing derived processing.
    let warm_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_a.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("warm preview");
    admin
        .previews_read(&PreviewReadParams {
            preview_id: warm_preview.preview_id,
            max_size: None,
        })
        .expect("warm preview read");
    // Pause index/outbox consumption; search visibility still follows authority.
    admin
        .admin_maintenance_pause_index(Some("pause-index"))
        .expect("pause index");
    assert!(search_asset_ids(&mut admin, "paused-index-alpha").contains(&asset_a));
    let trash = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    assert_eq!(trash.items[0].status, LifecycleItemStatus::Trashed);
    assert!(
        trash.items[0]
            .lifecycle
            .as_ref()
            .unwrap()
            .trashed_at
            .is_some()
    );
    assert!(!search_asset_ids(&mut admin, "paused-index-alpha").contains(&asset_a));
    // Trashed previews remain readable.
    let preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_a.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("trashed preview");
    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id,
            max_size: None,
        })
        .expect("read trashed preview");
    assert_eq!(read.mime, "image/png");
    // Trash outbox entry stays queued while index is paused.
    let outbox_kinds = |asset_id: &str| -> Vec<String> {
        let db = open_db(&workspace.library);
        let mut statement = db
            .prepare(
                "SELECT kind FROM outbox WHERE acknowledged_at IS NULL AND payload_json LIKE ?1
                 ORDER BY id ASC",
            )
            .unwrap();
        statement
            .query_map(rusqlite::params![format!("%{asset_id}%")], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap()
    };
    assert!(outbox_kinds(&asset_a).contains(&"derived.lifecycle_stats".to_string()));

    // Restore clears trash timestamps and schedules metadata/version/preview refresh.
    let restore = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore");
    assert_eq!(restore.items[0].status, LifecycleItemStatus::Restored);
    assert_eq!(restore.items[0].placement.as_ref().unwrap().path, "/");
    let restored = get_asset(&mut admin, &asset_a);
    assert_eq!(restored.lifecycle.status, LifecycleState::Active);
    assert!(restored.lifecycle.trashed_at.is_none());
    assert!(restored.lifecycle.purge_after.is_none());
    assert!(search_asset_ids(&mut admin, "paused-index-alpha").contains(&asset_a));
    let kinds = outbox_kinds(&asset_a);
    assert!(kinds.contains(&"derived.metadata_stats".to_string()));
    assert!(kinds.contains(&"derived.version_stats".to_string()));
    assert!(kinds.contains(&"derived.preview".to_string()));
    admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");

    // Restore placement conflict and explicit override placement.
    admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/p1".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move a /p1");
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash a again");
    admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: asset_b.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/p1".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move b to /p1");
    let conflict = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore conflict");
    assert_eq!(conflict.status, BatchStatus::Failed);
    let err = conflict.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        err.details.get("current_asset_id").and_then(Value::as_str),
        Some(asset_b.as_str())
    );
    assert_eq!(
        get_asset(&mut admin, &asset_a).lifecycle.status,
        LifecycleState::Trashed
    );
    let override_restore = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: Some(Placement {
                        path: "/p2".to_string(),
                    }),
                }],
            },
            None,
        )
        .expect("restore override");
    assert_eq!(
        override_restore.items[0].status,
        LifecycleItemStatus::Restored
    );
    assert_eq!(
        override_restore.items[0].placement.as_ref().unwrap().path,
        "/p2"
    );
    assert_eq!(get_asset(&mut admin, &asset_a).placement.path, "/p2");
    assert_eq!(get_asset(&mut admin, &asset_b).placement.path, "/p1");

    // Trash must reject a placement field per item.
    let trash_with_placement = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: Some(Placement {
                        path: "/x".to_string(),
                    }),
                }],
            },
            None,
        )
        .expect("trash placement");
    let err = trash_with_placement.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("field_not_allowed")
    );

    // Purge via admin retention; subsequent operations report asset_purged.
    admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge a");
    let get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get purged");
    assert!(!get.items[0].ok);
    assert_eq!(
        get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let purged_restore = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore purged");
    let err = purged_restore.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("asset_purged")
    );
    let purged_trash = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash purged");
    assert_eq!(
        purged_trash.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("asset_purged")
    );
    let purged_preview = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_a.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(purged_preview.code, ErrorCode::NotFound);
    workspace.stop_core();
}

// ---------------------------------------------------------------------------
// Retention policy, controlled clock and early purge
// ---------------------------------------------------------------------------
