use super::support::*;
use super::*;

#[test]
fn access_write_errors_for_hidden_assets_are_not_found() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "VisibleA", &[], None);
    let (hidden_active, _) = ws.import_named(SampleCode::B, None, "HiddenActive", &[], None);
    let (hidden_trashed, _) = ws.import_named(SampleCode::C, None, "HiddenTrashed", &[], None);
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: hidden_trashed.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash c");
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "writable".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("collection");
    let collection_id = created.operations[0].collection_id.clone().unwrap();
    let (_sid, mut agent) = ws.issue_session("hidden-writer", CapabilityTier::MetadataWrite);
    allow_assets(&mut ws.admin, "hidden-writer", &[&a]);

    for hidden in [&hidden_active, &hidden_trashed] {
        let update = agent
            .assets_update_metadata(
                &UpdateMetadataParams {
                    dry_run: None,
                    atomic: None,
                    approval_id: None,
                    items: vec![UpdateMetadataItem {
                        asset_id: hidden.clone(),
                        expected_metadata_revision: 99,
                        expected_version: None,
                        mode: None,
                        patch: MetadataPatch {
                            title: Some("nope".to_string()),
                            ..MetadataPatch::default()
                        },
                    }],
                },
                None,
            )
            .expect("update response");
        assert_eq!(update.failure_count, 1);
        assert_eq!(
            update.items[0].error.as_ref().unwrap().code,
            ErrorCode::NotFound
        );

        let revert = agent
            .assets_revert_metadata(
                &RevertMetadataParams {
                    dry_run: None,
                    atomic: None,
                    approval_id: None,
                    items: vec![RevertMetadataItem {
                        asset_id: hidden.clone(),
                        expected_metadata_revision: 99,
                        to_revision: 1,
                        fields: None,
                    }],
                },
                None,
            )
            .expect("revert response");
        assert_eq!(revert.failure_count, 1);
        assert_eq!(
            revert.items[0].error.as_ref().unwrap().code,
            ErrorCode::NotFound
        );

        let review = agent
            .assets_review_metadata(
                &ReviewMetadataParams {
                    dry_run: None,
                    atomic: None,
                    items: vec![ReviewMetadataItem {
                        asset_id: hidden.clone(),
                        expected_metadata_revision: 99,
                        fields: vec!["title".to_string()],
                    }],
                },
                None,
            )
            .expect("review response");
        assert_eq!(review.failure_count, 1);
        assert_eq!(
            review.items[0].error.as_ref().unwrap().code,
            ErrorCode::NotFound
        );

        let members = agent
            .collections_update(
                &CollectionsUpdateParams {
                    dry_run: None,
                    atomic: None,
                    operations: vec![CollectionOperation::AddMembers {
                        collection_id: collection_id.clone(),
                        asset_ids: vec![hidden.clone()],
                    }],
                },
                None,
            )
            .expect("member response");
        assert_eq!(members.failure_count, 1);
        assert_eq!(
            members.operations[0].failed[0].error.code,
            ErrorCode::NotFound
        );
    }

    // Visible asset updates still work under the same rule.
    let visible = agent
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Allowed update".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("visible update");
    assert_eq!(visible.success_count, 1, "{visible:?}");
}

