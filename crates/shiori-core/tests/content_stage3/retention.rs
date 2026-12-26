use super::support::*;
use super::*;
struct RetentionFixture {
    shared_a: ImportedAsset,
    shared_b: ImportedAsset,
    adjust: ImportedAsset,
    early: ImportedAsset,
    worker: ImportedAsset,
    shared_blob_sha: String,
    adjust_blob_sha: String,
    early_blob_sha: String,
    worker_blob_sha: String,
}

fn retention_setup(workspace: &mut Workspace) -> (RetentionFixture, ApiClient) {
    let day1 = "2026-01-01T00:00:00Z";
    for (name, seed) in [("shared", 1u32), ("adjust", 2), ("early", 3), ("worker", 4)] {
        let mut rgba = empty_rgba(24, 24);
        fill_rect(&mut rgba, 24, 2, 2, 20, 20, [seed as u8 * 40, 60, 90, 255]);
        let path = format!("ret/{name}.png");
        write_png(&workspace.samples_root, &path, 24, 24, &rgba);
    }
    let env_day1 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", day1),
    ];
    let mut admin = workspace.start_core_env(&env_day1);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let shared_a = import_single_via_root(&mut admin, &root_id, "ret/shared.png");
    let shared_b = import_single_via_root(&mut admin, &root_id, "ret/shared.png");
    let adjust = import_single_via_root(&mut admin, &root_id, "ret/adjust.png");
    let early = import_single_via_root(&mut admin, &root_id, "ret/early.png");
    let worker = import_single_via_root(&mut admin, &root_id, "ret/worker.png");
    let shared_asset = get_asset(&mut admin, &shared_a.asset_id);
    let shared_blob_sha = shared_asset.version.file_refs[0].blob_sha256.clone();
    let adjust_asset = get_asset(&mut admin, &adjust.asset_id);
    let adjust_blob_sha = adjust_asset.version.file_refs[0].blob_sha256.clone();
    let early_asset = get_asset(&mut admin, &early.asset_id);
    let early_blob_sha = early_asset.version.file_refs[0].blob_sha256.clone();
    let worker_asset = get_asset(&mut admin, &worker.asset_id);
    let worker_blob_sha = worker_asset.version.file_refs[0].blob_sha256.clone();
    assert_eq!(
        shared_blob_sha,
        get_asset(&mut admin, &shared_b.asset_id).version.file_refs[0].blob_sha256
    );
    let blob_path = blob_path_for(&workspace.library, &shared_blob_sha);
    assert!(blob_path.exists());

    // Collect shares the same blob with shared_a; membership disappears on purge.
    let collection = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "retention-col".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("create collection");
    let collection_id = collection.operations[0].collection_id.clone().unwrap();
    admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![shared_a.asset_id.clone()],
                }],
            },
            None,
        )
        .expect("add member");
    let listed = admin
        .collections_list(&CollectionsListParams::default())
        .expect("list collections");
    assert_eq!(listed.collections[0].member_count, 1);

    // Default policy.
    let default_policy = admin.admin_retention_get().expect("retention get");
    assert_eq!(default_policy.trash_retention_seconds, 604800);
    assert!(default_policy.updated_at.is_none());
    let invalid = expect_api_error(admin.admin_retention_set(
        &SetRetentionPolicyParams {
            trash_retention_seconds: 31_536_001,
        },
        None,
    ));
    assert_eq!(invalid.code, ErrorCode::InvalidRequest);
    assert_eq!(
        invalid.details.get("field").and_then(Value::as_str),
        Some("trash_retention_seconds")
    );
    assert_eq!(
        invalid.details.get("reason").and_then(Value::as_str),
        Some("out_of_range")
    );

    // Trash shared A/B, adjust and worker.
    let trashed = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: shared_a.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: shared_b.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: adjust.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: worker.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash batch");
    assert_eq!(trashed.status, BatchStatus::Succeeded);
    for item in &trashed.items {
        assert_eq!(item.status, LifecycleItemStatus::Trashed);
        assert_eq!(
            item.lifecycle.as_ref().unwrap().purge_after.as_deref(),
            Some("2026-01-08T00:00:00Z")
        );
    }

    (
        RetentionFixture {
            shared_a,
            shared_b,
            adjust,
            early,
            worker,
            shared_blob_sha,
            adjust_blob_sha,
            early_blob_sha,
            worker_blob_sha,
        },
        admin,
    )
}

