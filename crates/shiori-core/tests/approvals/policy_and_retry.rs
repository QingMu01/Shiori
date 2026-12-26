use super::support::*;
use super::*;

#[test]
fn capability_rejection_creates_reusable_tier_approval_and_retry_works() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(2);
    let session = ws.issue("tier-agent", CapabilityTier::ReadOnly);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let params = LifecycleBatchParams {
        dry_run: None,
        approval_id: None,
        items: vec![LifecycleItemRequest {
            asset_id: assets[0].0.clone(),
            expected_version: None,
            placement: None,
        }],
    };
    let error = expect_api_error(data.assets_trash(&params, None));
    assert_eq!(error.code, ErrorCode::CapabilityRequired);
    assert_eq!(error.details["required_tier"], json!("full_content_write"));
    assert_eq!(error.details["present_tier"], json!("read_only"));
    assert_eq!(error.details["method"], json!("assets.trash"));
    assert_eq!(error.details["reason"], json!("approval_required"));
    assert_eq!(error.details["approval_required"], json!(true));
    assert_eq!(error.details["approval_action"], json!("session.set_tier"));
    let approval_id = error.details["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    assert!(error.details["expires_at"].is_string());

    // Rejection repeats reuse the same pending approval.
    let again = expect_api_error(data.assets_trash(&params, None));
    assert_eq!(again.details["approval_id"], json!(approval_id));
    let list = ws
        .admin
        .admin_approval_list(&ApprovalListParams {
            action: Some("session.set_tier".to_string()),
            session_id: Some(session_id.clone()),
            ..ApprovalListParams::default()
        })
        .expect("list tier approvals");
    assert_eq!(list.approvals.len(), 1);

    // Data session cannot approve or execute.
    for method in ["admin.approval.decide", "admin.approval.execute"] {
        let denied = expect_api_error(data.call_value(
            method,
            json!({"approval_id": approval_id, "decision": "approve"}),
            None,
        ));
        assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    }
    let approved = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve");
    assert_eq!(approved.status, ApprovalStatus::Approved);
    let executed = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: approval_id.clone(),
            },
            Some("exec-tier-1"),
        )
        .expect("execute tier");
    assert_eq!(executed.status, ApprovalStatus::Consumed);
    assert_eq!(executed.action, "session.set_tier");
    let session_result: SessionResult =
        serde_json::from_value(executed.result.clone()).expect("session result");
    assert_eq!(
        session_result.session.tier,
        CapabilityTier::FullContentWrite
    );
    let view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get consumed");
    assert_eq!(view.status, ApprovalStatus::Consumed);
    assert!(view.executed_at.is_some());
    assert!(view.execution_result.is_some());

    // Execute idempotency replay returns the same result; a new key conflicts.
    let replay = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: approval_id.clone(),
            },
            Some("exec-tier-1"),
        )
        .expect("execute replay");
    assert_eq!(replay.executed_at, executed.executed_at);
    assert_eq!(replay.result, executed.result);
    let repeat = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: approval_id.clone(),
        },
        None,
    ));
    assert_eq!(repeat.details["reason"], json!("approval_not_approved"));
    assert_eq!(repeat.details["status"], json!("consumed"));

    // Original request now succeeds without approval_id.
    let retried = data.assets_trash(&params, None).expect("retry after tier");
    assert_eq!(retried.status, BatchStatus::Succeeded);
    assert_eq!(retried.items[0].status, LifecycleItemStatus::Trashed);

    // Audit/event integration for executed action.
    let audits = ws.audit();
    assert!(audits.iter().any(|entry| {
        entry.command == "admin.session.set_tier"
            && entry.detail.get("approval_id") == Some(&json!(approval_id))
    }));
    let events = ws.events();
    assert!(events.iter().any(|event| {
        event.event_type == "approval.executed" && event.data["approval_id"] == json!(approval_id)
    }));
}

