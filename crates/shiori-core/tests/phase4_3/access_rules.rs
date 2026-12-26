use super::support::*;
use super::*;

#[test]
fn access_rules_crud_generations_cursor_and_subject_isolation() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, Some("/team/a"), "Alpha", &["tag-a"], None);
    let (b, _) = ws.import_named(SampleCode::B, Some("/team/b"), "Beta", &["tag-b"], None);
    let (_c, _) = ws.import_named(SampleCode::C, Some("/other/c"), "Gamma", &["tag-c"], None);
    let (_sid_a, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    let (_sid_b, mut bob) = ws.issue_session("agent-bob", CapabilityTier::ReadOnly);

    // No rules keeps v1 full-library behavior.
    let all_search = alice
        .assets_search(&SearchParams::default())
        .expect("search all");
    assert_eq!(all_search.items.len(), 3);
    let all_get = alice
        .assets_get(&AssetsGetParams {
            items: vec![
                AssetGetRequest {
                    asset_id: b.clone(),
                    version_id: None,
                },
                AssetGetRequest {
                    asset_id: a.clone(),
                    version_id: None,
                },
            ],
            include_suggestions: None,
        })
        .expect("get all");
    assert_eq!(all_get.success_count, 2);

    assert_invalid_access_rule_definitions(&mut ws.admin, &a);

    // Cursor created before a rule change becomes invalid after access_generation bumps.
    let page_one = alice
        .assets_search(&SearchParams {
            limit: Some(1),
            ..SearchParams::default()
        })
        .expect("page one");
    let old_cursor = page_one.next_cursor.clone().expect("cursor");

    let gen_before = ws.admin.server_info().unwrap().index_generation;
    let created = allow_assets(&mut ws.admin, "agent-alice", &[&a]);
    assert!(created.created);
    assert_eq!(created.rule.revision, 1);
    assert_eq!(created.rule.resource_scope, AccessResourceScope::AssetIds);
    assert_eq!(created.rule.asset_ids, vec![a.clone()]);
    assert_eq!(created.rule.updated_by.kind, ActorKind::Human);
    assert!(created.access_generation >= 1);
    assert!(created.index_generation > gen_before);

    let generated_error = expect_api_error(alice.assets_search(&SearchParams {
        limit: Some(1),
        cursor: Some(old_cursor),
        ..SearchParams::default()
    }));
    assert_eq!(generated_error.code, ErrorCode::InvalidRequest);
    assert_eq!(generated_error.details["reason"], json!("invalid_cursor"));

    // Alice now only sees A; Bob still sees everything.
    let alice_search = alice
        .assets_search(&SearchParams::default())
        .expect("alice search");
    assert_eq!(
        alice_search
            .items
            .iter()
            .map(|card| card.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![a.clone()]
    );
    assert_eq!(alice_search.retrieval.coverage.total_active, 1);
    let bob_search = bob
        .assets_search(&SearchParams::default())
        .expect("bob search");
    assert_eq!(bob_search.items.len(), 3);
    let alice_single = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: b.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(alice_single.failure_count, 1);
    assert_eq!(
        alice_single.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let hidden_preview = expect_api_error(alice.previews_get(&PreviewsGetParams {
        asset_id: b.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(hidden_preview.code, ErrorCode::NotFound);
    let hidden_content = expect_api_error(alice.content_read(&ContentReadParams {
        asset_id: b.clone(),
        version_id: None,
        file_role: None,
        ordinal: None,
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(hidden_content.code, ErrorCode::NotFound);
    let hidden_rights = expect_api_error(alice.assets_rights_get(&RightsGetParams {
        asset_id: b.clone(),
        fields: None,
        include_history: None,
    }));
    assert_eq!(hidden_rights.code, ErrorCode::NotFound);
    // Visible asset content/preview still readable.
    alice
        .assets_rights_get(&RightsGetParams {
            asset_id: a.clone(),
            fields: None,
            include_history: None,
        })
        .expect("visible rights");

    // List/get/update/delete rules with revisions and admin bypass.
    let list = ws
        .admin
        .admin_access_rule_list(&AccessRuleListParams {
            principal_kind: Some(PrincipalKind::Ai),
            principal_id: Some("agent-alice".to_string()),
        })
        .expect("rule list");
    assert_eq!(list.rules.len(), 1);
    assert_eq!(list.rules[0].rule_id, created.rule.rule_id);
    let got = ws
        .admin
        .admin_access_rule_get(&AccessRuleGetParams {
            rule_id: created.rule.rule_id.clone(),
        })
        .expect("rule get");
    assert_eq!(got.rule_id, created.rule.rule_id);
    let mut update = rule_params(
        PrincipalKind::Ai,
        "agent-alice",
        AccessEffect::Allow,
        AccessResourceScope::PlacementPrefix,
        None,
        Some("/team"),
        AccessFieldScope::All,
        None,
        AccessCollectionScope::All,
        None,
    );
    update.rule_id = Some(created.rule.rule_id.clone());
    let missing_expected = expect_api_error(ws.admin.admin_access_rule_set(&update, None));
    assert_eq!(missing_expected.code, ErrorCode::InvalidRequest);
    update.expected_revision = Some(1);
    let updated = set_rule(&mut ws.admin, update, None);
    assert!(!updated.created);
    assert_eq!(updated.rule.revision, 2);
    assert_eq!(updated.rule.placement_prefix.as_deref(), Some("/team"));
    let stale = expect_api_error(ws.admin.admin_access_rule_set(
        &AccessRuleSetParams {
            rule_id: Some(created.rule.rule_id.clone()),
            expected_revision: Some(1),
            ..rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::PlacementPrefix,
                None,
                Some("/team"),
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            )
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    // Placement prefix: A/B under /team visible, C under /other hidden.
    let team_search = alice
        .assets_search(&SearchParams::default())
        .expect("team search");
    assert_eq!(team_search.items.len(), 2);

    // Deny overrides allow and a field-scoped deny does not hide the asset.
    let deny_b = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::AssetIds,
            Some(&[&b]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let deny_title = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::PlacementPrefix,
            None,
            Some("/team"),
            AccessFieldScope::Names,
            Some(&["title"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let after_denies = alice
        .assets_search(&SearchParams::default())
        .expect("after denies");
    assert_eq!(
        after_denies
            .items
            .iter()
            .map(|card| card.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![a.clone()]
    );
    assert_eq!(after_denies.items[0].title, None);
    assert_eq!(after_denies.retrieval.coverage.total_active, 1);
    let a_view = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(a_view.metadata.fields.title, None);
    assert!(!a_view.metadata.field_sources.contains_key("title"));
    assert_eq!(
        a_view.metadata.fields.summary.as_deref(),
        Some("summary of Alpha")
    );

    // Delete rule; after all rules are removed Alice regains full read.
    let deleted = ws
        .admin
        .admin_access_rule_delete(
            &AccessRuleDeleteParams {
                rule_id: created.rule.rule_id.clone(),
                expected_revision: Some(2),
            },
            None,
        )
        .expect("delete rule");
    assert!(deleted.deleted);
    ws.admin
        .admin_access_rule_delete(
            &AccessRuleDeleteParams {
                rule_id: deny_b.rule.rule_id,
                expected_revision: None,
            },
            None,
        )
        .expect("delete deny b");
    ws.admin
        .admin_access_rule_delete(
            &AccessRuleDeleteParams {
                rule_id: deny_title.rule.rule_id,
                expected_revision: None,
            },
            None,
        )
        .expect("delete deny title");
    let restored = alice
        .assets_search(&SearchParams::default())
        .expect("restored search");
    assert_eq!(restored.items.len(), 3);
    assert!(
        restored
            .items
            .iter()
            .any(|card| card.title.as_deref() == Some("Alpha"))
    );

    // Admin rules_changed events are hidden from data sessions but visible to admin.
    let _hidden = allow_assets(&mut ws.admin, "agent-bob", &[&b]);
    let data_events = alice
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("data events");
    assert!(
        data_events
            .events
            .iter()
            .all(|event| !event.event_type.starts_with("access."))
    );
    let admin_events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("admin events");
    assert!(
        admin_events
            .events
            .iter()
            .any(|event| event.event_type == "access.rules_changed")
    );
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(500),
            asset_id: None,
            session_id: None,
            command: Some("admin.access.rule.set".to_string()),
            result: None,
        })
        .expect("audit");
    assert!(!audit.events.is_empty());
}

fn assert_invalid_access_rule_definitions(admin: &mut ApiClient, a: &str) {
    let a = a.to_string();
    // Invalid rule definitions.
    let bad_scope = expect_api_error(admin.admin_access_rule_set(
        &rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::All,
            Some(&[&a]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    ));
    assert_eq!(bad_scope.code, ErrorCode::InvalidRequest);
    let bad_field = expect_api_error(admin.admin_access_rule_set(
        &rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::All,
            None,
            None,
            AccessFieldScope::Names,
            Some(&["not_a_field"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    ));
    assert_eq!(bad_field.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_field.details["reason"], json!("unknown_field"));
    let bad_prefix = expect_api_error(admin.admin_access_rule_set(
        &rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::PlacementPrefix,
            None,
            Some("relative"),
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    ));
    assert_eq!(bad_prefix.code, ErrorCode::InvalidRequest);
    for (params, field) in [
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::All,
                Some(&[]),
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            ),
            "asset_ids",
        ),
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::PlacementPrefix,
                Some(&[]),
                Some("/team"),
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            ),
            "asset_ids",
        ),
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::All,
                None,
                None,
                AccessFieldScope::All,
                Some(&[]),
                AccessCollectionScope::All,
                None,
            ),
            "fields",
        ),
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::All,
                None,
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                Some(&[]),
            ),
            "collection_ids",
        ),
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::All,
                None,
                None,
                AccessFieldScope::Names,
                Some(&[]),
                AccessCollectionScope::All,
                None,
            ),
            "fields",
        ),
    ] {
        let error = expect_api_error(admin.admin_access_rule_set(&params, None));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{field}: {error:?}");
        assert_eq!(error.details["field"], json!(field), "{error:?}");
    }
}

#[test]
fn access_field_and_collection_filtering_and_write_boundaries() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_custom(
        SampleCode::A,
        Some("/team/a"),
        MetadataFields {
            title: Some("SecretAlpha".to_string()),
            summary: Some("Visible summary alpha".to_string()),
            description: Some("Hidden description alpha".to_string()),
            series: Some("series-alpha".to_string()),
            tags: vec!["alpha".to_string(), "shared".to_string()],
            ..MetadataFields::default()
        },
    );
    let (b, _) = ws.import_custom(
        SampleCode::B,
        Some("/team/b"),
        MetadataFields {
            title: Some("SecretBeta".to_string()),
            summary: Some("Visible summary beta".to_string()),
            description: Some("Hidden description beta".to_string()),
            series: Some("series-beta".to_string()),
            tags: vec!["beta".to_string(), "shared".to_string()],
            ..MetadataFields::default()
        },
    );
    let (_c, _) = ws.import_custom(
        SampleCode::C,
        Some("/other/c"),
        MetadataFields {
            title: Some("SecretGamma".to_string()),
            summary: Some("Visible summary gamma".to_string()),
            description: Some("Hidden description gamma".to_string()),
            tags: vec!["gamma".to_string()],
            ..MetadataFields::default()
        },
    );
    // Collections: C1 has A+B, C2 has A.
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: "c1".to_string(),
                        description: None,
                    },
                    CollectionOperation::Create {
                        name: "c2".to_string(),
                        description: None,
                    },
                ],
            },
            None,
        )
        .expect("create collections");
    let c1 = created.operations[0].collection_id.clone().unwrap();
    let c2 = created.operations[1].collection_id.clone().unwrap();
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::AddMembers {
                        collection_id: c1.clone(),
                        asset_ids: vec![a.clone(), b.clone()],
                    },
                    CollectionOperation::AddMembers {
                        collection_id: c2.clone(),
                        asset_ids: vec![a.clone()],
                    },
                ],
            },
            None,
        )
        .expect("members");
    revise(
        &mut ws.admin,
        &a,
        1,
        &[
            ("license_scope", rights_update(true, Some("owned"))),
            (
                "valid_until",
                rights_update(true, Some("2026-12-23T11:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("alice"))),
            ("review_status", rights_update(true, Some("accepted"))),
            ("note", rights_update(true, Some("hidden rights note"))),
        ],
        None,
    )
    .expect("rights a");

    let (_sid, mut alice) = ws.issue_session("agent-alice", CapabilityTier::FullContentWrite);
    // Allow A with a restrictive field set and only collection C1 visible.
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary", "tags", "collections", "license_scope", "ocr"]),
            AccessCollectionScope::Ids,
            Some(&[&c1]),
        ),
        None,
    );

    // assets.get filters fields, collections, sources and history.
    let asset_view = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("alice get")
        .items[0]
        .asset
        .clone()
        .expect("asset");
    assert_eq!(asset_view.metadata.fields.title, None);
    assert_eq!(asset_view.metadata.fields.description, None);
    assert_eq!(asset_view.metadata.fields.series, None);
    assert_eq!(
        asset_view.metadata.fields.summary.as_deref(),
        Some("Visible summary alpha")
    );
    assert_eq!(asset_view.metadata.fields.tags, vec!["alpha", "shared"]);
    assert_eq!(asset_view.metadata.fields.collections, vec![c1.clone()]);
    assert!(!asset_view.metadata.field_sources.contains_key("title"));
    assert!(asset_view.metadata.field_sources.contains_key("summary"));
    assert!(asset_view.metadata.history.iter().all(|entry| {
        entry
            .changes
            .iter()
            .all(|change| !matches!(change.field.as_str(), "title" | "description" | "series"))
    }));
    let hidden = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: b.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(hidden.failure_count, 1);
    assert_eq!(
        hidden.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    // Rights view: only license_scope readable; status hidden because valid_until is hidden.
    let rights = alice
        .assets_rights_get(&RightsGetParams {
            asset_id: a.clone(),
            fields: None,
            include_history: None,
        })
        .expect("filtered rights");
    assert_eq!(rights.fields.len(), 1);
    assert_eq!(
        rights.fields["license_scope"].value.as_deref(),
        Some("owned")
    );
    assert_eq!(rights.status, RightsStatus::Unknown);
    assert!(!rights.field_sources.contains_key("note"));
    let explicit_hidden = expect_api_error(alice.assets_rights_get(&RightsGetParams {
        asset_id: a.clone(),
        fields: Some(vec![RightsField::Note]),
        include_history: None,
    }));
    assert_eq!(explicit_hidden.code, ErrorCode::OutOfScope);
    assert_eq!(
        explicit_hidden.details["reason"],
        json!("field_out_of_scope")
    );
    let admin_rights = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: a.clone(),
            include_history: Some(true),
        })
        .expect("admin full rights");
    assert_eq!(admin_rights.status, RightsStatus::Expired);
    assert_eq!(admin_rights.fields.len(), 7);
    assert!(admin_rights.fields["note"].known);

    // Search: hidden title/tags do not match or leak; visible summary tags do.
    let by_title = alice
        .assets_search(&SearchParams {
            query: Some("SecretAlpha".to_string()),
            ..SearchParams::default()
        })
        .expect("title search");
    assert!(by_title.items.is_empty());
    let by_admin_title = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("SecretAlpha".to_string()),
            ..SearchParams::default()
        })
        .expect("admin title search");
    assert_eq!(by_admin_title.items.len(), 1);
    let by_summary = alice
        .assets_search(&SearchParams {
            query: Some("Visible".to_string()),
            ..SearchParams::default()
        })
        .expect("summary search");
    assert_eq!(by_summary.items.len(), 1);
    assert_eq!(by_summary.items[0].asset_id, a);
    assert_eq!(by_summary.items[0].title, None);
    assert_eq!(
        by_summary.items[0].summary.as_deref(),
        Some("Visible summary alpha")
    );
    assert!(
        by_summary.items[0]
            .reasons
            .iter()
            .all(|reason| reason.field != "title")
    );
    // Hidden filter fields return out_of_scope.
    let hidden_missing = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            missing_fields: Some(vec!["title".to_string()]),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_missing.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_missing.details["reason"],
        json!("field_out_of_scope")
    );
    let hidden_rights_filter = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            rights_status: Some(RightsStatus::Expired),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_rights_filter.code, ErrorCode::OutOfScope);
    assert_eq!(hidden_rights_filter.details["field"], json!("valid_until"));
    let ok_tags = alice
        .assets_search(&SearchParams {
            filters: SearchFilters {
                tags: Some(vec!["alpha".to_string()]),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("tags filter");
    assert_eq!(ok_tags.items.len(), 1);
    let hidden_collection_filter = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            collection_ids: Some(vec![c2.clone()]),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_collection_filter.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_collection_filter.details["reason"],
        json!("collection_out_of_scope")
    );

    assert_access_facets_and_collections(&mut alice, &c1, &c2, &b);
    assert_access_write_boundaries(&mut ws, &mut alice, &a, &b);
}

fn assert_access_facets_and_collections(alice: &mut ApiClient, c1: &str, c2: &str, b: &str) {
    let (c1, c2, b) = (c1.to_string(), c2.to_string(), b.to_string());
    // Facets: only visible assets and readable fields; hidden explicit field errors.
    let facets = alice.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec![
            "asset_class".to_string(),
            "tags".to_string(),
            "collection".to_string(),
            "rights_license_scope".to_string(),
        ]),
    });
    let explicit_rights_hidden = expect_api_error(alice.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec!["rights_status".to_string()]),
    }));
    assert_eq!(explicit_rights_hidden.code, ErrorCode::OutOfScope);
    assert_eq!(
        explicit_rights_hidden.details["field"],
        json!("valid_until")
    );
    let facets = facets.expect("facets");
    let collection_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "collection")
        .unwrap();
    assert_eq!(collection_facet.values.len(), 1);
    assert_eq!(collection_facet.values[0].value, c1);
    assert_eq!(collection_facet.values[0].count, 1);
    let tags_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "tags")
        .unwrap();
    assert_eq!(tags_facet.values.iter().map(|v| v.count).sum::<u64>(), 2);
    let license_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "rights_license_scope")
        .unwrap();
    assert_eq!(license_facet.values.len(), 1);
    assert_eq!(license_facet.values[0].value, "owned");
    // Explicit hidden field facet returns out_of_scope; default facets hide with zero counts.
    let default_facets = alice
        .facets_list(&FacetsListParams::default())
        .expect("default facets");
    let default_series = default_facets
        .fields
        .iter()
        .find(|field| field.name == "series")
        .unwrap();
    assert!(default_series.values.is_empty());
    assert_eq!(default_series.unknown_count, 0);

    // Collections list/update respect visibility and member counts.
    let collections = alice
        .collections_list(&CollectionsListParams::default())
        .expect("collections list");
    assert_eq!(collections.collections.len(), 1);
    assert_eq!(collections.collections[0].collection_id, c1);
    assert_eq!(collections.collections[0].member_count, 1);
    let hidden_collection_update = alice
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Rename {
                    collection_id: c2.clone(),
                    expected_revision: None,
                    name: Some("renamed".to_string()),
                    description: None,
                }],
            },
            None,
        )
        .expect("collection update result");
    assert_eq!(hidden_collection_update.failure_count, 1);
    assert_eq!(
        hidden_collection_update.operations[0]
            .error
            .as_ref()
            .unwrap()
            .code,
        ErrorCode::NotFound
    );
    let hidden_member = alice
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: c1.clone(),
                    asset_ids: vec![b.clone()],
                }],
            },
            None,
        )
        .expect("member update result");
    assert_eq!(hidden_member.failure_count, 1);
    assert_eq!(
        hidden_member.operations[0]
            .failed
            .first()
            .unwrap()
            .error
            .code,
        ErrorCode::NotFound
    );
}

