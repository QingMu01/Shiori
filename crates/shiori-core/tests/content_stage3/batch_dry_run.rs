use super::support::*;
use super::*;

fn version_of(admin: &mut ApiClient, asset_id: &str) -> String {
    get_asset(admin, asset_id).current_version_id
}

fn import_six_batch_assets(
    admin: &mut ApiClient,
    samples_root: &Path,
) -> (String, String, String, String, String, String) {
    let root_id = add_root(admin, samples_root);
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                (0..6)
                    .map(|_| manifest_item(SampleCode::D.relative_path(), None, single_spec()))
                    .collect(),
                None,
            ),
            None,
        )
        .expect("plan assets");
    assert_eq!(plan.status, BatchStatus::Succeeded);
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit assets");
    let job = wait_job(admin, &commit.job_id);
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    let ids: Vec<String> = result
        .items
        .iter()
        .map(|item| item.asset_id.clone().unwrap())
        .collect();
    let (a, b, c, d, e, f) = (
        ids[0].clone(),
        ids[1].clone(),
        ids[2].clone(),
        ids[3].clone(),
        ids[4].clone(),
        ids[5].clone(),
    );
    (a, b, c, d, e, f)
}

fn batch_move_same_path_conflict(admin: &mut ApiClient, a: &str, b: &str) {
    let a = a.to_string();
    let b = b.to_string();
    // Two assets moved to the same empty path: dry run and formal agree.
    let same_path_items = vec![
        MoveAssetItem {
            asset_id: a.clone(),
            expected_version: Some(version_of(admin, &a)),
            expected_placement: Some(Placement {
                path: "/".to_string(),
            }),
            placement: Placement {
                path: "/fx/same".to_string(),
            },
        },
        MoveAssetItem {
            asset_id: b.clone(),
            expected_version: Some(version_of(admin, &b)),
            expected_placement: Some(Placement {
                path: "/".to_string(),
            }),
            placement: Placement {
                path: "/fx/same".to_string(),
            },
        },
    ];
    let move_dry = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: Some(true),
                items: same_path_items.clone(),
            },
            None,
        )
        .expect("move dry");
    assert_eq!((move_dry.success_count, move_dry.failure_count), (1, 1));
    assert_eq!(move_dry.items[0].status, MoveAssetItemStatus::WouldMove);
    let error = move_dry.items[1].error.as_ref().expect("second conflict");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(get_asset(admin, &a).placement.path, "/");
    assert_eq!(get_asset(admin, &b).placement.path, "/");
    let move_formal = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: same_path_items,
            },
            None,
        )
        .expect("move formal");
    assert_eq!(
        (move_formal.success_count, move_formal.failure_count),
        (1, 1)
    );
    assert_eq!(move_formal.items[0].status, MoveAssetItemStatus::Moved);
    assert_eq!(
        move_formal.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(get_asset(admin, &a).placement.path, "/fx/same");
    assert_eq!(get_asset(admin, &b).placement.path, "/");
}

fn batch_restore_same_path_conflict(admin: &mut ApiClient, c: &str, d: &str) {
    let c = c.to_string();
    let d = d.to_string();
    // Two assets trashed then restored to the same empty path.
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: c.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: d.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash c and d");
    let restore_items = vec![
        LifecycleItemRequest {
            asset_id: c.clone(),
            expected_version: None,
            placement: Some(Placement {
                path: "/fx/restored".to_string(),
            }),
        },
        LifecycleItemRequest {
            asset_id: d.clone(),
            expected_version: None,
            placement: Some(Placement {
                path: "/fx/restored".to_string(),
            }),
        },
    ];
    let restore_dry = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(true),
                items: restore_items.clone(),
            },
            None,
        )
        .expect("restore dry");
    assert_eq!(
        (restore_dry.success_count, restore_dry.failure_count),
        (1, 1)
    );
    assert_eq!(
        restore_dry.items[0].status,
        LifecycleItemStatus::WouldRestore
    );
    assert_eq!(
        restore_dry.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        get_asset(admin, &c).lifecycle.status,
        LifecycleState::Trashed
    );
    assert_eq!(
        get_asset(admin, &d).lifecycle.status,
        LifecycleState::Trashed
    );
    let restore_formal = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: restore_items,
            },
            None,
        )
        .expect("restore formal");
    assert_eq!(
        (restore_formal.success_count, restore_formal.failure_count),
        (1, 1)
    );
    assert_eq!(
        restore_formal.items[0].status,
        LifecycleItemStatus::Restored
    );
    assert_eq!(
        restore_formal.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        get_asset(admin, &c).lifecycle.status,
        LifecycleState::Active
    );
    assert_eq!(get_asset(admin, &c).placement.path, "/fx/restored");
    assert_eq!(
        get_asset(admin, &d).lifecycle.status,
        LifecycleState::Trashed
    );
}

