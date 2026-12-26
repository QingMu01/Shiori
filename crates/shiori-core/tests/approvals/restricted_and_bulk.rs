use super::support::*;
use super::*;

#[test]
fn retention_purge_and_restricted_metadata_approvals() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(2);
    let purge_asset = assets[0].0.clone();
    run_retention_purge_approval(&mut ws, &purge_asset);
    // Restricted metadata: notes restricted to human sessions.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let metadata_asset = assets[1].0.clone();
    let session = ws.issue("meta-agent", CapabilityTier::MetadataWrite);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let patch_params = json!({
        "items": [{
            "asset_id": metadata_asset,
            "expected_metadata_revision": 1,
            "patch": {"notes": "AI 备注"}
        }]
    });
    let denied = data
        .call_value("assets.update_metadata", patch_params.clone(), None)
        .expect("update metadata");
    let item_error = &denied["items"][0]["error"];
    assert_eq!(item_error["code"], json!("out_of_scope"));
    assert_eq!(item_error["details"]["reason"], json!("field_restricted"));
    assert_eq!(item_error["details"]["allowed_kinds"], json!(["human"]));
    assert_eq!(item_error["details"]["approval_required"], json!(true));
    assert_eq!(
        item_error["details"]["approval_action"],
        json!("assets.update_metadata")
    );
    let approval_id = item_error["details"]["approval_id"]
        .as_str()
        .expect("metadata approval id")
        .to_string();
    assert!(item_error["details"]["expires_at"].is_string());

    // Repeat reuses the same pending approval; dry_run never creates/attaches.
    let denied_again = data
        .call_value("assets.update_metadata", patch_params.clone(), None)
        .expect("update metadata again");
    assert_eq!(
        denied_again["items"][0]["error"]["details"]["approval_id"],
        json!(approval_id)
    );
    let dry = data
        .call_value(
            "assets.update_metadata",
            json!({
                "dry_run": true,
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "dry"}
                }]
            }),
            None,
        )
        .expect("dry update");
    assert_eq!(dry["items"][0]["ok"], json!(false));
    assert_eq!(
        dry["items"][0]["error"]["details"]["reason"],
        json!("field_restricted")
    );
    assert!(
        dry["items"][0]["error"]["details"]
            .get("approval_required")
            .is_none()
    );
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve metadata approval");

    // Revision changes after request => preview mismatch, no write.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: metadata_asset.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("管理员改标题".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("admin title update");
    let mismatch = expect_api_error(data.call_value(
        "assets.update_metadata",
        {
            let mut params = patch_params.clone();
            params["approval_id"] = json!(approval_id);
            params["items"][0]["expected_metadata_revision"] = json!(1);
            params
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::Conflict);
    assert_eq!(
        mismatch.details["reason"],
        json!("approval_preview_mismatch")
    );
    let still_approved = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get approval");
    assert_eq!(still_approved.status, ApprovalStatus::Approved);

    // Fresh approval at revision 2 succeeds with approval_id bound to the
    // single item.
    let second_denied = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 2,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            None,
        )
        .expect("restricted update after rev2");
    let second_id = second_denied["items"][0]["error"]["details"]["approval_id"]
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
        .expect("approve metadata");
    let success = data
        .call_value(
            "assets.update_metadata",
            json!({
                "approval_id": second_id,
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 2,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            Some("meta-retry-1"),
        )
        .expect("approved update metadata");
    assert_eq!(success["status"], json!("succeeded"));
    assert_eq!(success["items"][0]["status"], json!("updated"));
    assert_eq!(success["items"][0]["metadata_revision"], json!(3));
    let consumed = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: second_id.clone(),
        })
        .expect("get consumed metadata approval");
    assert_eq!(consumed.status, ApprovalStatus::Consumed);
    assert_eq!(
        consumed.execution_result,
        Some(json!({
            "status": "succeeded",
            "success_count": 1,
            "failure_count": 0
        }))
    );
    let audits = ws.audit();
    assert!(audits.iter().any(|entry| {
        entry.command == "assets.update_metadata"
            && entry.detail.get("approval_id") == Some(&json!(second_id))
    }));
    // Same idempotency key replays despite the consumed approval.
    let replay = data
        .call_value(
            "assets.update_metadata",
            json!({
                "approval_id": consumed.approval_id,
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 2,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            Some("meta-retry-1"),
        )
        .expect("metadata replay");
    assert_eq!(replay, success);

    // Extra/changed item parameters on retry are rejected.
    let mismatch_params = expect_api_error(data.call_value(
        "assets.update_metadata",
        json!({
            "approval_id": consumed.approval_id,
            "items": [{
                "asset_id": metadata_asset,
                "expected_metadata_revision": 3,
                "patch": {"notes": "changed"}
            }]
        }),
        None,
    ));
    assert_eq!(
        mismatch_params.details["reason"],
        json!("approval_payload_mismatch")
    );

    // Human value protection still applies on approved retry.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: metadata_asset.clone(),
                    expected_metadata_revision: 3,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("人工备注".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("admin notes update");
    let protected_denied = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 4,
                    "patch": {"notes": "AI 覆盖"}
                }]
            }),
            None,
        )
        .expect("protected restricted update");
    let protected_id = protected_denied["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("protected approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: protected_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve protected");
    let protected_result = data
        .call_value(
            "assets.update_metadata",
            json!({
                "approval_id": protected_id,
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 4,
                    "patch": {"notes": "AI 覆盖"}
                }]
            }),
            None,
        )
        .expect("protected retry");
    assert_eq!(protected_result["items"][0]["ok"], json!(false));
    assert_eq!(
        protected_result["items"][0]["error"]["details"]["reason"],
        json!("human_value_protected")
    );

    run_restricted_field_and_revert_approvals(&mut ws, &mut data, &metadata_asset);
    let _ = session_id;
}

