use super::support::*;
use super::*;

#[test]
fn metadata_merge_conflicts_choices_history_policy_and_acl() {
    let mut ws = Workspace::start();
    ws.write("art.png", &texture_png(16, 8));
    ws.write("hidden.png", &texture_png(16, 8));
    let (asset_id, _) = import_one(
        &mut ws,
        metadata_item("art.png", "base title", vec!["orig"]),
    );
    let (hidden_asset, _) =
        import_one(&mut ws, metadata_item("hidden.png", "hidden asset", vec![]));
    let (_h1_id, _h1_token, mut h1) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "merge-human-one",
        CapabilityTier::MetadataWrite,
        "h1",
    );
    let (_h2_id, _h2_token, mut h2) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "merge-human-two",
        CapabilityTier::MetadataWrite,
        "h2",
    );
    let (ai_id, _ai_token, mut ai) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "merge-ai",
        CapabilityTier::MetadataWrite,
        "ai",
    );
    let _ = ai_id;

    // Rev 2 from H1.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 1,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    title: Some("A title".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("h1 title");

    // Unresolved conflict: no write, complete diff, no audit/event/decision.
    let unresolved = h2
        .assets_merge_metadata(
            &merge_metadata_params(&asset_id, 1, 2, json!({"title": "B title"}), None, false),
            None,
        )
        .expect("needs resolution");
    assert_eq!(unresolved.status, MetadataMergeStatus::NeedsResolution);
    assert_eq!(unresolved.conflicts.len(), 1);
    assert_eq!(unresolved.conflicts[0].field, "title");
    assert_eq!(unresolved.conflicts[0].base, json!("base title"));
    assert_eq!(unresolved.conflicts[0].local, json!("B title"));
    assert_eq!(unresolved.conflicts[0].current, json!("A title"));
    assert!(unresolved.applied_fields.is_empty());
    assert!(unresolved.metadata.as_ref().unwrap().revision == 2);
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 2);
    assert_eq!(decision_rows(&ws), 0);
    assert_eq!(audit_count(&mut ws, &asset_id, "assets.merge_metadata"), 0);

    // Resolve local => merged revision 3 with full decision record.
    let merged = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                1,
                2,
                json!({"title": "B title"}),
                Some(json!([{"field": "title", "decision": "local"}])),
                false,
            ),
            Some("merge-local"),
        )
        .expect("merge local");
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    assert_eq!(merged.revision, Some(3));
    assert_eq!(merged.applied_fields, vec!["title"]);
    assert_eq!(merged.decisions.len(), 1);
    assert_eq!(merged.decisions[0].field, "title");
    assert_eq!(merged.decisions[0].decision, MergeDecision::Local);
    assert_eq!(merged.decisions[0].chosen_value, Some(json!("B title")));
    let view = merged.metadata.as_ref().unwrap();
    assert_eq!(view.revision, 3);
    assert_eq!(view.fields.title.as_deref(), Some("B title"));
    assert_eq!(view.fields.tags, vec!["orig"]);
    let source = view.field_sources.get("title").expect("title source");
    assert_eq!(source.kind, FieldSourceKind::Human);
    assert_eq!(source.principal_id.as_deref(), Some("merge-human-two"));
    assert_eq!(view.history.len(), 3);
    assert_eq!(view.history[2].revision, 3);
    assert_eq!(decision_rows(&ws), 1);
    assert_eq!(audit_count(&mut ws, &asset_id, "assets.merge_metadata"), 1);
    let events = read_events(&mut ws.admin, 0).0;
    let merged_event = events
        .iter()
        .rev()
        .find(|event| event.event_type == "asset.metadata_merged")
        .expect("merged event");
    assert_eq!(merged_event.data["asset_id"], json!(asset_id));
    assert_eq!(merged_event.data["metadata_revision"], json!(3));
    assert_eq!(merged_event.data["previous_revision"], json!(2));
    assert_eq!(merged_event.data["changed_fields"], json!(["title"]));
    assert_eq!(merged_event.data["base_revision"], json!(1));
    assert_eq!(merged_event.data["expected_revision"], json!(2));
    assert_eq!(
        merged_event.data["actor"]["principal_id"],
        json!("merge-human-two")
    );
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    let (choices_json, actor_json, result_ref): (String, String, Option<String>) = db
        .query_row(
            "SELECT choices_json, actor_json, result_ref FROM conflict_decisions",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let choices: Value = serde_json::from_str(&choices_json).unwrap();
    assert_eq!(choices[0]["field"], json!("title"));
    assert_eq!(choices[0]["base"], json!("base title"));
    assert_eq!(choices[0]["local"], json!("B title"));
    assert_eq!(choices[0]["current"], json!("A title"));
    assert_eq!(choices[0]["final"], json!("B title"));
    assert_eq!(choices[0]["decision"], json!("local"));
    let actor: Value = serde_json::from_str(&actor_json).unwrap();
    assert_eq!(actor["principal_id"], json!("merge-human-two"));
    assert_eq!(result_ref.as_deref(), Some("3"));

    // Idempotent replay returns the original response and adds no rows.
    let replay = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                1,
                2,
                json!({"title": "B title"}),
                Some(json!([{"field": "title", "decision": "local"}])),
                false,
            ),
            Some("merge-local"),
        )
        .expect("merge replay");
    assert_eq!(replay, merged);
    assert_eq!(decision_rows(&ws), 1);
    assert_eq!(audit_count(&mut ws, &asset_id, "assets.merge_metadata"), 1);
    let reused = expect_api_error(h2.assets_merge_metadata(
        &merge_metadata_params(
            &asset_id,
            1,
            2,
            json!({"title": "different"}),
            Some(json!([{"field": "title", "decision": "local"}])),
            false,
        ),
        Some("merge-local"),
    ));
    assert_eq!(reused.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&reused, "reason"),
        Some("idempotency_key_reused_with_different_params")
    );

    metadata_merge_auto_manual_and_validation(&mut ws, &mut h1, &mut h2, asset_id.clone());
    metadata_merge_policy_protection_and_acl(
        &mut ws,
        &mut h1,
        &mut h2,
        &mut ai,
        asset_id.clone(),
        hidden_asset.clone(),
    );
}