fn batch_move_and_restore_occupancy(admin: &mut ApiClient, e: &str, f: &str) {
    let e = e.to_string();
    let f = f.to_string();
    // Non-conflicting move batch matches formal; restoring to an original path
    // now occupied by the first restored item conflicts in dry run too.
    let distinct_moves = vec![
        MoveAssetItem {
            asset_id: e.clone(),
            expected_version: Some(version_of(admin, &e)),
            expected_placement: Some(Placement {
                path: "/".to_string(),
            }),
            placement: Placement {
                path: "/fx/orig-e".to_string(),
            },
        },
        MoveAssetItem {
            asset_id: f.clone(),
            expected_version: Some(version_of(admin, &f)),
            expected_placement: Some(Placement {
                path: "/".to_string(),
            }),
            placement: Placement {
                path: "/fx/orig-f".to_string(),
            },
        },
    ];
    let distinct_dry = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: Some(true),
                items: distinct_moves.clone(),
            },
            None,
        )
        .expect("distinct move dry");
    assert_eq!(
        (distinct_dry.success_count, distinct_dry.failure_count),
        (2, 0)
    );
    assert!(
        distinct_dry
            .items
            .iter()
            .all(|item| item.status == MoveAssetItemStatus::WouldMove)
    );
    let distinct_formal = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: distinct_moves,
            },
            None,
        )
        .expect("distinct move formal");
    assert_eq!(
        (distinct_formal.success_count, distinct_formal.failure_count),
        (2, 0)
    );
    assert!(
        distinct_formal
            .items
            .iter()
            .all(|item| item.status == MoveAssetItemStatus::Moved)
    );
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: e.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: f.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash e and f");
    let occupancy_items = vec![
        LifecycleItemRequest {
            asset_id: e.clone(),
            expected_version: None,
            placement: Some(Placement {
                path: "/fx/orig-f".to_string(),
            }),
        },
        LifecycleItemRequest {
            asset_id: f.clone(),
            expected_version: None,
            placement: None,
        },
    ];
    let occupancy_dry = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(true),
                items: occupancy_items.clone(),
            },
            None,
        )
        .expect("occupancy restore dry");
    assert_eq!(
        (occupancy_dry.success_count, occupancy_dry.failure_count),
        (1, 1)
    );
    assert_eq!(
        occupancy_dry.items[0].status,
        LifecycleItemStatus::WouldRestore
    );
    assert_eq!(
        occupancy_dry.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
    let occupancy_formal = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: occupancy_items,
            },
            None,
        )
        .expect("occupancy restore formal");
    assert_eq!(
        (
            occupancy_formal.success_count,
            occupancy_formal.failure_count
        ),
        (1, 1)
    );
    assert_eq!(
        occupancy_formal.items[0].status,
        LifecycleItemStatus::Restored
    );
    assert_eq!(
        occupancy_formal.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
}

fn batch_metadata_sequential_conflict(admin: &mut ApiClient, a: &str) {
    let a = a.to_string();
    // Same asset, same expected revision twice: the second dry-run item sees
    // the first item's simulated revision and conflicts like the formal run.
    let a_view = get_asset(admin, &a);
    let metadata_items = vec![
        UpdateMetadataItem {
            asset_id: a.clone(),
            expected_metadata_revision: a_view.metadata_revision,
            expected_version: Some(a_view.current_version_id.clone()),
            mode: None,
            patch: MetadataPatch {
                title: Some("预演标题".to_string()),
                ..MetadataPatch::default()
            },
        },
        UpdateMetadataItem {
            asset_id: a.clone(),
            expected_metadata_revision: a_view.metadata_revision,
            expected_version: Some(a_view.current_version_id.clone()),
            mode: None,
            patch: MetadataPatch {
                tags_add: Some(vec!["火花".to_string()]),
                ..MetadataPatch::default()
            },
        },
    ];
    let meta_dry = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                atomic: None,
                items: metadata_items.clone(),
            },
            None,
        )
        .expect("metadata dry");
    assert_eq!((meta_dry.success_count, meta_dry.failure_count), (1, 1));
    assert_eq!(
        meta_dry.items[0].status,
        UpdateMetadataItemStatus::WouldUpdate
    );
    assert_eq!(meta_dry.items[0].changed_fields, vec!["title"]);
    let stale = meta_dry.items[1].error.as_ref().expect("stale second item");
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(
        stale.details["current"]["metadata_revision"],
        json!(a_view.metadata_revision + 1)
    );
    assert_eq!(
        stale.details["current"]["metadata"]["fields"]["title"],
        json!("预演标题")
    );
    let unchanged = get_asset(admin, &a);
    assert_eq!(unchanged.metadata_revision, a_view.metadata_revision);
    assert_ne!(unchanged.metadata.fields.title.as_deref(), Some("预演标题"));
    let meta_formal = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: metadata_items,
            },
            None,
        )
        .expect("metadata formal");
    assert_eq!(
        (meta_formal.success_count, meta_formal.failure_count),
        (1, 1)
    );
    assert_eq!(
        meta_formal.items[0].status,
        UpdateMetadataItemStatus::Updated
    );
    let stale = meta_formal.items[1]
        .error
        .as_ref()
        .expect("stale second formal");
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(
        stale.details["current"]["metadata_revision"],
        json!(a_view.metadata_revision + 1)
    );
    assert_eq!(
        stale.details["current"]["metadata"]["fields"]["title"],
        json!("预演标题")
    );
    let updated = get_asset(admin, &a);
    assert_eq!(updated.metadata.fields.title.as_deref(), Some("预演标题"));
    assert!(!updated.metadata.fields.tags.contains(&"火花".to_string()));
}

