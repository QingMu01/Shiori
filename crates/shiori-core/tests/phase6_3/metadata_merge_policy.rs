use super::support::*;
use super::*;

#[test]
fn metadata_merge_acl_full_decisions_events_and_relaxed_replay() {
    let mut ws = Workspace::start();
    ws.write("a.png", &texture_png(16, 8));
    ws.write("b.png", &texture_png(16, 8));
    ws.write("h.png", &texture_png(16, 8));
    let (asset_a, _) = import_one(&mut ws, metadata_item("a.png", "acl-merge-a", vec![]));
    let (asset_b, _) = import_one(&mut ws, metadata_item("b.png", "acl-merge-b", vec![]));
    let (asset_h, _) = import_one(&mut ws, metadata_item("h.png", "acl-merge-h", vec![]));
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        relations_add: Some(vec![RelationRef {
                            kind: RelationKind::References,
                            asset_id: asset_h.clone(),
                        }]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("seed hidden relation");
    let (_session_id, _token, mut principal) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "merge-acl-relations",
        CapabilityTier::MetadataWrite,
        "rel-adapter",
    );
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Human,
                principal_id: "merge-acl-relations".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_a.clone(), asset_b.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow visible assets");
    let patch = json!({
        "relations_add": [
            {"kind": "references", "asset_id": asset_h},
            {"kind": "references", "asset_id": asset_b}
        ]
    });
    let choices = Some(json!([{"field": "relations", "decision": "local"}]));
    let before = latest_event_seq(&mut ws.admin);
    let merged = principal
        .assets_merge_metadata(
            &merge_metadata_params(&asset_a, 1, 2, patch.clone(), choices.clone(), false),
            Some("acl-rel-merge"),
        )
        .expect("restricted relations merge");
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    assert_eq!(merged.revision, Some(3));
    assert_eq!(merged.applied_fields, vec!["relations"]);
    let visible_relations: BTreeSet<String> = merged
        .metadata
        .as_ref()
        .unwrap()
        .fields
        .relations
        .iter()
        .map(|relation| relation.asset_id.clone())
        .collect();
    assert_eq!(visible_relations, BTreeSet::from([asset_b.clone()]));
    let chosen = merged.decisions[0]
        .chosen_value
        .clone()
        .expect("chosen value");
    assert_eq!(
        relation_asset_ids(&chosen),
        BTreeSet::from([asset_b.clone()])
    );
    assert!(!serde_json::to_string(&merged).unwrap().contains(&asset_h));

    // Data event is trimmed for the restricted caller while the stored event
    // and decision records keep the complete relation target list.
    let (data_events, _, _) = read_events(&mut principal, before);
    let data_event = data_events
        .iter()
        .rev()
        .find(|event| {
            event.event_type == "asset.metadata_merged" && event.data["asset_id"] == json!(asset_a)
        })
        .expect("data metadata_merged event");
    let data_event_ids = relation_asset_ids(&data_event.data["decisions"][0]["chosen_value"]);
    assert_eq!(data_event_ids, BTreeSet::from([asset_b.clone()]));
    assert!(
        !serde_json::to_string(data_event)
            .unwrap()
            .contains(&asset_h)
    );

    let (admin_events, _, _) = read_events(&mut ws.admin, before);
    let admin_event = admin_events
        .iter()
        .rev()
        .find(|event| {
            event.event_type == "asset.metadata_merged" && event.data["asset_id"] == json!(asset_a)
        })
        .expect("admin metadata_merged event");
    assert_eq!(
        relation_asset_ids(&admin_event.data["decisions"][0]["chosen_value"]),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
    let audits = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(100),
            asset_id: Some(asset_a.clone()),
            session_id: None,
            command: Some("assets.merge_metadata".to_string()),
            result: None,
        })
        .expect("merge audit");
    let audit = audits.events.last().expect("latest merge audit");
    assert_eq!(
        relation_asset_ids(&audit.detail["decisions"][0]["chosen_value"]),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
    let decisions = ws
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(asset_a.clone()),
            kind: Some(ConflictDecisionKind::Metadata),
            limit: Some(10),
            cursor: None,
        })
        .expect("decisions");
    let decision = decisions.decisions.first().expect("decision");
    assert_eq!(
        relation_asset_ids(&decision.choices[0]["final"]),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
    assert_eq!(
        relation_asset_ids(&decision.detail["decisions"][0]["chosen_value"]),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );

    // Replay while still restricted stays filtered.
    let restricted_replay = principal
        .assets_merge_metadata(
            &merge_metadata_params(&asset_a, 1, 2, patch.clone(), choices.clone(), false),
            Some("acl-rel-merge"),
        )
        .expect("restricted replay");
    assert_eq!(
        relation_asset_ids(&restricted_replay.decisions[0].chosen_value.clone().unwrap()),
        BTreeSet::from([asset_b.clone()])
    );
    assert!(
        !serde_json::to_string(&restricted_replay)
            .unwrap()
            .contains(&asset_h)
    );

    // Once the hidden target becomes readable, the same idempotent replay
    // returns the complete stored result.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Human,
                principal_id: "merge-acl-relations".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_h.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow hidden target");
    let relaxed_replay = principal
        .assets_merge_metadata(
            &merge_metadata_params(&asset_a, 1, 2, patch, choices, false),
            Some("acl-rel-merge"),
        )
        .expect("relaxed replay");
    assert_eq!(
        relation_asset_ids(&relaxed_replay.decisions[0].chosen_value.clone().unwrap()),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
    let relaxed_relations: BTreeSet<String> = relaxed_replay
        .metadata
        .as_ref()
        .unwrap()
        .fields
        .relations
        .iter()
        .map(|relation| relation.asset_id.clone())
        .collect();
    assert_eq!(
        relaxed_relations,
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
}

#[test]
fn metadata_merge_restricted_field_approval_and_no_changes_policy() {
    let mut ws = Workspace::start();
    ws.write("art.png", &texture_png(16, 8));
    let (asset_id, _) = import_one(&mut ws, metadata_item("art.png", "policy title", vec!["t"]));
    let (_ai_id, _ai_token, mut ai) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "merge-policy-ai",
        CapabilityTier::MetadataWrite,
        "ai-merge",
    );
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
    let base_params = json!({
        "asset_id": asset_id,
        "base_revision": 1,
        "expected_revision": 1,
        "patch": {"title": "AI title"}
    });
    let denied =
        expect_api_error(ai.call_value("assets.merge_metadata", base_params.clone(), None));
    assert_eq!(denied.code, ErrorCode::OutOfScope);
    assert_eq!(detail_str(&denied, "reason"), Some("field_restricted"));
    assert_eq!(denied.details["approval_required"], json!(true));
    assert_eq!(
        detail_str(&denied, "approval_action"),
        Some("assets.merge_metadata")
    );
    let approval_id = denied.details["approval_id"]
        .as_str()
        .expect("merge approval id")
        .to_string();
    assert!(denied.details["expires_at"].is_string());
    // Repeating the same request reuses the pending approval.
    let denied_again =
        expect_api_error(ai.call_value("assets.merge_metadata", base_params.clone(), None));
    assert_eq!(denied_again.details["approval_id"], json!(approval_id));
    // dry_run neither attaches nor creates an approval.
    let mut dry = base_params.clone();
    dry["dry_run"] = json!(true);
    let dry_error = expect_api_error(ai.call_value("assets.merge_metadata", dry, None));
    assert_eq!(detail_str(&dry_error, "reason"), Some("field_restricted"));
    assert!(!dry_error.details.contains_key("approval_required"));

    // A no-change merge that still touches a restricted field is guarded and
    // can execute through the same approval flow.
    let no_change_params = json!({
        "asset_id": asset_id,
        "base_revision": 1,
        "expected_revision": 1,
        "patch": {"title": "policy title"}
    });
    let no_change_denied =
        expect_api_error(ai.call_value("assets.merge_metadata", no_change_params.clone(), None));
    assert_eq!(
        detail_str(&no_change_denied, "reason"),
        Some("field_restricted")
    );
    let no_change_approval = no_change_denied.details["approval_id"]
        .as_str()
        .expect("no-change approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: no_change_approval.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve no-change merge");
    let mut no_change_retry = no_change_params;
    no_change_retry["approval_id"] = json!(no_change_approval);
    let no_change_value = ai
        .call_value(
            "assets.merge_metadata",
            no_change_retry,
            Some("merge-no-change"),
        )
        .expect("approved no-change merge");
    let no_change: MetadataMergeResult =
        serde_json::from_value(no_change_value).expect("no-change result");
    assert_eq!(no_change.status, MetadataMergeStatus::NoChanges);
    assert_eq!(no_change.revision, Some(1));
    let consumed_no_change = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: no_change_approval,
        })
        .expect("get no-change approval");
    assert_eq!(consumed_no_change.status, ApprovalStatus::Consumed);

    // Denied approvals never execute.
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Deny,
                reason: Some("no".to_string()),
            },
            None,
        )
        .expect("deny merge approval");
    let mut denied_retry = base_params.clone();
    denied_retry["approval_id"] = json!(approval_id);
    let denied_error = expect_api_error(ai.call_value("assets.merge_metadata", denied_retry, None));
    assert_eq!(denied_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&denied_error, "reason"),
        Some("approval_not_approved")
    );
    assert_eq!(detail_str(&denied_error, "status"), Some("denied"));

    // Fresh approval: payload changes and revision changes are rejected.
    let fresh = expect_api_error(ai.call_value("assets.merge_metadata", base_params.clone(), None));
    let second_id = fresh.details["approval_id"]
        .as_str()
        .expect("second approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: second_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve second");
    let mut changed = base_params.clone();
    changed["approval_id"] = json!(second_id);
    changed["patch"] = json!({"title": "different AI title"});
    let payload_error = expect_api_error(ai.call_value("assets.merge_metadata", changed, None));
    assert_eq!(payload_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&payload_error, "reason"),
        Some("approval_payload_mismatch")
    );
    ws.admin
        .assets_update_metadata(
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
                        summary: Some("revision two".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("bump revision");
    let mut stale_retry = base_params.clone();
    stale_retry["approval_id"] = json!(second_id);
    let preview_error = expect_api_error(ai.call_value("assets.merge_metadata", stale_retry, None));
    assert_eq!(preview_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&preview_error, "reason"),
        Some("approval_preview_mismatch")
    );
    let still_approved = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: second_id,
        })
        .expect("still approved");
    assert_eq!(still_approved.status, ApprovalStatus::Approved);

    let rev2_params = json!({
        "asset_id": asset_id,
        "base_revision": 1,
        "expected_revision": 2,
        "patch": {"title": "AI title"}
    });
    let third_denied =
        expect_api_error(ai.call_value("assets.merge_metadata", rev2_params.clone(), None));
    let third_id = third_denied.details["approval_id"]
        .as_str()
        .expect("third approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: third_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve third");
    let mut third_retry = rev2_params.clone();
    third_retry["approval_id"] = json!(third_id);
    let merged_value = ai
        .call_value(
            "assets.merge_metadata",
            third_retry.clone(),
            Some("merge-approved-key"),
        )
        .expect("approved merge");
    let merged: MetadataMergeResult =
        serde_json::from_value(merged_value.clone()).expect("merged result");
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    assert_eq!(merged.revision, Some(3));
    assert_eq!(
        merged.metadata.as_ref().unwrap().fields.title.as_deref(),
        Some("AI title")
    );
    let consumed = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: third_id.clone(),
        })
        .expect("consumed merge approval");
    assert_eq!(consumed.status, ApprovalStatus::Consumed);
    assert_eq!(
        consumed.execution_result.as_ref().unwrap()["status"],
        json!("merged")
    );
    assert_eq!(
        consumed.execution_result.as_ref().unwrap()["success_count"],
        json!(1)
    );
    assert_eq!(
        consumed.execution_result.as_ref().unwrap()["failure_count"],
        json!(0)
    );
    let audits = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(200),
            asset_id: Some(asset_id.clone()),
            session_id: None,
            command: Some("assets.merge_metadata".to_string()),
            result: None,
        })
        .expect("merge audits");
    assert!(
        audits
            .events
            .iter()
            .any(|entry| { entry.detail.get("approval_id") == Some(&json!(third_id.clone())) })
    );
    let admin_events = read_events(&mut ws.admin, 0).0;
    assert!(admin_events.iter().any(|event| {
        event.event_type == "approval.executed"
            && event.data["approval_id"] == json!(third_id.clone())
    }));

    // Same-key replay works after consumption; a new retry is rejected.
    let replayed = ai
        .call_value(
            "assets.merge_metadata",
            third_retry.clone(),
            Some("merge-approved-key"),
        )
        .expect("approved merge replay");
    assert_eq!(replayed, merged_value);
    let consumed_retry =
        expect_api_error(ai.call_value("assets.merge_metadata", third_retry, None));
    assert_eq!(consumed_retry.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&consumed_retry, "reason"),
        Some("approval_not_approved")
    );
    assert_eq!(detail_str(&consumed_retry, "status"), Some("consumed"));

    // Revoked and expired approvals do not execute.
    let rev3_params = json!({
        "asset_id": asset_id,
        "base_revision": 3,
        "expected_revision": 3,
        "patch": {"title": "AI title two"}
    });
    let revoke_denied =
        expect_api_error(ai.call_value("assets.merge_metadata", rev3_params.clone(), None));
    let revoke_id = revoke_denied.details["approval_id"]
        .as_str()
        .expect("revoke approval id")
        .to_string();
    ws.admin
        .admin_approval_revoke(
            &ApprovalRevokeParams {
                approval_id: revoke_id.clone(),
                reason: Some("revoked".to_string()),
            },
            None,
        )
        .expect("revoke approval");
    let mut revoke_retry = rev3_params.clone();
    revoke_retry["approval_id"] = json!(revoke_id);
    let revoked_error =
        expect_api_error(ai.call_value("assets.merge_metadata", revoke_retry, None));
    assert_eq!(revoked_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&revoked_error, "reason"),
        Some("approval_not_approved")
    );
    assert_eq!(detail_str(&revoked_error, "status"), Some("revoked"));

    let expire_denied =
        expect_api_error(ai.call_value("assets.merge_metadata", rev3_params.clone(), None));
    let expire_id = expire_denied.details["approval_id"]
        .as_str()
        .expect("expire approval id")
        .to_string();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db.execute(
            "UPDATE approvals SET expires_epoch = 1, expires_at = '2000-01-01T00:00:00Z'
             WHERE approval_id = ?1",
            [&expire_id],
        )
        .unwrap();
    }
    let mut expire_retry = rev3_params;
    expire_retry["approval_id"] = json!(expire_id);
    let expired_error =
        expect_api_error(ai.call_value("assets.merge_metadata", expire_retry, None));
    assert_eq!(expired_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&expired_error, "reason"),
        Some("approval_expired")
    );

    // Explicit approval.request for assets.merge_metadata binds the payload.
    let request_action_params = json!({
        "asset_id": asset_id,
        "base_revision": 3,
        "expected_revision": 3,
        "patch": {"title": "explicit request title"}
    });
    let requested = ai
        .call_value(
            "approval.request",
            json!({
                "action": "assets.merge_metadata",
                "params": request_action_params
            }),
            None,
        )
        .expect("request merge approval");
    let requested: ApprovalView = serde_json::from_value(requested).expect("approval view");
    assert_eq!(requested.action, "assets.merge_metadata");
    assert_eq!(requested.status, ApprovalStatus::Pending);
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: requested.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve explicit merge request");
    let mut explicit_merge = request_action_params;
    explicit_merge["approval_id"] = json!(requested.approval_id);
    let explicit_result: MetadataMergeResult = serde_json::from_value(
        ai.call_value("assets.merge_metadata", explicit_merge, None)
            .expect("explicit approved merge"),
    )
    .expect("explicit result");
    assert_eq!(explicit_result.status, MetadataMergeStatus::Merged);
    assert_eq!(explicit_result.revision, Some(4));
    assert_eq!(
        explicit_result
            .metadata
            .as_ref()
            .unwrap()
            .fields
            .title
            .as_deref(),
        Some("explicit request title")
    );
}