#[test]
fn direct_export_has_no_output_root_approval_and_removed_actions_are_rejected() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(1);
    let target_dir = ws.temp_path("direct-export-target");
    fs::create_dir_all(&target_dir).expect("target dir");
    let target_dir = fs::canonicalize(&target_dir).expect("canonical target");
    let target_text = target_dir.to_string_lossy().into_owned();
    let session = ws.issue("direct-export-agent", CapabilityTier::ReadOnly);
    let mut data = ws.data_client(&session.token);

    let submit = data
        .assets_export(
            &ExportParams {
                target_dir: target_text.clone(),
                relative_dir: Some("batch-one".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: assets[0].0.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("read-only export needs no root grant or approval");
    assert_eq!(submit.status, JobStatus::Queued);
    assert_eq!(
        PathBuf::from(&submit.target_path),
        target_dir.join("batch-one")
    );
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let approvals = ws
        .admin
        .admin_approval_list(&ApprovalListParams::default())
        .expect("list approvals");
    assert!(approvals.approvals.is_empty());

    for action in [
        "session.grant_output_root",
        "session.revoke_output_root",
        "output_root.add",
        "output_root.remove",
    ] {
        let params = json!({"path": target_text, "session_id": session.session.session_id});
        let admin_error = expect_api_error(ws.admin.approval_request(
            &ApprovalRequestParams {
                action: action.to_string(),
                params: params.clone(),
                target_session_id: None,
            },
            None,
        ));
        assert_eq!(admin_error.code, ErrorCode::InvalidRequest, "{action}");
        assert_eq!(admin_error.details["field"], json!("action"), "{action}");
        assert_eq!(
            admin_error.details["reason"],
            json!("invalid_value"),
            "{action}"
        );
        let data_error = expect_api_error(data.approval_request(
            &ApprovalRequestParams {
                action: action.to_string(),
                params,
                target_session_id: None,
            },
            None,
        ));
        assert_eq!(data_error.code, ErrorCode::InvalidRequest, "{action}");
        assert_eq!(data_error.details["field"], json!("action"), "{action}");
        assert_eq!(
            data_error.details["reason"],
            json!("invalid_value"),
            "{action}"
        );
    }
}

#[test]
fn approval_execute_rejects_bound_actions_and_atomic_restricted_failure_creates_approval() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(2);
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
    let session = ws.issue("atomic-agent", CapabilityTier::MetadataWrite);
    let mut data = ws.data_client(&session.token);

    // Policy disabled: restricted field fails without approval fields.
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: None,
                approval_ttl_seconds: None,
                restricted_field_approval: Some(false),
                max_pending_per_session: None,
            },
            None,
        )
        .expect("disable field approval");
    let disabled = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": assets[0].0,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "x"}
                }]
            }),
            None,
        )
        .expect("disabled approval update");
    let disabled_details = &disabled["items"][0]["error"]["details"];
    assert_eq!(disabled_details["reason"], json!("field_restricted"));
    assert!(
        !disabled_details
            .as_object()
            .unwrap()
            .contains_key("approval_required")
    );
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: None,
                approval_ttl_seconds: None,
                restricted_field_approval: Some(true),
                max_pending_per_session: None,
            },
            None,
        )
        .expect("enable field approval");

    // Atomic batch abort still creates the restricted-field approval and
    // reports it on the failed entry while rolling back the other item.
    let atomic = expect_api_error(data.call_value(
        "assets.update_metadata",
        json!({
            "atomic": true,
            "items": [
                {
                    "asset_id": assets[0].0,
                    "expected_metadata_revision": 1,
                    "patch": {"title": "不应提交"}
                },
                {
                    "asset_id": assets[1].0,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "需要审批"}
                }
            ]
        }),
        None,
    ));
    assert_eq!(atomic.code, ErrorCode::Conflict);
    assert_eq!(atomic.details["reason"], json!("atomic_batch_aborted"));
    let failure = &atomic.details["failures"][0];
    assert_eq!(failure["item_index"], json!(1));
    assert_eq!(
        failure["error"]["details"]["approval_required"],
        json!(true)
    );
    let atomic_approval = failure["error"]["details"]["approval_id"]
        .as_str()
        .expect("atomic approval id")
        .to_string();
    let approval_view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: atomic_approval.clone(),
        })
        .expect("atomic approval persisted");
    assert_eq!(approval_view.status, ApprovalStatus::Pending);
    assert_eq!(
        ws.get_asset(&assets[0].0).metadata.fields.title.as_deref(),
        Some("测试图0")
    );

    // Execute on a bound-retry action is not executable.
    let bound = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": assets[1].0,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "需要审批"}
                }]
            }),
            None,
        )
        .expect("bound restricted update");
    let bound_id = bound["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("bound approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: bound_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve bound");
    let not_executable = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: bound_id,
        },
        None,
    ));
    assert_eq!(not_executable.code, ErrorCode::InvalidRequest);
    assert_eq!(
        not_executable.details["reason"],
        json!("action_not_executable")
    );
}