fn batch_metadata_normal_success(admin: &mut ApiClient, a: &str, c: &str) {
    let a = a.to_string();
    let c = c.to_string();
    // Non-conflicting metadata batch matches formal.
    let a_now = get_asset(admin, &a);
    let c_now = get_asset(admin, &c);
    let normal_items = vec![
        UpdateMetadataItem {
            asset_id: a.clone(),
            expected_metadata_revision: a_now.metadata_revision,
            expected_version: Some(a_now.current_version_id.clone()),
            mode: None,
            patch: MetadataPatch {
                title: Some("正式标题A".to_string()),
                ..MetadataPatch::default()
            },
        },
        UpdateMetadataItem {
            asset_id: c.clone(),
            expected_metadata_revision: c_now.metadata_revision,
            expected_version: Some(c_now.current_version_id.clone()),
            mode: None,
            patch: MetadataPatch {
                title: Some("正式标题C".to_string()),
                ..MetadataPatch::default()
            },
        },
    ];
    let normal_dry = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                atomic: None,
                items: normal_items.clone(),
            },
            None,
        )
        .expect("normal metadata dry");
    assert_eq!((normal_dry.success_count, normal_dry.failure_count), (2, 0));
    assert!(
        normal_dry
            .items
            .iter()
            .all(|item| item.status == UpdateMetadataItemStatus::WouldUpdate)
    );
    let normal_formal = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: normal_items,
            },
            None,
        )
        .expect("normal metadata formal");
    assert_eq!(
        (normal_formal.success_count, normal_formal.failure_count),
        (2, 0)
    );
    assert!(
        normal_formal
            .items
            .iter()
            .all(|item| item.status == UpdateMetadataItemStatus::Updated)
    );
}

fn batch_collection_dry_run(admin: &mut ApiClient, a: &str) {
    let a = a.to_string();
    // Collection dry_run also reflects earlier operations in the same batch.
    let created = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "预演顺序集合".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("create collection");
    let collection_id = created.operations[0].collection_id.clone().unwrap();
    let operations = vec![
        CollectionOperation::AddMembers {
            collection_id: collection_id.clone(),
            asset_ids: vec![a.clone()],
        },
        CollectionOperation::AddMembers {
            collection_id: collection_id.clone(),
            asset_ids: vec![a.clone()],
        },
    ];
    let coll_dry = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: Some(true),
                atomic: None,
                operations: operations.clone(),
            },
            None,
        )
        .expect("collections dry");
    assert_eq!(
        coll_dry.operations[0].status,
        CollectionOperationStatus::WouldApply
    );
    assert_eq!(
        coll_dry.operations[1].status,
        CollectionOperationStatus::WouldUnchanged
    );
    let coll_formal = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations,
            },
            None,
        )
        .expect("collections formal");
    assert_eq!(
        coll_formal.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(
        coll_formal.operations[1].status,
        CollectionOperationStatus::Unchanged
    );
}

#[test]
fn batch_dry_run_simulates_sequential_state_changes() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let (a, b, c, d, e, f) = import_six_batch_assets(&mut admin, &workspace.samples_root);
    batch_move_same_path_conflict(&mut admin, &a, &b);
    batch_restore_same_path_conflict(&mut admin, &c, &d);
    batch_move_and_restore_occupancy(&mut admin, &e, &f);
    batch_metadata_sequential_conflict(&mut admin, &a);
    batch_metadata_normal_success(&mut admin, &a, &c);
    batch_collection_dry_run(&mut admin, &a);
    workspace.stop_core();
}