fn assert_access_write_boundaries(ws: &mut Workspace, alice: &mut ApiClient, a: &str, b: &str) {
    let (a, b) = (a.to_string(), b.to_string());
    // Write boundaries: hidden field out_of_scope, hidden asset not_found, move target scope.
    let current_revision = ws
        .get_asset(&a)
        .asset
        .expect("asset revision")
        .metadata_revision;
    let update_hidden_field = alice
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: current_revision,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("tamper".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update response");
    assert_eq!(update_hidden_field.failure_count, 1);
    assert_eq!(
        update_hidden_field.items[0].error.as_ref().unwrap().code,
        ErrorCode::OutOfScope
    );
    let update_visible_field = alice
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: current_revision,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("allowed summary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("visible update");
    assert_eq!(
        update_visible_field.success_count, 1,
        "{update_visible_field:?}"
    );
    // Field policy still applies independently after passing access control.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "summary".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![]),
            },
            None,
        )
        .expect("field policy");
    let policy_blocked = alice
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: current_revision + 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("blocked by policy".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("policy response");
    assert_eq!(policy_blocked.failure_count, 1);
    assert_eq!(
        policy_blocked.items[0].error.as_ref().unwrap().details["reason"],
        json!("field_restricted")
    );
    // Restore open policy so admin path is unaffected.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "summary".to_string(),
                mode: FieldPolicyMode::Open,
                allowed_kinds: None,
            },
            None,
        )
        .expect("open policy");

    let hidden_trash = alice
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: b.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash response");
    assert_eq!(hidden_trash.failure_count, 1);
    assert_eq!(
        hidden_trash.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let import_root = ws.add_import_root();
    let hidden_replace = expect_api_error(alice.assets_replace_content(
        &ReplaceContentParams {
            asset_id: b.clone(),
            expected_version: "whatever".to_string(),
            root_id: Some(import_root.clone()),
            upload_id: None,
            source: "a/upward_burst.png".to_string(),
            files: None,
            frame_structure: None,
            reuse_frame_structure: None,
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(hidden_replace.code, ErrorCode::NotFound);
    let hidden_struct = expect_api_error(alice.assets_set_frame_structure(
        &SetFrameStructureParams {
            asset_id: b.clone(),
            expected_version: "whatever".to_string(),
            frame_structure: FrameStructureSpec {
                mode: FrameStructureMode::Single,
                grid: None,
                empty_keys: None,
                frames: None,
                sequences: None,
            },
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(hidden_struct.code, ErrorCode::NotFound);
    // Move A to a placement outside the allowed resource scope.
    let outside_move = alice
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: a.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/outside/a".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move response");
    assert_eq!(outside_move.failure_count, 1);
    let move_error = outside_move.items[0].error.as_ref().unwrap();
    assert_eq!(move_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        move_error.details["reason"],
        json!("placement_out_of_scope")
    );
    // Import target placement outside the allowed scope is rejected at plan time.
    let root_id = import_root;
    let mut import_item = samples::sample_manifest_item(SampleCode::D);
    import_item.placement = Some(Placement {
        path: "/outside/d".to_string(),
    });
    let plan = alice
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![import_item],
                },
                preview_options: None,
            },
            None,
        )
        .expect("import plan");
    assert_eq!(plan.failure_count, 1);
    assert_eq!(
        plan.items[0].error.as_ref().unwrap().details["reason"],
        json!("placement_out_of_scope")
    );
    // Admin bypasses all resource/field rules and still sees everything.
    let admin_all = ws
        .admin
        .assets_search(&SearchParams::default())
        .expect("admin search");
    assert_eq!(admin_all.items.len(), 3);
}
