use super::support::*;
use super::*;

#[test]
fn malformed_content_tool_arguments_return_invalid_request() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-malformed",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let a = fixture.a.asset_id.clone();
    let v1 = fixture.a.version_id.clone();
    let root = fixture.root_id.clone();

    let cases: Vec<(&str, Value, &str, &str)> = vec![
        (
            "import_assets",
            json!({ "draft_id": "d", "idempotency_key": "bad key!" }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "import_assets",
            json!({ "bogus": true }),
            "bogus",
            "unknown_field",
        ),
        (
            "import_assets",
            json!({ "root_id": root, "manifest": "x" }),
            "manifest",
            "invalid_type",
        ),
        (
            "import_assets",
            json!({ "root_id": root, "manifest": {} }),
            "manifest.items",
            "missing_field",
        ),
        (
            "import_assets",
            json!({ "root_id": root, "manifest": { "items": [] } }),
            "manifest.items",
            "out_of_range",
        ),
        (
            "import_assets",
            json!({
                "root_id": root,
                "manifest": { "items": [{}] },
                "preview_options": { "columns": 17 }
            }),
            "preview_options.columns",
            "out_of_range",
        ),
        (
            "import_assets",
            json!({ "draft_id": "d", "dry_run": true }),
            "dry_run",
            "invalid_value",
        ),
        (
            "import_assets",
            json!({
                "root_id": root,
                "upload_id": "u",
                "manifest": { "items": [{}] }
            }),
            "upload_id",
            "invalid_value",
        ),
        (
            "import_assets",
            json!({ "manifest": { "items": [{}] } }),
            "root_id",
            "missing_field",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "source": "a/upward_burst.png",
                "frame_structure": "bad"
            }),
            "frame_structure",
            "invalid_type",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "source": "a/upward_burst.png",
                "frame_structure": { "mode": "single" },
                "reuse_frame_structure": true
            }),
            "reuse_frame_structure",
            "conflicting_frame_structure_options",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "source": "a/upward_burst.png"
            }),
            "root_id",
            "missing_field",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "upload_id": "u",
                "source": "a/upward_burst.png"
            }),
            "upload_id",
            "invalid_value",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "source": "a/upward_burst.png",
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "replace_asset_content",
            json!({ "asset_id": a, "root_id": root, "source": "a/upward_burst.png" }),
            "expected_version",
            "missing_field",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "source": "a/upward_burst.png",
                "files": [{ "role": "primary", "source": "x" }]
            }),
            "files[0].role",
            "invalid_value",
        ),
        (
            "set_frame_structure",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "frame_structure": "bad"
            }),
            "frame_structure",
            "invalid_type",
        ),
        (
            "set_frame_structure",
            json!({ "asset_id": a, "expected_version": v1 }),
            "frame_structure",
            "missing_field",
        ),
        (
            "set_frame_structure",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "frame_structure": {},
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "set_frame_structure",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "frame_structure": {},
                "bogus": true
            }),
            "bogus",
            "unknown_field",
        ),
        (
            "move_assets",
            json!({ "items": [{ "asset_id": a }] }),
            "items[0].placement",
            "missing_field",
        ),
        (
            "move_assets",
            json!({
                "items": [{ "asset_id": a, "placement": { "path": "/x" } }],
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "move_assets",
            json!({ "items": [{ "asset_id": a, "placement": "bad" }] }),
            "items[0].placement",
            "invalid_type",
        ),
        (
            "move_assets",
            json!({ "items": [{ "asset_id": a, "placement": {} }] }),
            "items[0].placement.path",
            "missing_field",
        ),
        (
            "move_assets",
            json!({ "items": [] }),
            "items",
            "out_of_range",
        ),
        (
            "move_assets",
            json!({
                "items": [{
                    "asset_id": a,
                    "placement": { "path": "/x" },
                    "bogus": true
                }]
            }),
            "items[0].bogus",
            "unknown_field",
        ),
        (
            "delete_assets",
            json!({ "items": [{}] }),
            "items[0].asset_id",
            "missing_field",
        ),
        (
            "delete_assets",
            json!({ "items": [{ "asset_id": a, "expected_version": 1 }] }),
            "items[0].expected_version",
            "invalid_type",
        ),
        (
            "delete_assets",
            json!({ "items": [] }),
            "items",
            "out_of_range",
        ),
        (
            "delete_assets",
            json!({
                "items": [{ "asset_id": a }],
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "restore_assets",
            json!({ "items": [{}] }),
            "items[0].asset_id",
            "missing_field",
        ),
        (
            "restore_assets",
            json!({
                "items": [{
                    "asset_id": a,
                    "placement": { "path": "/x" },
                    "bogus": true
                }]
            }),
            "items[0].bogus",
            "unknown_field",
        ),
        (
            "restore_assets",
            json!({
                "items": [{
                    "asset_id": a,
                    "placement": { "path": 1 }
                }]
            }),
            "items[0].placement.path",
            "invalid_type",
        ),
        (
            "restore_assets",
            json!({
                "items": [{ "asset_id": a }],
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
    ];
    for (tool, arguments, field, reason) in cases {
        let response = client.tools_call(tool, arguments);
        let error = assert_tool_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["field"], json!(field), "{tool} {error}");
        assert_eq!(error["details"]["reason"], json!(reason), "{tool} {error}");
    }

    drop(client);
    fixture.stop();
}
