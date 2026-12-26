use super::support::*;
use super::*;

#[test]
fn approval_request_reuse_policy_limits_and_state_machine() {
    let mut ws = Workspace::start();
    // Default policy from schema v14.
    let policy = ws.admin.admin_approval_policy_get().expect("policy.get");
    assert_eq!(policy.bulk_delete_threshold, 10);
    assert_eq!(policy.approval_ttl_seconds, 3600);
    assert!(policy.restricted_field_approval);
    assert_eq!(policy.max_pending_per_session, 20);
    assert!(policy.updated_at.is_none());

    // Range/type validation and idempotent identical set.
    for (patch, field, reason) in [
        (
            json!({"bulk_delete_threshold": 1001}),
            "bulk_delete_threshold",
            "out_of_range",
        ),
        (
            json!({"approval_ttl_seconds": 59}),
            "approval_ttl_seconds",
            "out_of_range",
        ),
        (
            json!({"approval_ttl_seconds": "1h"}),
            "approval_ttl_seconds",
            "invalid_type",
        ),
        (
            json!({"max_pending_per_session": 0}),
            "max_pending_per_session",
            "out_of_range",
        ),
        (
            json!({"restricted_field_approval": "yes"}),
            "restricted_field_approval",
            "invalid_type",
        ),
    ] {
        let error = expect_api_error(
            ws.admin
                .call_value("admin.approval.policy.set", patch, None),
        );
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!(field));
        assert_eq!(error.details["reason"], json!(reason));
    }
    let updated = ws
        .admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(2),
                approval_ttl_seconds: Some(120),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(1),
            },
            Some("policy-set-1"),
        )
        .expect("policy set");
    assert_eq!(updated.bulk_delete_threshold, 2);
    assert_eq!(updated.approval_ttl_seconds, 120);
    assert_eq!(updated.max_pending_per_session, 1);
    let updated_at = updated.updated_at.clone().expect("updated_at");
    let replay = ws
        .admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(2),
                approval_ttl_seconds: Some(120),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(1),
            },
            Some("policy-set-1"),
        )
        .expect("policy replay");
    assert_eq!(replay.updated_at.as_deref(), Some(updated_at.as_str()));
    let same = ws
        .admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(2),
                approval_ttl_seconds: None,
                restricted_field_approval: None,
                max_pending_per_session: None,
            },
            None,
        )
        .expect("same policy");
    assert_eq!(same.updated_at.as_deref(), Some(updated_at.as_str()));

    let session = ws.issue("approval-a", CapabilityTier::ReadOnly);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let params = json!({"session_id": session_id, "tier": "metadata_write"});
    let created = data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: params.clone(),
                target_session_id: None,
            },
            Some("req-1"),
        )
        .expect("approval request");
    assert_eq!(created.status, ApprovalStatus::Pending);
    assert_eq!(created.requester.kind, ApprovalRequesterKind::Ai);
    assert_eq!(created.requester.principal_id, "approval-a");
    assert_eq!(
        created.requester.session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        created.target_session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        created.params,
        json!({"session_id": session_id, "tier": "metadata_write"})
    );
    assert_eq!(created.payload_digest.len(), 64);
    assert_eq!(created.preview_digest.len(), 64);
    assert_eq!(created.expires_at, "2026-12-19T10:02:00Z");
    let approval_id = created.approval_id.clone();

    // Reuse returns the same ID even with a new idempotency key.
    let reused = data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: params.clone(),
                target_session_id: None,
            },
            None,
        )
        .expect("approval reuse");
    assert_eq!(reused.approval_id, approval_id);

    // Pending limit (max=1) for a different payload.
    let limit_error = expect_api_error(data.approval_request(
        &ApprovalRequestParams {
            action: "session.set_tier".to_string(),
            params: json!({"session_id": session_id, "tier": "full_content_write"}),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(limit_error.code, ErrorCode::Conflict);
    assert_eq!(
        limit_error.details["reason"],
        json!("approval_pending_limit")
    );
    assert_eq!(limit_error.details["max_pending"], json!(1));

    // Admin-only isolation: data sessions cannot call any admin.approval.*.
    for method in [
        "admin.approval.policy.get",
        "admin.approval.policy.set",
        "admin.approval.list",
        "admin.approval.get",
        "admin.approval.decide",
        "admin.approval.execute",
        "admin.approval.revoke",
    ] {
        let error = expect_api_error(data.call_value(method, json!({}), None));
        assert_eq!(error.code, ErrorCode::CapabilityRequired, "{method}");
        assert_eq!(
            error.details["required_channel"],
            json!("admin"),
            "{method}"
        );
        assert_eq!(error.details["method"], json!(method), "{method}");
    }

    // Admin list/get and filtering.
    let list = ws
        .admin
        .admin_approval_list(&ApprovalListParams {
            status: Some(ApprovalStatus::Pending),
            action: Some("session.set_tier".to_string()),
            session_id: Some(session_id.clone()),
            limit: Some(50),
            cursor: None,
        })
        .expect("list");
    assert_eq!(list.approvals.len(), 1);
    assert_eq!(list.approvals[0].approval_id, approval_id);
    assert!(!list.has_more);
    let unknown = ws.admin.admin_approval_get(&ApprovalGetParams {
        approval_id: uuid::Uuid::new_v4().to_string(),
    });
    let unknown_error = expect_api_error(unknown);
    assert_eq!(unknown_error.code, ErrorCode::NotFound);
    assert!(unknown_error.details.is_empty());

    // Deny and idempotent repeat.
    let decided = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Deny,
                reason: Some("not now".to_string()),
            },
            Some("decide-1"),
        )
        .expect("deny");
    assert_eq!(decided.status, ApprovalStatus::Denied);
    assert_eq!(decided.decision_reason.as_deref(), Some("not now"));
    assert!(decided.decided_by.is_some());
    let repeated = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Deny,
                reason: Some("ignored".to_string()),
            },
            None,
        )
        .expect("deny repeat");
    assert_eq!(repeated.status, ApprovalStatus::Denied);
    assert_eq!(repeated.decision_reason.as_deref(), Some("not now"));
    let opposite = expect_api_error(ws.admin.admin_approval_decide(
        &ApprovalDecideParams {
            approval_id: approval_id.clone(),
            decision: ApprovalDecision::Approve,
            reason: None,
        },
        None,
    ));
    assert_eq!(opposite.code, ErrorCode::Conflict);
    assert_eq!(
        opposite.details["reason"],
        json!("approval_already_decided")
    );
    assert_eq!(opposite.details["status"], json!("denied"));
    let revoke_denied = expect_api_error(ws.admin.admin_approval_revoke(
        &ApprovalRevokeParams {
            approval_id: approval_id.clone(),
            reason: None,
        },
        None,
    ));
    assert_eq!(
        revoke_denied.details["reason"],
        json!("approval_not_approved")
    );

    // Approve a fresh request, revoke it, then execute is rejected and
    // revoke idempotent.
    let second = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get denied");
    assert_eq!(second.status, ApprovalStatus::Denied);
    // Raise pending limit and create a new request through a fresh session.
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                max_pending_per_session: Some(5),
                ..ApprovalPolicySetParams::default()
            },
            None,
        )
        .expect("raise limit");
    let third = data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: json!({"session_id": session_id, "tier": "metadata_write"}),
                target_session_id: None,
            },
            None,
        )
        .expect("new request after deny");
    assert_ne!(third.approval_id, approval_id);
    assert_eq!(third.status, ApprovalStatus::Pending);
    let no_approve_execute = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: third.approval_id.clone(),
        },
        None,
    ));
    assert_eq!(no_approve_execute.code, ErrorCode::Conflict);
    assert_eq!(
        no_approve_execute.details["reason"],
        json!("approval_pending")
    );
    let approved = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: third.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve");
    assert_eq!(approved.status, ApprovalStatus::Approved);
    let revoked = ws
        .admin
        .admin_approval_revoke(
            &ApprovalRevokeParams {
                approval_id: third.approval_id.clone(),
                reason: Some("changed mind".to_string()),
            },
            Some("revoke-1"),
        )
        .expect("revoke");
    assert_eq!(revoked.status, ApprovalStatus::Revoked);
    assert_eq!(revoked.revoked_reason.as_deref(), Some("changed mind"));
    let revoked_again = ws
        .admin
        .admin_approval_revoke(
            &ApprovalRevokeParams {
                approval_id: third.approval_id.clone(),
                reason: None,
            },
            None,
        )
        .expect("revoke repeat");
    assert_eq!(revoked_again.status, ApprovalStatus::Revoked);
    let execute_revoked = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: third.approval_id.clone(),
        },
        None,
    ));
    assert_eq!(
        execute_revoked.details["reason"],
        json!("approval_not_approved")
    );
    assert_eq!(execute_revoked.details["status"], json!("revoked"));

    // Audit and events exist for request/decision/revoke.
    let events = ws.events();
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "approval.requested"
                && event.data["approval_id"] == json!(approval_id))
    );
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "approval.decided")
    );
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "approval.revoked")
    );
    let audits = ws.audit();
    assert!(
        audits
            .iter()
            .any(|entry| entry.command == "approval.request")
    );
    assert!(
        audits
            .iter()
            .any(|entry| entry.command == "admin.approval.decide")
    );
    assert!(
        audits
            .iter()
            .any(|entry| entry.command == "admin.approval.revoke")
    );
}

