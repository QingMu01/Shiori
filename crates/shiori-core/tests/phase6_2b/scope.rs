use super::support::*;
use super::*;

#[test]
fn search_service_matches_in_process_and_tracks_scope_and_versions() {
    let mut ws = Workspace::start();
    ws.write(
        "docs/quartz.md",
        b"# Quartz Notes\n\nPlain document mentioning quartz and river.\n",
    );
    let (a, _a_v) = ws.import_sample(
        SampleCode::A,
        "Quartz Alpha",
        "shared ember quartz",
        &["group-a"],
    );
    let (b, b_v) = ws.import_sample(
        SampleCode::B,
        "Cobalt Beta",
        "shared ember beta",
        &["group-b"],
    );
    let (c, _c_v) = ws.import_sample(SampleCode::C, "Willow Gamma", "quartz gamma", &["group-c"]);
    let (d, d_v) = ws.import_sample(SampleCode::D, "Delta Delta", "delta only", &["group-d"]);
    let (doc, _doc_v) =
        ws.import_document("docs/quartz.md", "Quartz Notes", "quartz document summary");
    ws.wait_index_settled();

    // Service disabled: baseline in-process results.
    let baseline_quartz = search_full(&mut ws.admin, "quartz");
    assert_eq!(baseline_quartz.retrieval.search_service, None);
    assert!(search_ids(&baseline_quartz).contains(&a));
    assert!(search_ids(&baseline_quartz).contains(&c));
    assert!(search_ids(&baseline_quartz).contains(&doc));
    assert!(!search_ids(&baseline_quartz).contains(&b));
    let baseline_shared = search_full(&mut ws.admin, "shared ember");
    let mut expected_shared = vec![a.clone(), b.clone()];
    expected_shared.sort();
    assert_eq!(search_ids(&baseline_shared), expected_shared);
    let baseline_page1 = search_paged(&mut ws.admin, "quartz", 1, None);
    let baseline_page2 = search_paged(
        &mut ws.admin,
        "quartz",
        1,
        baseline_page1.next_cursor.clone(),
    );
    let baseline_preview = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("quartz".to_string()),
            limit: Some(10),
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: None,
                inline: Some(false),
                columns: None,
                max_size: None,
            }),
            ..SearchParams::default()
        })
        .expect("preview search");
    let baseline_facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["tags".to_string(), "series".to_string()]),
        })
        .expect("facets");
    let baseline_facets_value = serde_json::to_value(&baseline_facets).unwrap();

    // Sync and start the real independent service.
    ws.admin.admin_search_service_sync(None).expect("sync");
    let ready = ws._tmp.path().join("search.ready");
    let (mut service, endpoint) = SearchProc::start(&ws.snapshot_path(), &ready);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&ready).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let text = fs::read_to_string(&ready).unwrap();
        assert_eq!(text.trim(), endpoint);
        assert!(text.ends_with('\n'));
    }
    ws.set_service(true, Some(&endpoint));
    let enabled_quartz = search_full(&mut ws.admin, "quartz");
    assert_eq!(search_ids(&enabled_quartz), search_ids(&baseline_quartz));
    assert_eq!(enabled_quartz.has_more, baseline_quartz.has_more);
    assert_eq!(enabled_quartz.truncated, baseline_quartz.truncated);
    assert_eq!(
        enabled_quartz.truncation_reasons,
        baseline_quartz.truncation_reasons
    );
    assert_eq!(
        enabled_quartz.index_generation,
        baseline_quartz.index_generation
    );
    assert_eq!(
        enabled_quartz.retrieval.coverage,
        baseline_quartz.retrieval.coverage
    );
    assert_service_used(&enabled_quartz);
    let evidence = enabled_quartz
        .items
        .iter()
        .flat_map(|card| card.reasons.iter())
        .find(|reason| reason.field == "search_service")
        .expect("service lexical evidence");
    assert!(evidence.detail.contains("quartz"), "{}", evidence.detail);
    let enabled_shared = search_full(&mut ws.admin, "shared ember");
    assert_eq!(search_ids(&enabled_shared), search_ids(&baseline_shared));
    assert_service_used(&enabled_shared);
    let enabled_page1 = search_paged(&mut ws.admin, "quartz", 1, None);
    assert_eq!(search_ids(&enabled_page1), search_ids(&baseline_page1));
    assert_eq!(enabled_page1.next_cursor, baseline_page1.next_cursor);
    let enabled_page2 = search_paged(
        &mut ws.admin,
        "quartz",
        1,
        enabled_page1.next_cursor.clone(),
    );
    assert_eq!(search_ids(&enabled_page2), search_ids(&baseline_page2));
    assert_eq!(enabled_page2.has_more, baseline_page2.has_more);
    assert_service_used(&enabled_page2);
    let enabled_preview = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("quartz".to_string()),
            limit: Some(10),
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: None,
                inline: Some(false),
                columns: None,
                max_size: None,
            }),
            ..SearchParams::default()
        })
        .expect("enabled preview search");
    assert_eq!(search_ids(&enabled_preview), search_ids(&baseline_preview));
    let preview_refs = |result: &SearchResult| -> Vec<(String, Value)> {
        result
            .items
            .iter()
            .map(|card| {
                (
                    card.asset_id.clone(),
                    serde_json::to_value(&card.preview_ref).unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(
        preview_refs(&enabled_preview),
        preview_refs(&baseline_preview)
    );
    let enabled_facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["tags".to_string(), "series".to_string()]),
        })
        .expect("facets with service");
    assert_eq!(
        serde_json::to_value(&enabled_facets).unwrap(),
        baseline_facets_value
    );

    // Metadata update changes the indexed document; both paths agree and the
    // service snapshot is synchronized on demand.
    let asset_c = ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: c.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get c");
    let c_revision = asset_c.items[0].asset.as_ref().unwrap().metadata_revision;
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: c.clone(),
                    expected_metadata_revision: c_revision,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Zephyr Gamma".to_string()),
                        summary: Some("zephyr gamma".to_string()),
                        description: Some("zephyr gamma description".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update metadata");
    ws.wait_index_settled();
    let after_metadata = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_metadata), vec![c.clone()]);
    assert_service_used(&after_metadata);
    let status = ws.admin.admin_search_service_get().expect("status");
    assert!(status.snapshot_in_sync);
    ws.set_service(false, Some(&endpoint));
    let local_after_metadata = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&local_after_metadata), vec![c.clone()]);
    let local_willow = search_full(&mut ws.admin, "willow");
    assert!(search_ids(&local_willow).is_empty());
    ws.set_service(true, Some(&endpoint));
    let service_willow = search_full(&mut ws.admin, "willow");
    assert!(search_ids(&service_willow).is_empty());
    assert_service_used(&service_willow);

    // Trash B: both paths drop it immediately (snapshot may still contain B
    // but the Core-provided candidate scope excludes it).
    ws.admin
        .assets_trash(
            &TrashParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: b.clone(),
                    expected_version: Some(b_v.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash b");
    ws.wait_index_settled();
    let service_shared = search_full(&mut ws.admin, "shared ember");
    assert_eq!(search_ids(&service_shared), vec![a.clone()]);
    assert_service_used(&service_shared);
    ws.set_service(false, Some(&endpoint));
    let local_shared = search_full(&mut ws.admin, "shared ember");
    assert_eq!(search_ids(&local_shared), vec![a.clone()]);
    ws.set_service(true, Some(&endpoint));

    // Replace content creates a new version; old versions never surface.
    let root_id = ws.root_id();
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: d.clone(),
                expected_version: d_v.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "d/upward_burst.png".to_string(),
                files: None,
                frame_structure: Some(single_structure()),
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace d");
    assert!(replaced.applied);
    let new_d_version = replaced.new_version_id.clone().expect("new version");
    assert_ne!(new_d_version, d_v);
    ws.wait_index_settled();
    let service_delta = search_full(&mut ws.admin, "delta");
    assert_eq!(search_ids(&service_delta), vec![d.clone()]);
    assert_eq!(service_delta.items[0].version_id, new_d_version);
    assert_service_used(&service_delta);
    ws.set_service(false, Some(&endpoint));
    let local_delta = search_full(&mut ws.admin, "delta");
    assert_eq!(search_ids(&local_delta), vec![d.clone()]);
    assert_eq!(local_delta.items[0].version_id, new_d_version);
    ws.set_service(true, Some(&endpoint));

    // Independent read access: a deny rule hides doc/C for the session; both
    // modes return the same visible set, and admin still sees everything.
    let (_sid, mut session) = ws.issue_session("scope-agent", CapabilityTier::ReadOnly);
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "scope-agent".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow all rule");
    for hidden in [&c, &doc] {
        ws.admin
            .admin_access_rule_set(
                &AccessRuleSetParams {
                    rule_id: None,
                    expected_revision: None,
                    principal_kind: PrincipalKind::Ai,
                    principal_id: "scope-agent".to_string(),
                    effect: AccessEffect::Deny,
                    resource_scope: AccessResourceScope::AssetIds,
                    asset_ids: Some(vec![hidden.clone()]),
                    placement_prefix: None,
                    field_scope: AccessFieldScope::All,
                    fields: None,
                    collection_scope: AccessCollectionScope::All,
                    collection_ids: None,
                },
                None,
            )
            .expect("deny rule");
    }
    ws.wait_index_settled();
    let service_session = search_full(&mut session, "quartz");
    assert_eq!(search_ids(&service_session), vec![a.clone()]);
    assert_service_used(&service_session);
    ws.set_service(false, Some(&endpoint));
    let local_session = search_full(&mut session, "quartz");
    assert_eq!(search_ids(&local_session), vec![a.clone()]);
    ws.set_service(true, Some(&endpoint));
    let admin_quartz = search_full(&mut ws.admin, "quartz");
    assert!(search_ids(&admin_quartz).contains(&a));
    assert!(search_ids(&admin_quartz).contains(&doc));
    assert!(!search_ids(&admin_quartz).contains(&c));
    let admin_zephyr = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&admin_zephyr), vec![c.clone()]);

    // Revoking the session is enforced on the next call regardless of service.
    ws.admin
        .admin_session_revoke(&RevokeSessionParams { session_id: _sid }, None)
        .expect("revoke");
    let revoked = expect_api_error(session.assets_search(&SearchParams {
        query: Some("quartz".to_string()),
        ..SearchParams::default()
    }));
    assert_eq!(revoked.code, ErrorCode::Unauthenticated);
    assert_eq!(revoked.details["reason"], json!("session_revoked"));

    service.stop();
    assert!(!ready.exists(), "ready file must be cleaned on shutdown");
}

// ---------------------------------------------------------------------------
// 3. Security review against a hostile service
// ---------------------------------------------------------------------------