fn decision_rows(ws: &Workspace) -> i64 {
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    db.query_row("SELECT COUNT(*) FROM conflict_decisions", [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn audit_count(ws: &mut Workspace, asset_id: &str, command: &str) -> u64 {
    ws.admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(200),
            asset_id: Some(asset_id.to_string()),
            session_id: None,
            command: Some(command.to_string()),
            result: None,
        })
        .expect("audit")
        .events
        .len() as u64
}

fn metadata_merge_auto_manual_and_validation(
    ws: &mut Workspace,
    h1: &mut ApiClient,
    h2: &mut ApiClient,
    asset_id: String,
) {
    // Auto merge keeps non-conflicting local fields and current conflicting choice.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 3,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    summary: Some("current summary".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("h1 summary");
    let auto = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                3,
                4,
                json!({"series": "local series", "summary": "other summary"}),
                Some(json!([{"field": "summary", "decision": "current"}])),
                false,
            ),
            None,
        )
        .expect("merge auto");
    assert_eq!(auto.status, MetadataMergeStatus::Merged);
    assert_eq!(auto.revision, Some(5));
    assert_eq!(auto.applied_fields, vec!["series"]);
    let fields = &auto.metadata.as_ref().unwrap().fields;
    assert_eq!(fields.title.as_deref(), Some("B title"));
    assert_eq!(fields.series.as_deref(), Some("local series"));
    assert_eq!(fields.summary.as_deref(), Some("current summary"));
    assert!(
        auto.decisions
            .iter()
            .any(|decision| decision.field == "summary"
                && decision.decision == MergeDecision::Current
                && decision.chosen_value == Some(json!("current summary")))
    );

    // Tags conflict resolved with manual value (controlled term normalization).
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 5,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    tags_add: Some(vec!["A".to_string()]),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("h1 tags");
    let manual = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                5,
                6,
                json!({"tags_add": ["B"]}),
                Some(json!([{"field": "tags", "decision": "manual", "value": ["gray", "A"]}])),
                false,
            ),
            None,
        )
        .expect("merge manual tags");
    assert_eq!(manual.status, MetadataMergeStatus::Merged);
    assert_eq!(manual.revision, Some(7));
    assert_eq!(manual.applied_fields, vec!["tags"]);
    assert_eq!(
        manual.metadata.as_ref().unwrap().fields.tags,
        vec!["灰白".to_string(), "A".to_string()]
    );
    assert_eq!(manual.decisions[0].decision, MergeDecision::Manual);
    assert_eq!(manual.decisions[0].chosen_value, Some(json!(["灰白", "A"])));

    // dry_run reports would_merge without writing anything.
    let before_audit = audit_count(ws, &asset_id, "assets.merge_metadata");
    let before_rows = decision_rows(ws);
    let dry = h2
        .assets_merge_metadata(
            &merge_metadata_params(&asset_id, 7, 7, json!({"notes": "dry note"}), None, true),
            None,
        )
        .expect("dry merge");
    assert_eq!(dry.status, MetadataMergeStatus::WouldMerge);
    assert_eq!(dry.applied_fields, vec!["notes"]);
    assert!(dry.revision == Some(7));
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 7);
    assert_eq!(
        audit_count(ws, &asset_id, "assets.merge_metadata"),
        before_audit
    );
    assert_eq!(decision_rows(ws), before_rows);

    // Stale revision includes current revision and metadata; invalid bases rejected.
    let stale = expect_api_error(h2.assets_merge_metadata(
        &merge_metadata_params(&asset_id, 7, 6, json!({"notes": "x"}), None, false),
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(stale.details["current"]["metadata_revision"], json!(7));
    assert_eq!(
        stale.details["current"]["metadata"]["fields"]["title"],
        json!("B title")
    );
    for base in [0u64, 8] {
        let error = expect_api_error(h2.assets_merge_metadata(
            &merge_metadata_params(&asset_id, base, 7, json!({"notes": "x"}), None, false),
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(detail_str(&error, "reason"), Some("invalid_base_revision"));
    }

    // Missing manual value / bad manual type / non-conflict / unknown / duplicate choices.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 7,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    title: Some("H1 title".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("h1 title 2");
    let base_params = json!({
        "asset_id": asset_id,
        "base_revision": 7,
        "expected_revision": 8,
        "patch": {"title": "H2 title"}
    });
    let with_choice = |choice: Value| -> Value {
        let mut params = base_params.clone();
        params["choices"] = json!([choice]);
        params
    };
    let missing_value = expect_api_error(h2.call_value(
        "assets.merge_metadata",
        with_choice(json!({"field": "title", "decision": "manual"})),
        None,
    ));
    assert_eq!(detail_str(&missing_value, "reason"), Some("missing_value"));
    let bad_type = expect_api_error(h2.call_value(
        "assets.merge_metadata",
        with_choice(json!({"field": "title", "decision": "manual", "value": 123})),
        None,
    ));
    assert_eq!(bad_type.code, ErrorCode::InvalidRequest);
    assert_eq!(detail_str(&bad_type, "field"), Some("title"));
    assert_eq!(detail_str(&bad_type, "reason"), Some("invalid_type"));
    let non_conflict = expect_api_error(h2.call_value(
        "assets.merge_metadata",
        with_choice(json!({"field": "summary", "decision": "local"})),
        None,
    ));
    assert_eq!(
        detail_str(&non_conflict, "reason"),
        Some("field_not_conflicting")
    );
    let unknown = expect_api_error(h2.call_value(
        "assets.merge_metadata",
        with_choice(json!({"field": "collections", "decision": "local"})),
        None,
    ));
    assert_eq!(detail_str(&unknown, "reason"), Some("unknown_field"));
    let duplicate = expect_api_error(h2.call_value(
        "assets.merge_metadata",
        {
            let mut params = base_params.clone();
            params["choices"] = json!([
                {"field": "title", "decision": "local"},
                {"field": "title", "decision": "current"}
            ]);
            params
        },
        None,
    ));
    assert_eq!(detail_str(&duplicate, "reason"), Some("duplicate_choice"));
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 8);

    // Manual title resolution succeeds.
    let manual_title = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                7,
                8,
                json!({"title": "H2 title"}),
                Some(json!([{"field": "title", "decision": "manual", "value": "manual title"}])),
                false,
            ),
            None,
        )
        .expect("manual title");
    assert_eq!(manual_title.status, MetadataMergeStatus::Merged);
    assert_eq!(manual_title.revision, Some(9));
    assert_eq!(
        manual_title
            .metadata
            .as_ref()
            .unwrap()
            .fields
            .title
            .as_deref(),
        Some("manual title")
    );
}