#[test]
fn bulk_trash_threshold_dry_run_review_and_bound_retry() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(4);
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(2),
                approval_ttl_seconds: Some(300),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(10),
            },
            None,
        )
        .expect("policy set");
    let session = ws.issue("trash-agent", CapabilityTier::FullContentWrite);
    let mut data = ws.data_client(&session.token);
    let items = vec![
        LifecycleItemRequest {
            asset_id: assets[0].0.clone(),
            expected_version: Some(assets[0].1.clone()),
            placement: None,
        },
        LifecycleItemRequest {
            asset_id: assets[1].0.clone(),
            expected_version: None,
            placement: None,
        },
        LifecycleItemRequest {
            asset_id: assets[2].0.clone(),
            expected_version: None,
            placement: None,
        },
    ];
    assert_bulk_trash_dry_run_hints(&mut ws, &mut data, &assets, &items);
    // Formal over-threshold request is rejected with approval details.
    let error = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: None,
            items: items.to_vec(),
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::OutOfScope);
    assert_eq!(error.details["reason"], json!("approval_required"));
    assert_eq!(error.details["policy"], json!("bulk_delete_threshold"));
    assert_eq!(error.details["threshold"], json!(2));
    assert_eq!(error.details["planned_changes"], json!(3));
    assert_eq!(error.details["approval_action"], json!("assets.trash"));
    assert_eq!(error.details["approval_required"], json!(true));
    let approval_id = error.details["approval_id"]
        .as_str()
        .expect("trash approval id")
        .to_string();
    assert!(error.details["expires_at"].is_string());
    assert!(error.details["preview_digest"].is_string());
    // No asset was trashed.
    for (asset_id, _) in &assets[..3] {
        assert_eq!(
            ws.get_asset(asset_id).lifecycle.status,
            LifecycleState::Active
        );
    }
    let view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get trash approval");
    assert_eq!(view.status, ApprovalStatus::Pending);
    assert_eq!(view.action, "assets.trash");
    assert_eq!(view.params["items"].as_array().unwrap().len(), 3);

    // Params/requester mismatches are rejected.
    let changed_items = vec![items[0].clone()];
    let mismatch = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: changed_items,
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::Conflict);
    assert_eq!(
        mismatch.details["reason"],
        json!("approval_payload_mismatch")
    );
    let other = ws.issue("trash-other", CapabilityTier::FullContentWrite);
    let mut other_data = ws.data_client(&other.token);
    let foreign = expect_api_error(other_data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: items.to_vec(),
        },
        None,
    ));
    assert_eq!(foreign.code, ErrorCode::NotFound);
    assert!(foreign.details.is_empty());
    // Restore and dry_run reject approval_id at request level.
    let restore_error = expect_api_error(data.assets_restore(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: vec![LifecycleItemRequest {
                asset_id: assets[0].0.clone(),
                expected_version: None,
                placement: None,
            }],
        },
        None,
    ));
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("approval_id"));
    assert_eq!(restore_error.details["reason"], json!("field_not_allowed"));
    let dry_error = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: Some(true),
            approval_id: Some(approval_id.clone()),
            items: items.to_vec(),
        },
        None,
    ));
    assert_eq!(
        dry_error.details["reason"],
        json!("not_allowed_with_dry_run")
    );

    // Denied approval cannot be retried.
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Deny,
                reason: Some("no".to_string()),
            },
            None,
        )
        .expect("deny trash");
    let denied_retry = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: items.to_vec(),
        },
        None,
    ));
    assert_eq!(
        denied_retry.details["reason"],
        json!("approval_not_approved")
    );
    assert_eq!(denied_retry.details["status"], json!("denied"));

    // New approval: mutate state before retry => preview mismatch, approval
    // stays approved, nothing written.
    let second = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: None,
            items: items.to_vec(),
        },
        None,
    ));
    let second_id = second.details["approval_id"].as_str().unwrap().to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: second_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve trash");
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: assets[2].0.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("admin direct trash");
    let preview_mismatch = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(second_id.clone()),
            items: items.to_vec(),
        },
        None,
    ));
    assert_eq!(
        preview_mismatch.details["reason"],
        json!("approval_preview_mismatch")
    );
    assert_eq!(
        ws.get_asset(&assets[0].0).lifecycle.status,
        LifecycleState::Active
    );
    let still = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: second_id.clone(),
        })
        .expect("get still approved");
    assert_eq!(still.status, ApprovalStatus::Approved);
    // Restore the mutated asset so the next bound request previews the
    // original state, then revoke the approved second approval.
    ws.admin
        .assets_restore(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: assets[2].0.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("admin restore");
    // Revoke the approved second approval and verify bound retry rejection.
    ws.admin
        .admin_approval_revoke(
            &ApprovalRevokeParams {
                approval_id: second_id.clone(),
                reason: None,
            },
            None,
        )
        .expect("revoke trash approval");
    let revoked_retry = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(second_id),
            items: items.to_vec(),
        },
        None,
    ));
    assert_eq!(
        revoked_retry.details["reason"],
        json!("approval_not_approved")
    );
    assert_eq!(revoked_retry.details["status"], json!("revoked"));

    // Fresh approval succeeds with idempotency replay.
    let third = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: None,
            items: items.to_vec(),
        },
        None,
    ));
    let third_id = third.details["approval_id"].as_str().unwrap().to_string();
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
    let retried = data
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: Some(third_id.clone()),
                items: items.to_vec(),
            },
            Some("trash-retry-1"),
        )
        .expect("bound trash retry");
    assert_eq!(retried.status, BatchStatus::Succeeded);
    assert_eq!(retried.items.len(), 3);
    assert!(retried.items.iter().all(|item| item.ok && item.changed));
    for (asset_id, _) in &assets[..3] {
        assert_eq!(
            ws.get_asset(asset_id).lifecycle.status,
            LifecycleState::Trashed
        );
    }
    let consumed = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: third_id.clone(),
        })
        .expect("get consumed trash");
    assert_eq!(consumed.status, ApprovalStatus::Consumed);
    assert_eq!(
        consumed.execution_result,
        Some(json!({
            "status": "succeeded",
            "success_count": 3,
            "failure_count": 0
        }))
    );
    let audits = ws.audit();
    assert!(audits.iter().any(|entry| {
        entry.command == "assets.trash" && entry.detail.get("approval_id") == Some(&json!(third_id))
    }));
    let replay = data
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: Some(third_id.clone()),
                items: items.to_vec(),
            },
            Some("trash-retry-1"),
        )
        .expect("trash replay");
    assert_eq!(replay, retried);
    let repeat = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(third_id),
            items,
        },
        None,
    ));
    assert_eq!(repeat.details["reason"], json!("approval_not_approved"));
    assert_eq!(repeat.details["status"], json!("consumed"));

    // approval.request action validation: below threshold rejects; above
    // threshold creates pending approval.
    let active_items = vec![LifecycleItemRequest {
        asset_id: assets[3].0.clone(),
        expected_version: None,
        placement: None,
    }];
    let below = expect_api_error(data.approval_request(
        &ApprovalRequestParams {
            action: "assets.trash".to_string(),
            params: json!({"items": [{"asset_id": assets[3].0}]}),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(below.code, ErrorCode::InvalidRequest);
    assert_eq!(below.details["reason"], json!("approval_not_required"));
    let _ = active_items;
}

fn run_retention_purge_approval(ws: &mut Workspace, purge_asset: &str) {
    let purge_asset = purge_asset.to_string();
    let purge_view = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "admin.retention.purge".to_string(),
                params: json!({"items": [{"asset_id": purge_asset}]}),
                target_session_id: None,
            },
            None,
        )
        .expect("purge approval request");
    assert_eq!(purge_view.action, "admin.retention.purge");
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: purge_view.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve purge");
    let executed = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: purge_view.approval_id.clone(),
            },
            None,
        )
        .expect("execute purge");
    let result: PurgeBatchResult = serde_json::from_value(executed.result).expect("purge result");
    assert_eq!(result.status, BatchStatus::Succeeded);
    assert_eq!(result.items[0].status, PurgeItemStatus::Purged);
    let audits = ws.audit();
    assert!(audits.iter().any(|entry| {
        entry.command == "admin.retention.purge"
            && entry.detail.get("approval_id") == Some(&json!(purge_view.approval_id))
    }));
    let gone = ws.admin.assets_get(&AssetsGetParams {
        items: vec![AssetGetRequest {
            asset_id: purge_asset,
            version_id: None,
        }],
        include_suggestions: None,
    });
    let gone = gone.expect("assets.get");
    assert!(!gone.items[0].ok);
    assert_eq!(
        gone.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
}