fn retention_purge_and_policy_day1(
    admin: &mut ApiClient,
    library: &Path,
    fixture: &RetentionFixture,
) {
    let blob_path = blob_path_for(library, &fixture.shared_blob_sha);
    let shared_a = &fixture.shared_a;
    let shared_b = &fixture.shared_b;
    let adjust = &fixture.adjust;
    let early = &fixture.early;
    let worker = &fixture.worker;
    // Dry-run early purge reports planned status and changes nothing.
    let early_dry = admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: Some(true),
                items: vec![
                    PurgeRetentionItem {
                        asset_id: shared_a.asset_id.clone(),
                        expected_version: None,
                    },
                    PurgeRetentionItem {
                        asset_id: early.asset_id.clone(),
                        expected_version: None,
                    },
                ],
            },
            None,
        )
        .expect("early dry");
    assert_eq!(early_dry.status, BatchStatus::Succeeded);
    assert_eq!(early_dry.items[0].status, PurgeItemStatus::WouldPurge);
    assert!(early_dry.items[0].changed);
    assert!(!early_dry.items[0].applied);
    assert_eq!(
        early_dry.items[0].lifecycle.as_ref().unwrap().status,
        LifecycleState::Trashed
    );
    assert_eq!(
        early_dry.items[1].lifecycle.as_ref().unwrap().status,
        LifecycleState::Active
    );
    assert!(blob_path.exists());

    // Formal purge of shared A: blob stays because shared B is still a valid reference.
    let purge_a = admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: shared_a.asset_id.clone(),
                    expected_version: None,
                }],
            },
            Some("purge-a"),
        )
        .expect("purge a");
    assert_eq!(purge_a.items[0].status, PurgeItemStatus::Purged);
    assert_eq!(
        purge_a.items[0].lifecycle.as_ref().unwrap().status,
        LifecycleState::Purged
    );
    assert!(
        blob_path.exists(),
        "shared blob must stay while shared B references it"
    );
    let collections = admin
        .collections_list(&CollectionsListParams::default())
        .expect("collections after purge");
    assert_eq!(collections.collections[0].member_count, 0);
    let purge_audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(shared_a.asset_id.clone()),
            command: Some("admin.retention.purge".to_string()),
            ..AuditReadParams::default()
        })
        .expect("purge audit");
    assert_eq!(purge_audit.events.len(), 1);
    assert_eq!(
        purge_audit.events[0].detail["previous_lifecycle"],
        json!("trashed")
    );
    assert_eq!(
        purge_audit.events[0].detail["purge_after"],
        json!("2026-01-08T00:00:00Z")
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("events");
    let purge_event = events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.purged"
                && event.data.get("asset_id").and_then(Value::as_str)
                    == Some(shared_a.asset_id.as_str())
        })
        .expect("asset.purged event");
    assert_eq!(purge_event.data["reason"], json!("admin_purge"));
    assert_eq!(purge_event.data["actor"]["adapter"], json!("admin"));
    assert_eq!(
        purge_event.data["actor"]["principal_id"],
        json!("local-admin")
    );
    assert!(purge_event.data.get("token").is_none());

    // Purge shared B; now the shared blob is collected.
    admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: shared_b.asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge b");
    assert!(
        !blob_path.exists(),
        "last reference purge must collect shared blob"
    );

    // Early purge of an active asset.
    let purge_early = admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: early.asset_id.clone(),
                    expected_version: Some(early.version_id.clone()),
                }],
            },
            None,
        )
        .expect("purge active");
    assert_eq!(purge_early.items[0].status, PurgeItemStatus::Purged);
    assert!(!blob_path_for(library, &fixture.early_blob_sha).exists());
    let early_audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(early.asset_id.clone()),
            command: Some("admin.retention.purge".to_string()),
            ..AuditReadParams::default()
        })
        .expect("early audit");
    assert_eq!(
        early_audit.events[0].detail["previous_lifecycle"],
        json!("active")
    );

    // Retention set shortens/lengthens deadlines and audits actual changes only.
    let set_short = admin
        .admin_retention_set(
            &SetRetentionPolicyParams {
                trash_retention_seconds: 86_400,
            },
            Some("retention-short"),
        )
        .expect("set short");
    assert_eq!(set_short.trash_retention_seconds, 86_400);
    let updated_at = set_short.updated_at.clone().expect("updated_at");
    let adjust_after_short = get_asset(admin, &adjust.asset_id);
    assert_eq!(
        adjust_after_short.lifecycle.purge_after.as_deref(),
        Some("2026-01-02T00:00:00Z")
    );
    let worker_after_short = get_asset(admin, &worker.asset_id);
    assert_eq!(
        worker_after_short.lifecycle.purge_after.as_deref(),
        Some("2026-01-02T00:00:00Z")
    );
    // Same value is idempotent: no audit and no updated_at change.
    let set_same = admin
        .admin_retention_set(
            &SetRetentionPolicyParams {
                trash_retention_seconds: 86_400,
            },
            None,
        )
        .expect("set same");
    assert_eq!(set_same.updated_at.as_deref(), Some(updated_at.as_str()));
    let set_long = admin
        .admin_retention_set(
            &SetRetentionPolicyParams {
                trash_retention_seconds: 20 * 86_400,
            },
            None,
        )
        .expect("set long");
    assert_eq!(set_long.trash_retention_seconds, 20 * 86_400);
    assert_eq!(
        get_asset(admin, &adjust.asset_id)
            .lifecycle
            .purge_after
            .as_deref(),
        Some("2026-01-21T00:00:00Z")
    );
    let set_back = admin
        .admin_retention_set(
            &SetRetentionPolicyParams {
                trash_retention_seconds: 604_800,
            },
            None,
        )
        .expect("set back");
    assert_eq!(set_back.trash_retention_seconds, 604_800);
    assert_eq!(
        get_asset(admin, &adjust.asset_id)
            .lifecycle
            .purge_after
            .as_deref(),
        Some("2026-01-08T00:00:00Z")
    );
    let set_audits = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.retention.set".to_string()),
            result: Some(AuditOutcome::Ok),
            limit: Some(100),
            ..AuditReadParams::default()
        })
        .expect("set audits");
    assert_eq!(set_audits.events.len(), 3);
    assert_eq!(set_audits.events[0].detail["previous"], json!(604800));
    assert_eq!(set_audits.events[0].detail["new"], json!(86400));
    assert_eq!(set_audits.events[0].detail["updated_assets"], json!(2));
}

