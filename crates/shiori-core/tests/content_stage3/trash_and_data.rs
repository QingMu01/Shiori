use super::support::*;
use super::*;

#[test]
fn trash_list_orders_paginates_filters_and_requires_admin() {
    let mut workspace = make_workspace();
    let env_t1 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:00Z"),
    ];
    let mut admin = workspace.start_core_env(&env_t1);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let active = import_static_at(&mut admin, &root_id, "Trash active", "/trash/active");
    let first = import_static_at(&mut admin, &root_id, "Trash B", "/trash/b");
    let second = import_static_at(&mut admin, &root_id, "Trash C", "/trash/c");
    let purged = import_static_at(&mut admin, &root_id, "Trash purged", "/trash/purged");
    let late = import_static_at(&mut admin, &root_id, "Trash late", "/trash/late");
    let trash = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: first.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: second.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: purged.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash at t1");
    assert_eq!(trash.success_count, 3, "{trash:?}");
    let purge = admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: purged.asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge");
    assert_eq!(purge.success_count, 1);
    workspace.stop_core();

    let env_t2 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T01:00:00Z"),
    ];
    let mut admin = workspace.start_core_env(&env_t2);
    let trash_late = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: late.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash at t2");
    assert_eq!(trash_late.items[0].status, LifecycleItemStatus::Trashed);

    let mut expected = [
        (
            first.asset_id.clone(),
            first.version_id.clone(),
            "Trash B".to_string(),
            "2026-01-01T00:00:00Z".to_string(),
            "2026-01-08T00:00:00Z".to_string(),
            "/trash/b".to_string(),
        ),
        (
            second.asset_id.clone(),
            second.version_id.clone(),
            "Trash C".to_string(),
            "2026-01-01T00:00:00Z".to_string(),
            "2026-01-08T00:00:00Z".to_string(),
            "/trash/c".to_string(),
        ),
        (
            late.asset_id.clone(),
            late.version_id.clone(),
            "Trash late".to_string(),
            "2026-01-01T01:00:00Z".to_string(),
            "2026-01-08T01:00:00Z".to_string(),
            "/trash/late".to_string(),
        ),
    ];
    expected.sort_by(|a, b| a.4.cmp(&b.4).then_with(|| a.0.cmp(&b.0)));
    let event_seq_before = admin.server_info().expect("info").event_seq;
    let listed = admin
        .admin_trash_list(&TrashListParams::default())
        .expect("trash list");
    assert_eq!(listed.total, 3);
    assert_eq!(listed.items.len(), 3);
    assert!(!listed.has_more);
    assert!(listed.next_cursor.is_none());
    for (item, (asset_id, version_id, title, trashed_at, purge_after, placement)) in
        listed.items.iter().zip(expected.iter())
    {
        assert_eq!(&item.asset_id, asset_id);
        assert_eq!(&item.version_id, version_id);
        assert_eq!(item.asset_class, AssetClass::StaticImage);
        assert_eq!(item.title.as_deref(), Some(title.as_str()));
        assert_eq!(&item.trashed_at, trashed_at);
        assert_eq!(&item.purge_after, purge_after);
        assert_eq!(&item.placement.path, placement);
    }
    assert!(
        listed
            .items
            .iter()
            .all(|item| item.asset_id != active.asset_id && item.asset_id != purged.asset_id)
    );
    assert_eq!(
        admin.server_info().expect("info").event_seq,
        event_seq_before
    );

    let page1 = admin
        .admin_trash_list(&TrashListParams {
            limit: Some(2),
            cursor: None,
        })
        .expect("page 1");
    assert_eq!(page1.total, 3);
    assert_eq!(page1.items, listed.items[..2].to_vec());
    assert!(page1.has_more);
    let cursor = page1.next_cursor.clone().expect("next cursor");
    let page2 = admin
        .admin_trash_list(&TrashListParams {
            limit: Some(2),
            cursor: Some(cursor.clone()),
        })
        .expect("page 2");
    assert_eq!(page2.total, 3);
    assert_eq!(page2.items, listed.items[2..].to_vec());
    assert!(!page2.has_more);
    assert!(page2.next_cursor.is_none());

    let wrong_limit = expect_api_error(admin.admin_trash_list(&TrashListParams {
        limit: Some(1),
        cursor: Some(cursor.clone()),
    }));
    assert_eq!(wrong_limit.code, ErrorCode::InvalidRequest);
    assert_eq!(
        wrong_limit.details.get("field").and_then(Value::as_str),
        Some("cursor")
    );
    assert_eq!(
        wrong_limit.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );
    let invalid_cursor = expect_api_error(admin.admin_trash_list(&TrashListParams {
        limit: None,
        cursor: Some("invalid".to_string()),
    }));
    assert_eq!(invalid_cursor.code, ErrorCode::InvalidRequest);
    assert_eq!(
        invalid_cursor.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );
    let bad_cursor_type =
        expect_api_error(admin.call_value("admin.trash.list", json!({ "cursor": 3 }), None));
    assert_eq!(bad_cursor_type.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_cursor_type
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("invalid_type")
    );
    for limit in [0u32, 101] {
        let error = expect_api_error(admin.admin_trash_list(&TrashListParams {
            limit: Some(limit),
            cursor: None,
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("field").and_then(Value::as_str),
            Some("limit")
        );
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("out_of_range")
        );
    }

    let session = issue_session(&mut admin, "trash-data", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");
    let denied = expect_api_error(data.admin_trash_list(&TrashListParams::default()));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied
            .details
            .get("required_channel")
            .and_then(Value::as_str),
        Some("admin")
    );
    workspace.stop_core();
}