#[test]
fn approvals_lazy_expire_with_clock_restart() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(1);
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(0),
                approval_ttl_seconds: Some(60),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(1),
            },
            None,
        )
        .expect("policy set");
    let session = ws.issue("expiry-agent", CapabilityTier::FullContentWrite);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let error = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: None,
            items: vec![LifecycleItemRequest {
                asset_id: assets[0].0.clone(),
                expected_version: None,
                placement: None,
            }],
        },
        None,
    ));
    let approval_id = error.details["approval_id"].as_str().unwrap().to_string();
    assert_eq!(error.details["expires_at"], json!("2026-12-19T10:01:00Z"));
    let _ = session_id;

    // Restart with clock beyond expiry.
    ws.restart_at("2026-12-19T10:01:01Z");
    let mut data = ws.data_client(&session.token);
    let view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get expired");
    assert_eq!(view.status, ApprovalStatus::Expired);
    let expired_error = expect_api_error(ws.admin.admin_approval_decide(
        &ApprovalDecideParams {
            approval_id: approval_id.clone(),
            decision: ApprovalDecision::Approve,
            reason: None,
        },
        None,
    ));
    assert_eq!(expired_error.code, ErrorCode::Conflict);
    assert_eq!(expired_error.details["reason"], json!("approval_expired"));
    let execute_error = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: approval_id.clone(),
        },
        None,
    ));
    assert_eq!(execute_error.details["reason"], json!("approval_expired"));
    let revoke_error = expect_api_error(ws.admin.admin_approval_revoke(
        &ApprovalRevokeParams {
            approval_id: approval_id.clone(),
            reason: None,
        },
        None,
    ));
    assert_eq!(revoke_error.details["reason"], json!("approval_expired"));

    let events = ws.events();
    assert!(events.iter().any(|event| {
        event.event_type == "approval.expired"
            && event.data["approval_id"] == json!(approval_id)
            && event.data["action"] == json!("assets.trash")
    }));
    let audits = ws.audit();
    assert!(
        audits
            .iter()
            .any(|entry| entry.command == "approval.expire")
    );

    // Expired approval cannot be retried by the bound request either.
    let retry = expect_api_error(data.assets_trash(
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
    assert_eq!(retry.details["reason"], json!("approval_expired"));
    let _ = (ws.clock.as_str(), view.expires_at);
}