#[test]
fn approval_request_target_session_id_rules() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(1);
    let asset_id = assets[0].0.clone();
    let session = ws.issue("identity-full", CapabilityTier::FullContentWrite);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);

    // Admin-only actions reject any target_session_id (on the admin channel).
    let admin_only_actions = [(
        "admin.retention.purge",
        json!({"items": [{"asset_id": asset_id}]}),
    )];
    for (action, params) in admin_only_actions {
        let error = expect_api_error(ws.admin.approval_request(
            &ApprovalRequestParams {
                action: action.to_string(),
                params,
                target_session_id: Some(session_id.clone()),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{action}");
        assert_eq!(
            error.details["field"],
            json!("target_session_id"),
            "{action}"
        );
        assert_eq!(
            error.details["reason"],
            json!("field_not_allowed"),
            "{action}"
        );
    }
    // Admin-only action from data still reports capability_required first.
    let denied_channel = expect_api_error(data.approval_request(
        &ApprovalRequestParams {
            action: "admin.retention.purge".to_string(),
            params: json!({"items": [{"asset_id": asset_id}]}),
            target_session_id: Some(session_id.clone()),
        },
        None,
    ));
    assert_eq!(denied_channel.code, ErrorCode::CapabilityRequired);
    assert_eq!(denied_channel.details["required_channel"], json!("admin"));
    assert_eq!(
        denied_channel.details["action"],
        json!("admin.retention.purge")
    );

    // Non-session data actions reject target_session_id too.
    for (action, params) in [
        ("assets.trash", json!({"items": [{"asset_id": asset_id}]})),
        (
            "assets.update_metadata",
            json!({"items": [{
                "asset_id": asset_id,
                "expected_metadata_revision": 1,
                "patch": {"title": "不应写入"}
            }]}),
        ),
        (
            "assets.revert_metadata",
            json!({"items": [{
                "asset_id": asset_id,
                "expected_metadata_revision": 1,
                "to_revision": 1
            }]}),
        ),
    ] {
        let error = expect_api_error(data.approval_request(
            &ApprovalRequestParams {
                action: action.to_string(),
                params,
                target_session_id: Some(session_id.clone()),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{action}");
        assert_eq!(
            error.details["field"],
            json!("target_session_id"),
            "{action}"
        );
        assert_eq!(
            error.details["reason"],
            json!("field_not_allowed"),
            "{action}"
        );
    }

    // Session actions require target_session_id == params.session_id.
    let read_session = ws.issue("identity-read", CapabilityTier::ReadOnly);
    let read_session_id = read_session.session.session_id.clone();
    let mut read_data = ws.data_client(&read_session.token);
    let set_tier = json!({"session_id": read_session_id, "tier": "metadata_write"});
    let mismatch = expect_api_error(read_data.approval_request(
        &ApprovalRequestParams {
            action: "session.set_tier".to_string(),
            params: set_tier.clone(),
            target_session_id: Some(session_id.clone()),
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert_eq!(mismatch.details["field"], json!("target_session_id"));
    assert_eq!(mismatch.details["reason"], json!("invalid_value"));

    let matching = read_data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: set_tier.clone(),
                target_session_id: Some(read_session_id.clone()),
            },
            None,
        )
        .expect("matching target session action");
    assert_eq!(
        matching.target_session_id.as_deref(),
        Some(read_session_id.as_str())
    );
    let admin_matching = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: set_tier,
                target_session_id: Some(read_session_id.clone()),
            },
            None,
        )
        .expect("admin matching target session action");
    assert_eq!(
        admin_matching.target_session_id.as_deref(),
        Some(read_session_id.as_str())
    );
    assert_ne!(matching.approval_id, admin_matching.approval_id);
    let _ = session_id;
}

#[test]
fn approval_id_metadata_requests_reject_multiple_items() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(2);
    let first = assets[0].0.clone();
    let second = assets[1].0.clone();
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
    let session = ws.issue("multi-item-approval", CapabilityTier::MetadataWrite);
    let mut data = ws.data_client(&session.token);
    let denied = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": first,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            None,
        )
        .expect("restricted single item");
    let approval_id = denied["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve single-item approval");

    let revision_first = ws.get_asset(&first).metadata_revision;
    let revision_second = ws.get_asset(&second).metadata_revision;
    let multi_update = json!({
        "approval_id": approval_id,
        "items": [
            {
                "asset_id": first,
                "expected_metadata_revision": 1,
                "patch": {"notes": "AI 备注"}
            },
            {
                "asset_id": second,
                "expected_metadata_revision": 1,
                "patch": {"title": "第二项"}
            }
        ]
    });
    for atomic in [false, true] {
        let params = if atomic {
            let mut value = multi_update.clone();
            value["atomic"] = json!(true);
            value
        } else {
            multi_update.clone()
        };
        let error = expect_api_error(data.call_value("assets.update_metadata", params, None));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("items"));
        assert_eq!(error.details["reason"], json!("single_item_required"));
    }
    assert_eq!(ws.get_asset(&first).metadata_revision, revision_first);
    assert_eq!(ws.get_asset(&second).metadata_revision, revision_second);
    let still_approved = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("approval after rejected multi-item update");
    assert_eq!(still_approved.status, ApprovalStatus::Approved);

    let multi_revert = json!({
        "approval_id": approval_id,
        "items": [
            {
                "asset_id": first,
                "expected_metadata_revision": 1,
                "to_revision": 1
            },
            {
                "asset_id": second,
                "expected_metadata_revision": 1,
                "to_revision": 1
            }
        ]
    });
    let revert_error =
        expect_api_error(data.call_value("assets.revert_metadata", multi_revert, None));
    assert_eq!(revert_error.code, ErrorCode::InvalidRequest);
    assert_eq!(revert_error.details["field"], json!("items"));
    assert_eq!(
        revert_error.details["reason"],
        json!("single_item_required")
    );
    assert_eq!(
        ws.admin
            .admin_approval_get(&ApprovalGetParams {
                approval_id: approval_id.clone(),
            })
            .expect("approval after rejected multi-item revert")
            .status,
        ApprovalStatus::Approved
    );

    // The same approval still works for its bound single item.
    let single = data
        .call_value(
            "assets.update_metadata",
            json!({
                "approval_id": approval_id,
                "items": [{
                    "asset_id": first,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            None,
        )
        .expect("bound single item retry");
    assert_eq!(single["items"][0]["status"], json!("updated"));
    assert_eq!(
        ws.admin
            .admin_approval_get(&ApprovalGetParams {
                approval_id: approval_id.clone(),
            })
            .expect("consumed approval")
            .status,
        ApprovalStatus::Consumed
    );
}