fn metadata_merge_policy_protection_and_acl(
    ws: &mut Workspace,
    h1: &mut ApiClient,
    h2: &mut ApiClient,
    ai: &mut ApiClient,
    asset_id: String,
    hidden_asset: String,
) {
    // Field policy: AI cannot write restricted title; admin bypasses; human allowed.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "title".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict title");
    let policy_error = expect_api_error(ai.assets_merge_metadata(
        &merge_metadata_params(&asset_id, 9, 9, json!({"title": "AI title"}), None, false),
        None,
    ));
    assert_eq!(policy_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        detail_str(&policy_error, "reason"),
        Some("field_restricted")
    );
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 9);
    let admin_dry = ws
        .admin
        .assets_merge_metadata(
            &merge_metadata_params(&asset_id, 9, 9, json!({"title": "admin dry"}), None, true),
            None,
        )
        .expect("admin dry");
    assert_eq!(admin_dry.status, MetadataMergeStatus::WouldMerge);
    let human_title = h1
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                9,
                9,
                json!({"title": "human title"}),
                None,
                false,
            ),
            None,
        )
        .expect("human title");
    assert_eq!(human_title.status, MetadataMergeStatus::Merged);
    assert_eq!(human_title.revision, Some(10));

    // Human value protection: AI cannot overwrite a human-written notes value.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 10,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    notes: Some("human note".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("human notes");
    let protected = expect_api_error(ai.assets_merge_metadata(
        &merge_metadata_params(&asset_id, 11, 11, json!({"notes": "AI note"}), None, false),
        None,
    ));
    assert_eq!(protected.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&protected, "reason"),
        Some("human_value_protected")
    );
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 11);
    let human_note = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                11,
                11,
                json!({"notes": "merged human note"}),
                None,
                false,
            ),
            None,
        )
        .expect("human merge notes");
    assert_eq!(human_note.revision, Some(12));

    // ACL: hidden asset not_found; hidden field field_out_of_scope; response filtered.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-ai".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow asset");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-ai".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["notes".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny notes");
    let hidden = expect_api_error(ai.assets_merge_metadata(
        &merge_metadata_params(&hidden_asset, 1, 1, json!({"summary": "x"}), None, false),
        None,
    ));
    assert_eq!(hidden.code, ErrorCode::NotFound);
    let hidden_field = expect_api_error(ai.assets_merge_metadata(
        &merge_metadata_params(&asset_id, 12, 12, json!({"notes": "x"}), None, false),
        None,
    ));
    assert_eq!(hidden_field.code, ErrorCode::OutOfScope);
    assert_eq!(
        detail_str(&hidden_field, "reason"),
        Some("field_out_of_scope")
    );
    let filtered = ai
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                12,
                12,
                json!({"category": "acl-cat"}),
                None,
                false,
            ),
            Some("acl-merge-key"),
        )
        .expect("acl merge");
    assert_eq!(filtered.status, MetadataMergeStatus::Merged);
    assert_eq!(filtered.revision, Some(13));
    let filtered_metadata = filtered.metadata.as_ref().unwrap();
    assert!(filtered_metadata.fields.notes.is_none());
    assert!(!filtered_metadata.field_sources.contains_key("notes"));
    assert!(
        !filtered_metadata
            .history
            .iter()
            .flat_map(|entry| entry.changes.iter())
            .any(|change| change.field == "notes")
    );
    // Idempotent replay under a now-hidden asset is trimmed by current access.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-ai".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny all");
    let replay_hidden = expect_api_error(ai.assets_merge_metadata(
        &merge_metadata_params(
            &asset_id,
            12,
            12,
            json!({"category": "acl-cat"}),
            None,
            false,
        ),
        Some("acl-merge-key"),
    ));
    assert_eq!(replay_hidden.code, ErrorCode::NotFound);

    // Admin can list persisted decisions with filters and pagination.
    let listed = ws
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(asset_id.clone()),
            kind: Some(ConflictDecisionKind::Metadata),
            limit: Some(2),
            cursor: None,
        })
        .expect("list decisions");
    assert!(!listed.decisions.is_empty());
    assert!(listed.decisions.len() <= 2);
    assert!(
        listed
            .decisions
            .iter()
            .all(|decision| decision.kind == ConflictDecisionKind::Metadata
                && decision.asset_id == asset_id)
    );
    if listed.has_more {
        let next = ws
            .admin
            .admin_conflict_decisions_list(&ConflictDecisionListParams {
                asset_id: Some(asset_id.clone()),
                kind: Some(ConflictDecisionKind::Metadata),
                limit: Some(2),
                cursor: listed.next_cursor.clone(),
            })
            .expect("list decisions next");
        assert!(
            next.decisions.iter().all(
                |decision| decision.decision_id != listed.decisions.last().unwrap().decision_id
            )
        );
    }
    assert_eq!(
        expect_api_error(
            ws.admin
                .admin_conflict_decisions_list(&ConflictDecisionListParams {
                    asset_id: None,
                    kind: None,
                    limit: None,
                    cursor: Some("missing".to_string()),
                })
        )
        .code,
        ErrorCode::InvalidRequest
    );
}

