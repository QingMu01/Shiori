use super::support::*;
use super::*;

fn search_params(query: &str, limit: u32) -> HubSearchParams {
    HubSearchParams {
        query: Some(query.to_string()),
        limit: Some(limit),
        ..HubSearchParams::default()
    }
}

fn test_principal() -> PrincipalRef {
    PrincipalRef {
        kind: PrincipalKind::Ai,
        id: "workspace-search-test".to_string(),
        display_name: None,
    }
}

#[test]
fn workspace_data_only_search_merges_paginates_and_reports_coverage() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut main_core = Core::start(tmp.path(), "search-main");
    let mut extra_core = Core::start(tmp.path(), "search-extra");
    add_library(&hub_dir, "default", "main", &main_core);
    add_library(&hub_dir, "default", "extra", &extra_core);
    let main_id = main_core.library_id();
    let extra_id = extra_core.library_id();

    workspace_json(
        &hub_dir,
        &[
            "create",
            "ws-data",
            "--libraries",
            "main,extra",
            "--default",
            "main",
        ],
    );

    let root = tmp.path().join("import-root");
    write_file(&root, "hero_one.png", &make_png(1));
    write_file(&root, "hero_two.png", &make_png(2));
    let root_id = add_root(&main_core, &root);
    let first_asset = import_asset(
        &main_core,
        &root_id,
        "hero_one.png",
        "Hero One",
        "/hero/one",
    );
    let second_asset = import_asset(
        &main_core,
        &root_id,
        "hero_two.png",
        "Hero Two",
        "/hero/two",
    );
    assert_eq!(wait_search(&main_core, "Hero", 2).len(), 2);
    wait_index_settled(&main_core);

    let hub = Hub::with_tenant(&hub_dir, "default");
    let principal = test_principal();

    // Default selection = every workspace member; limit 1 forces a cursor.
    let first_page = hub
        .search_workspace_data_only("ws-data", &principal, search_params("Hero", 1))
        .expect("first workspace search page");
    assert_eq!(first_page.items.len(), 1);
    assert!(first_page.has_more);
    assert_eq!(first_page.coverage.requested, 2);
    assert_eq!(first_page.coverage.online, 2);
    assert_eq!(first_page.coverage.offline, 0);
    assert!(!first_page.coverage.partial);
    assert!(first_page.notes.contains(&"hub_rrf_merge".to_string()));
    assert!(first_page.index_generations.contains_key(&main_id));
    assert!(first_page.index_generations.contains_key(&extra_id));
    assert_eq!(first_page.items[0].library_id, main_id);
    assert_eq!(first_page.items[0].library_alias, "main");
    let first_cursor = first_page.next_cursor.clone().expect("first page cursor");
    let first_asset_id = first_page.items[0].card.asset_id.clone();

    let mut second_params = search_params("Hero", 1);
    second_params.cursor = Some(first_cursor.clone());
    let second_page = hub
        .search_workspace_data_only("ws-data", &principal, second_params)
        .expect("second workspace search page");
    assert_eq!(second_page.items.len(), 1);
    assert!(!second_page.has_more);
    assert!(second_page.next_cursor.is_none());
    let second_asset_id = second_page.items[0].card.asset_id.clone();
    assert_ne!(first_asset_id, second_asset_id);
    let seen = BTreeSet::from([first_asset_id, second_asset_id]);
    assert_eq!(
        seen,
        BTreeSet::from([first_asset.clone(), second_asset.clone()])
    );

    // Changing the query with an old cursor is a cursor_mismatch.
    let mut changed_query = search_params("Other", 1);
    changed_query.cursor = Some(first_cursor.clone());
    let error = hub
        .search_workspace_data_only("ws-data", &principal, changed_query)
        .expect_err("changed query cursor");
    assert_eq!(error.code, "invalid_request");
    assert_eq!(error.details["reason"], json!("cursor_mismatch"));

    // Explicit library selection is restricted to workspace members.
    let mut explicit = search_params("Hero", 2);
    explicit.libraries = Some(vec!["main".to_string()]);
    let explicit_result = hub
        .search_workspace_data_only("ws-data", &principal, explicit)
        .expect("explicit member search");
    assert_eq!(explicit_result.coverage.requested, 1);
    assert_eq!(explicit_result.coverage.online, 1);
    assert_eq!(explicit_result.items.len(), 2);

    let mut outside = search_params("Hero", 2);
    outside.libraries = Some(vec!["not-in-workspace".to_string()]);
    let outside_error = hub
        .search_workspace_data_only("ws-data", &principal, outside)
        .expect_err("non-member library");
    assert_eq!(outside_error.code, "invalid_request");
    assert_eq!(
        outside_error.details["reason"],
        json!("library_not_in_workspace")
    );

    // Unknown workspace and cross-tenant workspace are not visible.
    let missing = hub
        .search_workspace_data_only("ws-missing", &principal, search_params("Hero", 2))
        .expect_err("missing workspace");
    assert_eq!(missing.code, "not_found");
    assert_eq!(missing.details["reason"], json!("workspace_not_found"));
    let other_tenant = Hub::with_tenant(&hub_dir, "other")
        .search_workspace_data_only("ws-data", &principal, search_params("Hero", 2))
        .expect_err("cross tenant workspace");
    assert_eq!(other_tenant.code, "not_found");

    // Existing hub search still uses the admin-verified path and its cursors
    // do not cross into workspace data-only search (and vice versa).
    let mut legacy_params = search_params("Hero", 1);
    legacy_params.principal = Some(principal.clone());
    let legacy = hub
        .search(legacy_params.clone())
        .expect("legacy hub search");
    assert_eq!(legacy.coverage.requested, 2);
    let legacy_cursor = legacy.next_cursor.clone().expect("legacy cursor");
    legacy_params.cursor = Some(legacy_cursor);
    let legacy_page = hub.search(legacy_params).expect("legacy second page");
    assert_eq!(legacy_page.items.len(), 1);

    let mut workspace_cursor_into_legacy = search_params("Hero", 1);
    workspace_cursor_into_legacy.principal = Some(principal.clone());
    workspace_cursor_into_legacy.cursor = Some(first_cursor.clone());
    let error = hub
        .search(workspace_cursor_into_legacy)
        .expect_err("workspace cursor into legacy search");
    assert_eq!(error.details["reason"], json!("cursor_mismatch"));

    let mut legacy_cursor_into_workspace = search_params("Hero", 1);
    // Recreate a legacy cursor from a fresh paged request.
    let mut fresh_legacy = search_params("Hero", 1);
    fresh_legacy.principal = Some(principal.clone());
    let legacy_first = hub.search(fresh_legacy).expect("fresh legacy first page");
    let cross_cursor = legacy_first.next_cursor.expect("cross cursor");
    legacy_cursor_into_workspace.cursor = Some(cross_cursor);
    let error = hub
        .search_workspace_data_only("ws-data", &principal, legacy_cursor_into_workspace)
        .expect_err("legacy cursor into workspace search");
    assert_eq!(error.details["reason"], json!("cursor_mismatch"));

    // Partial offline: stop one member; coverage reports it and the cursor
    // issued while it was online fails with library_offline.
    extra_core.stop();
    let partial = hub
        .search_workspace_data_only("ws-data", &principal, search_params("Hero", 2))
        .expect("partial offline search");
    assert_eq!(partial.coverage.requested, 2);
    assert_eq!(partial.coverage.online, 1);
    assert_eq!(partial.coverage.offline, 1);
    assert!(partial.coverage.partial);
    assert_eq!(
        partial.coverage.libraries[1].error_code.as_deref(),
        Some("library_offline")
    );
    assert_eq!(partial.items.len(), 2);
    assert!(partial.truncated);
    assert!(
        partial
            .truncation_reasons
            .contains(&"offline_libraries".to_string())
    );

    let mut stale_cursor_params = search_params("Hero", 1);
    stale_cursor_params.cursor = Some(first_cursor);
    let error = hub
        .search_workspace_data_only("ws-data", &principal, stale_cursor_params)
        .expect_err("offline generation change");
    assert_eq!(error.code, "conflict");
    assert_eq!(error.details["reason"], json!("library_offline"));

    // All offline: empty result with full offline coverage instead of an error.
    main_core.stop();
    let all_offline = hub
        .search_workspace_data_only("ws-data", &principal, search_params("Hero", 2))
        .expect("all offline search");
    assert!(all_offline.items.is_empty());
    assert_eq!(all_offline.coverage.requested, 2);
    assert_eq!(all_offline.coverage.online, 0);
    assert_eq!(all_offline.coverage.offline, 2);
    assert!(
        all_offline
            .notes
            .contains(&"all_libraries_offline".to_string())
    );
    assert!(all_offline.index_generations.is_empty());
    assert!(all_offline.truncated);
}