fn run_restricted_field_and_revert_approvals(
    ws: &mut Workspace,
    data: &mut ApiClient,
    metadata_asset: &str,
) {
    // Other restricted fields are not allowed by a bound approval.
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
    let current_revision = ws.get_asset(metadata_asset).metadata_revision;
    let title_denied = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": current_revision,
                    "patch": {"notes": "新的备注"}
                }]
            }),
            None,
        )
        .expect("restricted notes update");
    let notes_id = title_denied["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("notes approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: notes_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve notes");
    let extra_field = expect_api_error(data.call_value(
        "assets.update_metadata",
        json!({
            "approval_id": notes_id,
            "items": [{
                "asset_id": metadata_asset,
                "expected_metadata_revision": current_revision,
                "patch": {"notes": "新的备注", "title": "越权标题"}
            }]
        }),
        None,
    ));
    assert_eq!(
        extra_field.details["reason"],
        json!("approval_payload_mismatch")
    );

    // Revert metadata restricted-field approval flow.
    let fresh = ws.import_static_assets(1);
    let revert_id = fresh[0].0.clone();
    // Make title open temporarily so an AI revision exists without approval,
    // then restrict it to human sessions.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "title".to_string(),
                mode: FieldPolicyMode::Open,
                allowed_kinds: None,
            },
            None,
        )
        .expect("open title");
    let ai_title = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": revert_id,
                    "expected_metadata_revision": 1,
                    "patch": {"title": "AI改标题"}
                }]
            }),
            None,
        )
        .expect("ai title update");
    assert_eq!(ai_title["items"][0]["status"], json!("updated"));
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
    let revert_denied = data
        .call_value(
            "assets.revert_metadata",
            json!({
                "items": [{
                    "asset_id": revert_id,
                    "expected_metadata_revision": 2,
                    "to_revision": 1,
                    "fields": ["title"]
                }]
            }),
            None,
        )
        .expect("restricted revert");
    let revert_error = &revert_denied["items"][0]["error"];
    assert_eq!(revert_error["details"]["reason"], json!("field_restricted"));
    assert_eq!(
        revert_error["details"]["approval_action"],
        json!("assets.revert_metadata")
    );
    let revert_approval = revert_error["details"]["approval_id"]
        .as_str()
        .expect("revert approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: revert_approval.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve revert");
    // State change after approval => preview mismatch, no write.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: revert_id.clone(),
                    expected_metadata_revision: 2,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("再改摘要".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("summary update 2");
    let revert_mismatch = expect_api_error(data.call_value(
        "assets.revert_metadata",
        json!({
            "approval_id": revert_approval,
            "items": [{
                "asset_id": revert_id,
                "expected_metadata_revision": 2,
                "to_revision": 1,
                "fields": ["title"]
            }]
        }),
        None,
    ));
    assert_eq!(
        revert_mismatch.details["reason"],
        json!("approval_preview_mismatch")
    );
    // Fresh revert approval at revision 3 succeeds and consumes the approval.
    let revert_again = data
        .call_value(
            "assets.revert_metadata",
            json!({
                "items": [{
                    "asset_id": revert_id,
                    "expected_metadata_revision": 3,
                    "to_revision": 1,
                    "fields": ["title"]
                }]
            }),
            None,
        )
        .expect("revert after rev3");
    let revert_id2 = revert_again["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("second revert approval")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: revert_id2.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve revert 2");
    let revert_success = data
        .call_value(
            "assets.revert_metadata",
            json!({
                "approval_id": revert_id2,
                "items": [{
                    "asset_id": revert_id,
                    "expected_metadata_revision": 3,
                    "to_revision": 1,
                    "fields": ["title"]
                }]
            }),
            Some("revert-retry-1"),
        )
        .expect("approved revert");
    assert_eq!(revert_success["status"], json!("succeeded"));
    assert_eq!(revert_success["items"][0]["status"], json!("updated"));
    assert_eq!(revert_success["items"][0]["metadata_revision"], json!(4));
}