#[test]
fn access_approval_request_hides_assets_and_fields() {
    let mut ws = Workspace::start();
    let (visible, _) = ws.import_named(SampleCode::A, None, "Visible", &[], None);
    let (hidden_active, _) = ws.import_named(SampleCode::B, None, "HiddenActive", &[], None);
    let (hidden_trashed, _) = ws.import_named(SampleCode::C, None, "HiddenTrashed", &[], None);
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: hidden_trashed.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(0),
                approval_ttl_seconds: Some(600),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(4),
            },
            None,
        )
        .expect("policy");
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("field policy");
    let (_sid, mut agent) = ws.issue_session("approval-access", CapabilityTier::FullContentWrite);
    let rule = allow_assets(&mut ws.admin, "approval-access", &[&visible]);

    for hidden in [&hidden_active, &hidden_trashed] {
        let update_error = expect_api_error(agent.approval_request(
            &ApprovalRequestParams {
                action: "assets.update_metadata".to_string(),
                params: json!({
                    "items": [{
                        "asset_id": hidden,
                        "expected_metadata_revision": 99,
                        "patch": {"notes": "hidden note"}
                    }]
                }),
                target_session_id: None,
            },
            None,
        ));
        assert_eq!(update_error.code, ErrorCode::NotFound);

        let revert_error = expect_api_error(agent.approval_request(
            &ApprovalRequestParams {
                action: "assets.revert_metadata".to_string(),
                params: json!({
                    "items": [{
                        "asset_id": hidden,
                        "expected_metadata_revision": 99,
                        "to_revision": 1,
                        "fields": ["notes"]
                    }]
                }),
                target_session_id: None,
            },
            None,
        ));
        assert_eq!(revert_error.code, ErrorCode::NotFound);

        let trash_error = expect_api_error(agent.approval_request(
            &ApprovalRequestParams {
                action: "assets.trash".to_string(),
                params: json!({"items": [{"asset_id": hidden}]}),
                target_session_id: None,
            },
            None,
        ));
        assert_eq!(trash_error.code, ErrorCode::NotFound);
    }

    // Visible asset behavior is unchanged: restricted field creates an approval.
    let created = agent
        .approval_request(
            &ApprovalRequestParams {
                action: "assets.update_metadata".to_string(),
                params: json!({
                    "items": [{
                        "asset_id": visible,
                        "expected_metadata_revision": 1,
                        "patch": {"notes": "visible note"}
                    }]
                }),
                target_session_id: None,
            },
            None,
        )
        .expect("visible approval request");
    assert_eq!(created.status, ApprovalStatus::Pending);
    assert_eq!(created.action, "assets.update_metadata");
    assert_eq!(
        created.params["items"][0]["patch"],
        json!({"notes": "visible note"})
    );

    // Field-level restrictions reject hidden fields before policy validation.
    let _rule_fields = set_rule(
        &mut ws.admin,
        AccessRuleSetParams {
            rule_id: Some(rule.rule.rule_id.clone()),
            expected_revision: Some(rule.rule.revision),
            ..rule_params(
                PrincipalKind::Ai,
                "approval-access",
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(&[&visible]),
                None,
                AccessFieldScope::Names,
                Some(&["summary"]),
                AccessCollectionScope::All,
                None,
            )
        },
        None,
    );
    let update_field_error = expect_api_error(agent.approval_request(
        &ApprovalRequestParams {
            action: "assets.update_metadata".to_string(),
            params: json!({
                "items": [{
                    "asset_id": visible,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "hidden field"}
                }]
            }),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(update_field_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        update_field_error.details["reason"],
        json!("field_out_of_scope")
    );
    assert_eq!(update_field_error.details["field"], json!("notes"));
    let revert_field_error = expect_api_error(agent.approval_request(
        &ApprovalRequestParams {
            action: "assets.revert_metadata".to_string(),
            params: json!({
                "items": [{
                    "asset_id": visible,
                    "expected_metadata_revision": 1,
                    "to_revision": 1,
                    "fields": ["notes"]
                }]
            }),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(revert_field_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        revert_field_error.details["reason"],
        json!("field_out_of_scope")
    );
    assert_eq!(revert_field_error.details["field"], json!("notes"));
}

#[test]
fn access_scope_is_independent_of_tags_and_collections_and_hides_purged_candidates() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &["alpha"], None);
    let (b, _) = ws.import_named(SampleCode::B, None, "Beta", &["beta"], None);
    let (_c, _) = ws.import_named(SampleCode::C, None, "Gamma", &["gamma"], None);
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "scope".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("create collection");
    let collection_id = created.operations[0].collection_id.clone().unwrap();
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![a.clone(), b.clone()],
                }],
            },
            None,
        )
        .expect("add collection members");

    let (_sid, mut alice) = ws.issue_session("scope-agent", CapabilityTier::ReadOnly);
    let set = alice
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("scope-set".to_string()),
                capacity: None,
                ttl_seconds: None,
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
            },
            None,
        )
        .expect("create candidate set before rules");
    allow_assets(&mut ws.admin, "scope-agent", &[&a]);
    let before = alice
        .assets_search(&SearchParams::default())
        .expect("search before metadata changes");
    assert_eq!(
        before
            .items
            .iter()
            .map(|item| item.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![a.clone()]
    );

    // Tags and collection membership are ordinary metadata and must not widen
    // or narrow the independent access scope.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        tags_add: Some(vec!["shared".to_string()]),
                        tags_remove: Some(vec!["alpha".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update visible tags");
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: b.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        tags_add: Some(vec!["shared".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update hidden tags");
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::RemoveMembers {
                        collection_id: collection_id.clone(),
                        asset_ids: vec![a.clone()],
                    },
                    CollectionOperation::AddMembers {
                        collection_id: collection_id.clone(),
                        asset_ids: vec![b.clone(), a.clone()],
                    },
                ],
            },
            None,
        )
        .expect("move collection members");
    let after = alice
        .assets_search(&SearchParams::default())
        .expect("search after metadata changes");
    assert_eq!(
        after
            .items
            .iter()
            .map(|item| item.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![a.clone()]
    );
    assert_eq!(after.items[0].title.as_deref(), Some("Alpha"));
    let hidden_get = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: b.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets get hidden");
    assert_eq!(hidden_get.failure_count, 1);
    assert_eq!(
        hidden_get.items[0]
            .error
            .as_ref()
            .expect("hidden error")
            .code,
        ErrorCode::NotFound
    );

    // Hidden + purged must stay unauthorized without leaking version/revision,
    // and preview must not disclose the purge state.
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE assets SET lifecycle = 'purged', purge_after_epoch = 0 WHERE asset_id = ?1",
            [&b],
        )
        .expect("mark hidden asset purged");
    }
    let resolved = alice
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: set.candidate_set_id.clone(),
            include_assets: Some(true),
        })
        .expect("candidate get hidden purged");
    let item = &resolved.items[1];
    assert_eq!(item.state, CandidateItemState::Unauthorized);
    assert_eq!(item.state_reason.as_deref(), Some("asset_unauthorized"));
    assert!(item.current_version_id.is_none());
    assert!(item.current_metadata_revision.is_none());
    assert!(item.hint.is_none());
    assert!(item.asset.is_none());
    let preview_error = expect_api_error(alice.candidates_preview(&CandidatesPreviewParams {
        candidate_set_id: set.candidate_set_id.clone(),
        index: 1,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: Some("f00".to_string()),
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::NotFound);
    assert_ne!(
        preview_error.details.get("reason").and_then(Value::as_str),
        Some("asset_purged")
    );
    let similar_error = expect_api_error(alice.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some(set.candidate_set_id.clone()),
            index: Some(1),
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(similar_error.code, ErrorCode::NotFound);
    assert_ne!(
        similar_error.details.get("reason").and_then(Value::as_str),
        Some("asset_purged")
    );
}