#[test]
fn data_session_last_used_at_updates_throttles_and_ignores_admin_calls() {
    let mut workspace = make_workspace();
    let env_t1 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:00Z"),
    ];
    let mut admin = workspace.start_core_env(&env_t1);
    let session = issue_session(&mut admin, "activity", CapabilityTier::ReadOnly);
    let session_id = session.session.session_id.clone();
    let last_used = |admin: &mut ApiClient, session_id: &str| -> Option<String> {
        admin
            .admin_session_list(&SessionListParams::default())
            .expect("session list")
            .sessions
            .into_iter()
            .find(|entry| entry.session_id == session_id)
            .expect("session present")
            .last_used_at
    };
    assert_eq!(last_used(&mut admin, &session_id), None);

    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");
    data.server_info().expect("data read");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    let who = data.session_info().expect("session info");
    assert_eq!(
        who.session.expect("session").last_used_at.as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    admin.admin_server_info().expect("admin info");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    workspace.stop_core();

    let env_t2 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:30Z"),
    ];
    let mut admin = workspace.start_core_env(&env_t2);
    admin.admin_server_info().expect("admin info t2");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data t2");
    data.server_info().expect("data read t2");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    workspace.stop_core();

    let env_t3 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:02:00Z"),
    ];
    let mut admin = workspace.start_core_env(&env_t3);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data t3");
    data.server_info().expect("data read t3");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:02:00Z")
    );
    workspace.stop_core();
}

#[test]
fn import_commit_rechecks_placement_conflicts_between_batch_items() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let placement = Placement {
        path: "/shared/duplicate".to_string(),
    };
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id),
                None,
                vec![
                    manifest_item(
                        SampleCode::D.relative_path(),
                        Some(placement.clone()),
                        single_spec(),
                    ),
                    manifest_item(
                        SampleCode::D.relative_path(),
                        Some(placement),
                        single_spec(),
                    ),
                ],
                None,
            ),
            None,
        )
        .expect("plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Partial, "{job:?}");
    let result = match job.result.expect("result") {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result: {other:?}"),
    };
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 1);
    assert!(result.items[0].ok);
    let first_asset = result.items[0].asset_id.clone().expect("first asset");
    let second_error = result.items[1].error.as_ref().expect("second error");
    assert_eq!(second_error.code, ErrorCode::Conflict);
    assert_eq!(
        second_error.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        second_error
            .details
            .get("current_asset_id")
            .and_then(Value::as_str),
        Some(first_asset.as_str())
    );
    assert_eq!(
        get_asset(&mut admin, &first_asset).placement.path,
        "/shared/duplicate"
    );
    workspace.stop_core();
}

// ---------------------------------------------------------------------------
// Detection tests
// ---------------------------------------------------------------------------