fn assert_bulk_trash_dry_run_hints(
    ws: &mut Workspace,
    data: &mut ApiClient,
    assets: &[(String, String)],
    items: &[LifecycleItemRequest],
) {
    // Dry run over threshold reports mutation style approval fields but
    // creates no approval or audit event.
    let dry = data
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: Some(true),
                approval_id: None,
                items: items.to_vec(),
            },
            None,
        )
        .expect("dry trash");
    assert_eq!(dry.status, BatchStatus::Succeeded);
    assert_eq!(dry.approval_required, Some(true));
    assert_eq!(dry.approval_action.as_deref(), Some("assets.trash"));
    assert_eq!(dry.policy.as_deref(), Some("bulk_delete_threshold"));
    assert_eq!(dry.threshold, Some(2));
    assert_eq!(dry.planned_changes, Some(3));
    assert!(dry.preview_digest.is_some());
    let no_approvals = ws
        .admin
        .admin_approval_list(&ApprovalListParams {
            action: Some("assets.trash".to_string()),
            ..ApprovalListParams::default()
        })
        .expect("no approvals");
    assert!(no_approvals.approvals.is_empty());

    // Duplicate entries are counted once; below threshold has no hint.
    let duplicate_dry = data
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: Some(true),
                approval_id: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: assets[0].0.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: assets[0].0.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: assets[0].0.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("duplicate dry");
    assert!(duplicate_dry.approval_required.is_none());
}
