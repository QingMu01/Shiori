mod common;

use common::{Fixture, McpClient, issue_session};
use serde_json::{Value, json};
use shiori_api::{
    ApprovalDecideParams, ApprovalDecision, ApprovalPolicySetParams, CapabilityTier, ErrorCode,
    FieldPolicyMode, FieldPolicySetParams, FieldSourceKind,
};

fn tool_ok(response: &Value) -> &Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected JSON-RPC success, got: {response}"
    );
    let result = &response["result"];
    assert_eq!(result["isError"], json!(false), "tool error: {result}");
    result
}

fn assert_tool_error(response: &Value, code: ErrorCode) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected tool error result, got JSON-RPC error: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(true),
        "expected tool error: {result}"
    );
    let error = result["structuredContent"]["error"].clone();
    assert_eq!(error["code"], json!(code.as_str()), "{error}");
    error
}

#[test]
fn update_metadata_and_delete_assets_approval_ids_are_forwarded() {
    let mut fixture = Fixture::setup();
    fixture
        .admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let session = issue_session(
        &mut fixture.admin,
        "approval-tools",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "approval-test", "version": "1.0.0" }
        }),
    );

    // Invalid approval_id type is rejected by schema validation before Core.
    let invalid = assert_tool_error(
        &client.tools_call(
            "update_metadata",
            json!({
                "approval_id": 123,
                "items": [{
                    "asset_id": fixture.d.asset_id,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "x"}
                }]
            }),
        ),
        ErrorCode::InvalidRequest,
    );
    assert_eq!(invalid["details"]["field"], json!("approval_id"));
    assert_eq!(invalid["details"]["reason"], json!("invalid_type"));

    // Restricted-field failure returns approval details through structuredContent.
    let denied = client.tools_call(
        "update_metadata",
        json!({
            "items": [{
                "asset_id": fixture.d.asset_id,
                "expected_metadata_revision": 1,
                "patch": {"notes": "blocked"}
            }]
        }),
    );
    let denied_result = tool_ok(&denied);
    let item_error = &denied_result["structuredContent"]["items"][0]["error"];
    assert_eq!(item_error["code"], json!("out_of_scope"));
    assert_eq!(item_error["details"]["reason"], json!("field_restricted"));
    assert_eq!(item_error["details"]["approval_required"], json!(true));
    assert_eq!(
        item_error["details"]["approval_action"],
        json!("assets.update_metadata")
    );
    let approval_id = item_error["details"]["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    assert!(item_error["details"]["expires_at"].is_string());

    // dry_run + approval_id is rejected by Core and passed through.
    let dry_error = assert_tool_error(
        &client.tools_call(
            "update_metadata",
            json!({
                "dry_run": true,
                "approval_id": approval_id,
                "items": [{
                    "asset_id": fixture.d.asset_id,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "blocked"}
                }]
            }),
        ),
        ErrorCode::InvalidRequest,
    );
    assert_eq!(dry_error["details"]["field"], json!("approval_id"));
    assert_eq!(
        dry_error["details"]["reason"],
        json!("not_allowed_with_dry_run")
    );

    fixture
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve metadata");
    let approved = client.tools_call(
        "update_metadata",
        json!({
            "approval_id": approval_id,
            "items": [{
                "asset_id": fixture.d.asset_id,
                "expected_metadata_revision": 1,
                "patch": {"notes": "blocked"}
            }]
        }),
    );
    let approved_result = tool_ok(&approved);
    assert_eq!(
        approved_result["structuredContent"]["status"],
        json!("succeeded")
    );
    assert_eq!(
        approved_result["structuredContent"]["items"][0]["status"],
        json!("updated")
    );

    // Bulk delete threshold: dry_run hint, rejected formal call, bound retry.
    fixture
        .admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(0),
                approval_ttl_seconds: None,
                restricted_field_approval: None,
                max_pending_per_session: None,
            },
            None,
        )
        .expect("threshold 0");
    let dry = client.tools_call(
        "delete_assets",
        json!({
            "dry_run": true,
            "items": [{"asset_id": fixture.c.asset_id}]
        }),
    );
    let dry_result = tool_ok(&dry);
    assert_eq!(
        dry_result["structuredContent"]["approval_required"],
        json!(true)
    );
    assert_eq!(
        dry_result["structuredContent"]["approval_action"],
        json!("assets.trash")
    );
    assert_eq!(dry_result["structuredContent"]["threshold"], json!(0));
    assert_eq!(dry_result["structuredContent"]["planned_changes"], json!(1));
    assert!(dry_result["structuredContent"]["preview_digest"].is_string());
    let dry_text = dry_result["content"][0]["text"].as_str().unwrap();
    assert!(dry_text.contains("approval_required=true"));
    assert!(dry_text.contains("policy=bulk_delete_threshold"));

    let rejected = assert_tool_error(
        &client.tools_call(
            "delete_assets",
            json!({"items": [{"asset_id": fixture.c.asset_id}]}),
        ),
        ErrorCode::OutOfScope,
    );
    assert_eq!(rejected["details"]["reason"], json!("approval_required"));
    assert_eq!(
        rejected["details"]["approval_action"],
        json!("assets.trash")
    );
    let trash_approval = rejected["details"]["approval_id"]
        .as_str()
        .expect("trash approval")
        .to_string();
    assert!(rejected["details"]["preview_digest"].is_string());

    // Schema validation for delete_assets approval_id type.
    let invalid_delete = assert_tool_error(
        &client.tools_call(
            "delete_assets",
            json!({"approval_id": true, "items": [{"asset_id": fixture.c.asset_id}]}),
        ),
        ErrorCode::InvalidRequest,
    );
    assert_eq!(invalid_delete["details"]["field"], json!("approval_id"));
    assert_eq!(invalid_delete["details"]["reason"], json!("invalid_type"));

    fixture
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: trash_approval.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve trash");
    let dry_with_id = assert_tool_error(
        &client.tools_call(
            "delete_assets",
            json!({
                "dry_run": true,
                "approval_id": trash_approval,
                "items": [{"asset_id": fixture.c.asset_id}]
            }),
        ),
        ErrorCode::InvalidRequest,
    );
    assert_eq!(
        dry_with_id["details"]["reason"],
        json!("not_allowed_with_dry_run")
    );
    let trashed = client.tools_call(
        "delete_assets",
        json!({
            "approval_id": trash_approval,
            "items": [{"asset_id": fixture.c.asset_id}]
        }),
    );
    let trashed_result = tool_ok(&trashed);
    assert_eq!(
        trashed_result["structuredContent"]["status"],
        json!("succeeded")
    );
    assert_eq!(
        trashed_result["structuredContent"]["items"][0]["status"],
        json!("trashed")
    );
}
