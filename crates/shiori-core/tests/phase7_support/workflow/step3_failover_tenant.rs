use super::*;

pub(crate) fn step3_failover_tenant(st: &mut JointState) {
    let source = &mut st.source;
    let source_library_id = st.source_library_id.clone();
    let hub_a = &st.hub_a;
    let hub_b = &st.hub_b;
    let effect_asset = st.effect_asset.clone();
    let hidden_asset = st.hidden_asset.clone();
    let source_id_set = st.source_id_set.clone();
    let ai_principal = st.ai_principal.clone().expect("ai principal");
    let tenant_b_thread = st.tenant_b_thread.take().expect("tenant b thread");
    let restored_path = st.restored_path.clone();
    let restored_runtime = st.restored_runtime.clone();
    let mut restored_ws = st.restored_ws.take().expect("restored workspace");

    // Hub failover to the restored Core; the tenant-a search still routes.
    let failover = hub_a
        .library_failover(LibraryFailoverParams {
            alias: "source".to_string(),
            library_dir: restored_path.to_string_lossy().into_owned(),
            runtime_dir: restored_runtime.to_string_lossy().into_owned(),
            data_address: None,
            admin_address: None,
            admin_token_env: None,
            admin_token_file: None,
            timeout_seconds: Some(10),
            name: None,
            weight: None,
        })
        .expect("hub failover to restored core");
    assert_eq!(failover.library.library_id, source_library_id);
    assert_eq!(
        failover.library.library_dir,
        restored_path.to_string_lossy()
    );
    assert_eq!(failover.library.tenant_id, TENANT_A);
    source.stop();
    let probe = hub_a.library_probe(Some("source")).expect("probe source");
    assert!(probe.libraries[0].online, "{probe:?}");
    assert_eq!(probe.libraries[0].matches_registration, Some(true));
    let post_failover_search = hub_a
        .search(HubSearchParams {
            query: Some("向上爆发".to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(20),
            principal: Some(ai_principal.clone()),
            ..HubSearchParams::default()
        })
        .expect("post-failover hub search");
    assert_eq!(post_failover_search.coverage.online, 2);
    assert!(
        post_failover_search
            .items
            .iter()
            .any(|item| item.card.asset_id == effect_asset && item.library_alias == "source")
    );
    assert!(
        post_failover_search
            .items
            .iter()
            .all(|item| item.card.asset_id != hidden_asset)
    );

    // Tenant B's concurrent workflow completed on its own scope and results.
    let outcome_b = tenant_b_thread.join().expect("tenant b thread");
    assert_eq!(outcome_b.tenant_id, TENANT_B);
    assert_eq!(outcome_b.version_id.len(), 36);
    assert_eq!(
        outcome_b.hub_search_aliases,
        vec!["tenant-b-lib".to_string()]
    );
    assert_eq!(
        outcome_b.hub_search_asset_ids,
        vec![outcome_b.asset_id.clone()]
    );
    assert!(
        outcome_b
            .hub_search_asset_ids
            .iter()
            .all(|id| !source_id_set.contains(id))
    );
    assert!(!outcome_b.candidate_set_id.is_empty());
    assert_eq!(outcome_b.export_outputs, 2);
    assert_eq!(outcome_b.export_manifest_sha.len(), 64);
    assert!(!outcome_b.export_delivery_id.is_empty());
    let all_tenants = hub_a.tenant_list(true).expect("tenant list all");
    assert!(
        all_tenants
            .tenants
            .iter()
            .any(|item| item.tenant_id == TENANT_A)
    );
    assert!(
        all_tenants
            .tenants
            .iter()
            .any(|item| item.tenant_id == TENANT_B)
    );
    let scoped_tenants = hub_b.tenant_list(false).expect("tenant b list");
    assert_eq!(scoped_tenants.tenants.len(), 1);
    assert_eq!(scoped_tenants.tenants[0].tenant_id, TENANT_B);

    restored_ws.stop();
}