fn retention_day6_and_day7_worker_clock(workspace: &mut Workspace, fixture: &RetentionFixture) {
    let day6 = "2026-01-07T00:00:00Z";
    let day7 = "2026-01-08T00:00:00Z";
    let adjust = &fixture.adjust;
    let worker = &fixture.worker;
    let adjust_blob_sha = fixture.adjust_blob_sha.clone();
    let worker_blob_sha = fixture.worker_blob_sha.clone();
    // Day 6 (2026-01-07): still retained.
    let env_day6 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", day6),
    ];
    let mut admin = workspace.start_core_env(&env_day6);
    admin
        .admin_maintenance_gc(&GcParams::default(), None)
        .expect("gc day6");
    let adjust_day6 = asset_get_item(&mut admin, &adjust.asset_id);
    assert!(adjust_day6.ok, "day 6 asset must be retained");
    assert_eq!(
        adjust_day6.asset.unwrap().lifecycle.status,
        LifecycleState::Trashed
    );
    assert!(blob_path_for(&workspace.library, &adjust_blob_sha).exists());
    workspace.stop_core();

    // Exact day 7: restart and let the worker retention task purge, then GC.
    let env_day7 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", day7),
    ];
    let mut admin = workspace.start_core_env(&env_day7);
    wait_until("worker expiry purge", || {
        let a = asset_get_item(&mut admin, &adjust.asset_id);
        let w = asset_get_item(&mut admin, &worker.asset_id);
        !a.ok && !w.ok
    });
    wait_until("worker auto gc", || {
        !blob_path_for(&workspace.library, &adjust_blob_sha).exists()
            && !blob_path_for(&workspace.library, &worker_blob_sha).exists()
    });
    workspace.stop_core();
}

#[test]
fn retention_clock_expiry_shared_blob_worker_and_admin_controls() {
    let mut workspace = make_workspace();
    let (fixture, mut admin) = retention_setup(&mut workspace);
    retention_purge_and_policy_day1(&mut admin, &workspace.library, &fixture);
    retention_day6_and_day7_worker_clock(&mut workspace, &fixture);
    workspace.stop_core();
}