#[test]
fn metadata_merge_validation_order_and_frame_event_field_visibility() {
    let mut ws = Workspace::start();
    ws.write("art.png", &texture_png(16, 8));
    let (asset_id, _) = import_one(&mut ws, metadata_item("art.png", "order asset", vec![]));
    let (_ai_id, _ai_token, mut ai) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "merge-order-ai",
        CapabilityTier::MetadataWrite,
        "order-ai",
    );
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-order-ai".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.to_string()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow asset");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-order-ai".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.to_string()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["notes".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny notes");
    // stale_revision precedes invalid_base_revision and field_out_of_scope.
    let stale = expect_api_error(ai.call_value(
        "assets.merge_metadata",
        json!({
            "asset_id": asset_id,
            "base_revision": 0,
            "expected_revision": 0,
            "patch": {"notes": "x"}
        }),
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    // invalid_base_revision precedes field_out_of_scope even when the patch
    // touches an unreadable field.
    let invalid_base = expect_api_error(ai.call_value(
        "assets.merge_metadata",
        json!({
            "asset_id": asset_id,
            "base_revision": 0,
            "expected_revision": 1,
            "patch": {"notes": "x"}
        }),
        None,
    ));
    assert_eq!(invalid_base.code, ErrorCode::InvalidRequest);
    assert_eq!(
        detail_str(&invalid_base, "reason"),
        Some("invalid_base_revision")
    );
    let hidden_field = expect_api_error(ai.call_value(
        "assets.merge_metadata",
        json!({
            "asset_id": asset_id,
            "base_revision": 1,
            "expected_revision": 1,
            "patch": {"notes": "x"}
        }),
        None,
    ));
    assert_eq!(hidden_field.code, ErrorCode::OutOfScope);
    assert_eq!(
        detail_str(&hidden_field, "reason"),
        Some("field_out_of_scope")
    );

    // Frame-structure merge events stay visible under metadata field ACLs and
    // their decision values are not treated as metadata relation fields.
    ws.write("frames.png", &texture_png(16, 8));
    ws.write("linked.png", &texture_png(16, 8));
    let (_frame_asset, v1) =
        import_one(&mut ws, frame_item("frames.png", "frame event asset", 12.0));
    let (linked_asset, _) =
        import_one(&mut ws, metadata_item("linked.png", "linked asset", vec![]));
    let (_writer_id, _writer_token, mut writer) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "frame-event-writer",
        CapabilityTier::FullContentWrite,
        "frame-writer",
    );
    let (_reader_id, _reader_token, mut reader) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "frame-event-reader",
        CapabilityTier::ReadOnly,
        "frame-reader",
    );
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "frame-event-reader".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![_frame_asset.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["title".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow frame asset title only");
    let before = latest_event_seq(&mut ws.admin);
    let merged = writer
        .assets_merge_frame_structure(
            &merge_frame_params(
                &_frame_asset,
                &v1,
                &v1,
                grid_spec(24.0),
                Some(vec![
                    FrameStructureMergeChoice {
                        field: Some("fps".to_string()),
                        decision: Some(MergeDecision::Manual),
                        value: Some(json!(24.0)),
                    },
                    FrameStructureMergeChoice {
                        field: Some("relations".to_string()),
                        decision: Some(MergeDecision::Manual),
                        value: Some(json!([
                            {"kind": "references", "asset_id": linked_asset}
                        ])),
                    },
                ]),
                false,
            ),
            None,
        )
        .expect("frame merge with field ACL");
    assert_eq!(merged.status, FrameStructureMergeStatus::Merged);
    let (events, _, _) = read_events(&mut reader, before);
    let frame_event = events
        .iter()
        .find(|event| {
            event.event_type == "asset.frame_structure_merged"
                && event.data["asset_id"] == json!(_frame_asset)
        })
        .expect("frame_structure_merged must stay visible under field ACL");
    let decisions = frame_event.data["decisions"]
        .as_array()
        .expect("frame decisions");
    assert_eq!(decisions.len(), 2);
    assert!(
        decisions
            .iter()
            .any(|choice| choice["field"] == json!("fps"))
    );
    let relations_choice = decisions
        .iter()
        .find(|choice| choice["field"] == json!("relations"))
        .expect("relations frame choice");
    assert_eq!(
        relation_asset_ids(&relations_choice["value"]),
        BTreeSet::from([linked_asset.clone()])
    );
}
