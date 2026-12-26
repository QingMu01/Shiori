mod common;

use common::{Fixture, McpClient, issue_session};
use serde_json::{Value, json};
use shiori_api::{
    AssetGetRequest, AssetsGetParams, CapabilityTier, ErrorCode, FieldPolicyMode,
    FieldPolicySetParams, FieldSourceKind, MetadataPatch, RevokeSessionParams, SetTierParams,
    UpdateMetadataItem, UpdateMetadataParams,
};

fn tool_ok(response: &Value) -> &Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected JSON-RPC success, got: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(false),
        "tool returned error: {result}"
    );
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
    assert_eq!(result["content"][0]["type"], json!("text"));
    let error = &result["structuredContent"]["error"];
    assert_eq!(
        error["code"],
        json!(code.as_str()),
        "unexpected error: {error}"
    );
    assert!(error["retryable"].is_boolean());
    assert!(error["details"].is_object());
    let expected_text = format!(
        "{}: {}",
        error["code"].as_str().unwrap_or(""),
        error["message"].as_str().unwrap_or("")
    );
    assert_eq!(result["content"][0]["text"], json!(expected_text));
    error.clone()
}

fn initialize_with_list_changed(client: &mut McpClient) -> Value {
    client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": { "listChanged": true } },
            "clientInfo": { "name": "test-client", "version": "1.0.0" }
        }),
    )
}

fn assert_no_pending_notification(client: &mut McpClient) {
    let ping = client.request("ping", json!({}));
    assert!(
        ping.get("method").is_none(),
        "unexpected notification before ping response: {ping}"
    );
    assert_eq!(
        ping["result"],
        json!({}),
        "expected ping response, got: {ping}"
    );
}

#[test]
fn tools_list_changed_notification_before_list_and_after_call() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "list-changed", CapabilityTier::ReadOnly);
    let session_id = session.session.session_id.clone();
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    let init = initialize_with_list_changed(&mut client);
    assert!(init["error"].is_null(), "initialize failed: {init}");
    client.write_value(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));

    let list = client.request("tools/list", json!({}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 13);
    // First list after initialize never emits a notification.
    assert_no_pending_notification(&mut client);

    // Tier change observed by tools/list: notification precedes the response.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set tier");
    client.write_value(&json!({
        "jsonrpc": "2.0",
        "id": 50,
        "method": "tools/list",
        "params": {}
    }));
    let notification = client.read_message();
    assert_eq!(notification["jsonrpc"], json!("2.0"));
    assert_eq!(
        notification["method"],
        json!("notifications/tools/list_changed")
    );
    assert!(notification.get("id").is_none());
    assert!(notification.get("params").is_none());
    let listed = client.read_message();
    assert_eq!(listed["id"], json!(50));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 15);
    // The list response becomes the new baseline: no duplicate notification.
    assert_no_pending_notification(&mut client);

    // Raising to full_content_write exposes all 21 tools with a notification.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session_id.clone(),
                tier: CapabilityTier::FullContentWrite,
            },
            None,
        )
        .expect("set tier");
    client.write_value(&json!({
        "jsonrpc": "2.0",
        "id": 51,
        "method": "tools/list",
        "params": {}
    }));
    let notification = client.read_message();
    assert_eq!(
        notification["method"],
        json!("notifications/tools/list_changed")
    );
    let listed = client.read_message();
    assert_eq!(listed["id"], json!(51));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 21);
    assert_no_pending_notification(&mut client);

    // Tier change observed by tools/call: response first, then notification.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session_id.clone(),
                tier: CapabilityTier::ReadOnly,
            },
            None,
        )
        .expect("set tier");
    let call = client.tools_call("get_job", json!({ "job_id": fixture.import_job_id }));
    tool_ok(&call);
    let notification = client.read_message();
    assert_eq!(
        notification["method"],
        json!("notifications/tools/list_changed")
    );
    assert!(notification.get("id").is_none());
    // No further notification once the baseline matches the current tier.
    let second_call = client.tools_call("get_job", json!({ "job_id": fixture.import_job_id }));
    tool_ok(&second_call);
    assert_no_pending_notification(&mut client);

    // tools/list after the notification sees the same tool set without a duplicate.
    let relisted = client.request("tools/list", json!({}));
    assert_eq!(relisted["result"]["tools"].as_array().unwrap().len(), 13);
    assert_no_pending_notification(&mut client);
    drop(client);

    // Clients that did not declare listChanged never receive notifications.
    let plain = issue_session(&mut fixture.admin, "plain-list", CapabilityTier::ReadOnly);
    let plain_id = plain.session.session_id.clone();
    let mut plain_client = McpClient::start(&fixture.runtime, &plain.token);
    plain_client.initialize_and_notify();
    let list = plain_client.request("tools/list", json!({}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 13);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: plain_id,
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set tier");
    let list = plain_client.request("tools/list", json!({}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 15);
    assert_no_pending_notification(&mut plain_client);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: plain.session.session_id.clone(),
                tier: CapabilityTier::FullContentWrite,
            },
            None,
        )
        .expect("set tier");
    let list = plain_client.request("tools/list", json!({}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 21);
    assert_no_pending_notification(&mut plain_client);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: plain.session.session_id.clone(),
                tier: CapabilityTier::ReadOnly,
            },
            None,
        )
        .expect("set tier");
    let call = plain_client.tools_call("get_job", json!({ "job_id": fixture.import_job_id }));
    tool_ok(&call);
    assert_no_pending_notification(&mut plain_client);
    drop(plain_client);
    fixture.stop();
}

#[test]
fn write_tool_schema_validation_and_revoked_precedence() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "write-validation",
        CapabilityTier::MetadataWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let asset_id = fixture.a.asset_id.clone();

    let invalid_cases: Vec<(&str, Value, &str, &str)> = vec![
        (
            "update_metadata",
            json!({ "items": [{ "asset_id": asset_id, "expected_metadata_revision": 1 }] }),
            "items[0].patch",
            "invalid_value",
        ),
        (
            "update_metadata",
            json!({ "items": [{
                "asset_id": asset_id,
                "expected_metadata_revision": 1,
                "patch": { "title": "x" },
                "revert_to": 1
            }] }),
            "items[0].patch",
            "invalid_value",
        ),
        (
            "update_metadata",
            json!({ "items": [{
                "asset_id": asset_id,
                "expected_metadata_revision": 1,
                "revert_to": 1,
                "mode": "merge"
            }] }),
            "items[0].mode",
            "invalid_value",
        ),
        (
            "update_metadata",
            json!({ "items": [{
                "asset_id": asset_id,
                "expected_metadata_revision": 1,
                "patch": { "title": "x" },
                "fields": ["title"]
            }] }),
            "items[0].fields",
            "invalid_value",
        ),
        (
            "update_metadata",
            json!({ "items": [
                { "asset_id": asset_id, "expected_metadata_revision": 1, "patch": { "title": "x" } },
                { "asset_id": fixture.b.asset_id, "expected_metadata_revision": 1, "revert_to": 1 }
            ] }),
            "items",
            "invalid_value",
        ),
        (
            "update_metadata",
            json!({
                "idempotency_key": "bad key!",
                "items": [{ "asset_id": asset_id, "expected_metadata_revision": 1, "patch": {} }]
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "update_metadata",
            json!({ "items": [] }),
            "items",
            "out_of_range",
        ),
        (
            "update_metadata",
            json!({ "bogus": true, "items": [{ "asset_id": asset_id, "expected_metadata_revision": 1, "patch": {} }] }),
            "bogus",
            "unknown_field",
        ),
        (
            "update_metadata",
            json!({ "items": [{ "asset_id": asset_id, "expected_metadata_revision": 1, "patch": "x" }] }),
            "items[0].patch",
            "invalid_type",
        ),
        (
            "update_metadata",
            json!({ "items": [{ "asset_id": asset_id, "expected_metadata_revision": 1, "revert_to": 0 }] }),
            "items[0].revert_to",
            "out_of_range",
        ),
        (
            "update_collections",
            json!({ "operations": [{ "op": "create", "name": "x", "collection_id": "y" }] }),
            "operations[0].collection_id",
            "unknown_field",
        ),
        (
            "update_collections",
            json!({ "operations": [{ "op": "rename", "collection_id": "c" }] }),
            "operations[0].name",
            "missing_field",
        ),
        (
            "update_collections",
            json!({ "operations": [{ "op": "delete" }] }),
            "operations[0].collection_id",
            "missing_field",
        ),
        (
            "update_collections",
            json!({ "operations": [{ "op": "add_members", "collection_id": "c" }] }),
            "operations[0].asset_ids",
            "missing_field",
        ),
        (
            "update_collections",
            json!({ "operations": [{ "op": "add_members", "collection_id": "c", "asset_ids": ["a"], "expected_revision": 1 }] }),
            "operations[0].expected_revision",
            "unknown_field",
        ),
        (
            "update_collections",
            json!({ "operations": [{ "op": "move", "collection_id": "c" }] }),
            "operations[0].op",
            "invalid_value",
        ),
        (
            "update_collections",
            json!({ "operations": [] }),
            "operations",
            "out_of_range",
        ),
        (
            "update_collections",
            json!({ "idempotency_key": "bad key!", "operations": [{ "op": "create", "name": "x" }] }),
            "idempotency_key",
            "invalid_value",
        ),
    ];
    for (tool, arguments, field, reason) in invalid_cases {
        let response = client.tools_call(tool, arguments);
        let error = assert_tool_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["field"], json!(field), "{tool} {error}");
        assert_eq!(error["details"]["reason"], json!(reason), "{tool} {error}");
    }

    // Valid write calls on a read_only session reach Core and are rejected by capability.
    let read_only = issue_session(
        &mut fixture.admin,
        "read-only-write",
        CapabilityTier::ReadOnly,
    );
    let mut read_only_client = McpClient::start(&fixture.runtime, &read_only.token);
    read_only_client.initialize_and_notify();
    let response = read_only_client.tools_call(
        "update_metadata",
        json!({ "items": [{ "asset_id": fixture.a.asset_id, "expected_metadata_revision": 1, "patch": { "title": "x" } }] }),
    );
    let error = assert_tool_error(&response, ErrorCode::CapabilityRequired);
    assert_eq!(error["details"]["required_tier"], json!("metadata_write"));
    assert_eq!(error["details"]["present_tier"], json!("read_only"));
    assert_eq!(error["details"]["method"], json!("assets.update_metadata"));
    let response = read_only_client.tools_call(
        "update_collections",
        json!({ "operations": [{ "op": "create", "name": "x" }] }),
    );
    let error = assert_tool_error(&response, ErrorCode::CapabilityRequired);
    assert_eq!(error["details"]["method"], json!("collections.update"));
    drop(read_only_client);

    // Revoked sessions report unauthenticated for every mapped write tool,
    // even with invalid arguments, while unknown tool names stay adapter-side.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    for (tool, args) in [
        ("update_metadata", json!({ "bogus": true })),
        ("update_collections", json!({})),
    ] {
        let response = client.tools_call(tool, args);
        let error = assert_tool_error(&response, ErrorCode::Unauthenticated);
        assert_eq!(error["message"], json!("session revoked"));
        assert_eq!(error["details"]["reason"], json!("session_revoked"));
    }
    for tool in ["export_asset", "update_tags"] {
        let response = client.tools_call(tool, json!({ "bogus": true }));
        let error = assert_tool_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["reason"], json!("unknown_tool"));
        assert_eq!(error["details"]["tool"], json!(tool));
    }
    drop(client);
    fixture.stop();
}

fn assert_property_descriptions(schema: &Value, path: &str) {
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (key, child) in properties {
            let child_path = format!("{path}.{key}");
            let description = child
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_else(|| panic!("{child_path} missing description: {child}"));
            assert!(
                !description.trim().is_empty(),
                "{child_path} has empty description"
            );
            assert_property_descriptions(child, &child_path);
        }
    }
    if let Some(items) = schema.get("items") {
        assert_property_descriptions(items, &format!("{path}[]"));
    }
}

#[test]
fn tool_schemas_document_properties_and_metadata_patch_misuse_reaches_core() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "schema-descriptions",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    let tools = listed["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 21);
    let by_name = |name: &str| -> &Value {
        tools
            .iter()
            .find(|tool| tool["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing tool {name}"))
    };
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert_property_descriptions(&tool["inputSchema"], name);
    }

    let update = by_name("update_metadata");
    let update_props = update["inputSchema"]["properties"]
        .as_object()
        .expect("update_metadata properties");
    for key in [
        "dry_run",
        "atomic",
        "approval_id",
        "candidate_set_id",
        "idempotency_key",
        "items",
    ] {
        assert!(
            update_props[key]["description"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty()),
            "update_metadata.{key} needs a description"
        );
    }
    let item_props = update_props["items"]["items"]["properties"]
        .as_object()
        .expect("update_metadata item properties");
    for key in [
        "index",
        "asset_id",
        "expected_metadata_revision",
        "expected_version",
        "mode",
        "patch",
        "revert_to",
        "fields",
    ] {
        assert!(
            item_props[key]["description"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty()),
            "update_metadata item.{key} needs a description"
        );
    }
    let patch = &item_props["patch"];
    // Patch stays an unconstrained object so Core keeps returning per-item errors.
    assert_eq!(patch["type"], json!("object"));
    assert!(patch.get("additionalProperties").is_none());
    assert!(patch.get("required").is_none());
    assert!(patch.get("properties").is_none());
    let patch_description = patch["description"].as_str().expect("patch description");
    for needle in [
        "title",
        "summary",
        "description",
        "category",
        "series",
        "notes",
        "applicable_scenes",
        "avoid_scenes",
        "tags_add",
        "tags_remove",
        "relations_add",
        "relations_remove",
        "variant_of",
        "alternative_to",
        "references",
        "collections",
        "update_collections",
    ] {
        assert!(
            patch_description.contains(needle),
            "patch description missing {needle}: {patch_description}"
        );
    }
    assert!(
        patch_description.contains("tags and relations can only be changed through")
            || patch_description.contains("Tags and relations can ONLY be changed through"),
        "patch description must explain tag/relation deltas: {patch_description}"
    );
    assert!(
        update_props["candidate_set_id"]["description"]
            .as_str()
            .unwrap()
            .contains("candidate"),
        "candidate_set_id description should explain candidate mode"
    );
    assert!(
        item_props["fields"]["description"]
            .as_str()
            .unwrap()
            .contains("revert_to"),
        "fields description should mention revert_to"
    );

    // Core tools carry key descriptions for the most misused parameters.
    let search = by_name("search_assets");
    let search_props = &search["inputSchema"]["properties"];
    assert!(
        search_props["filters"]["properties"]["tags"]["description"]
            .as_str()
            .unwrap()
            .contains("all listed tags")
    );
    assert!(
        search_props["filters"]["properties"]["missing_fields"]["description"]
            .as_str()
            .unwrap()
            .contains("absent")
    );
    assert!(
        search_props["preview"]["properties"]["inline"]["description"]
            .as_str()
            .unwrap()
            .contains("inline")
    );
    assert!(
        by_name("get_previews")["inputSchema"]["properties"]["kind"]["description"]
            .as_str()
            .unwrap()
            .contains("model")
    );
    assert!(
        by_name("export_assets")["inputSchema"]["properties"]["spec"]["properties"]["mode"]
            ["description"]
            .as_str()
            .unwrap()
            .contains("timed_frames")
    );
    assert!(
        by_name("update_collections")["inputSchema"]["properties"]["operations"]["items"]
            ["properties"]["op"]["description"]
            .as_str()
            .unwrap()
            .contains("create")
    );
    assert!(
        by_name("inspect_content")["inputSchema"]["properties"]["action"]["description"]
            .as_str()
            .unwrap()
            .contains("audition")
    );
    assert!(
        by_name("find_similar")["inputSchema"]["properties"]["reference"]["description"]
            .as_str()
            .unwrap()
            .contains("candidate")
    );

    // Misused patch keys remain per-item Core errors with actionable messages.
    for (field, patch, hint) in [
        ("tags", json!({ "tags": ["甲"] }), "tags_add"),
        ("relations", json!({ "relations": [] }), "relations_add"),
        (
            "collections",
            json!({ "collections": [] }),
            "collections.update",
        ),
        (
            "sha256",
            json!({ "sha256": "abc" }),
            "unknown field `sha256`",
        ),
    ] {
        let response = client.tools_call(
            "update_metadata",
            json!({
                "items": [{
                    "asset_id": fixture.a.asset_id,
                    "expected_metadata_revision": 1,
                    "patch": patch
                }]
            }),
        );
        let result = tool_ok(&response);
        let error = &result["structuredContent"]["items"][0]["error"];
        assert_eq!(error["code"], json!("invalid_request"), "{field}: {error}");
        assert_eq!(error["details"]["field"], json!(field));
        assert_eq!(error["details"]["reason"], json!("field_not_writable"));
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains(hint),
            "message for {field} should mention {hint}: {message}"
        );
    }
    drop(client);
    fixture.stop();
}

#[test]
fn update_metadata_merge_fill_missing_revert_dry_run_and_atomic() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "metadata-writer",
        CapabilityTier::MetadataWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let a = fixture.a.asset_id.clone();
    let b = fixture.b.asset_id.clone();
    let c = fixture.c.asset_id.clone();
    let d = fixture.d.asset_id.clone();
    let assert_a = |fixture: &mut Fixture, revision: u64| -> shiori_api::AssetView {
        let view = fixture
            .admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: a.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .expect("assets.get")
            .items
            .remove(0)
            .asset
            .expect("asset");
        assert_eq!(view.metadata_revision, revision);
        view
    };

    // dry_run + fill_missing reports would_update with skipped_fields and no write.
    let response = client.tools_call(
        "update_metadata",
        json!({
            "dry_run": true,
            "items": [{
                "asset_id": a,
                "expected_metadata_revision": 1,
                "mode": "fill_missing",
                "patch": { "summary": "新摘要", "category": "特效", "series": "系列A" }
            }]
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["atomic"], json!(false));
    assert_eq!(structured["status"], json!("succeeded"));
    assert_eq!(structured["success_count"], json!(1));
    assert_eq!(structured["failure_count"], json!(0));
    let item = &structured["items"][0];
    assert_eq!(item["ok"], json!(true));
    assert_eq!(item["applied"], json!(false));
    assert_eq!(item["status"], json!("would_update"));
    assert_eq!(item["changed_fields"], json!(["category", "series"]));
    assert_eq!(item["skipped_fields"], json!(["summary"]));
    assert_eq!(item["metadata_revision"], json!(1));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("dry_run=true atomic=false status=succeeded success=1 failure=0"));
    assert!(text.contains(&format!(
        "[0] {a} would_update applied=false revision=1 changed=[category,series] skipped=[summary]"
    )));
    assert!(assert_a(&mut fixture, 1).metadata.fields.series.is_none());

    // merge writes the change and increments the revision.
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [{
                "asset_id": a,
                "expected_metadata_revision": 1,
                "patch": { "series": "系列A", "notes": "备注", "tags_add": ["新标签"] }
            }]
        }),
    );
    let result = tool_ok(&response);
    let item = &result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("updated"));
    assert_eq!(item["applied"], json!(true));
    assert_eq!(item["metadata_revision"], json!(2));
    assert_eq!(item["changed_fields"], json!(["series", "notes", "tags"]));
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("changed=[series,notes,tags]")
    );
    let view = assert_a(&mut fixture, 2);
    assert_eq!(view.metadata.fields.series.as_deref(), Some("系列A"));
    assert_eq!(view.metadata.fields.notes.as_deref(), Some("备注"));
    assert!(view.metadata.fields.tags.contains(&"新标签".to_string()));

    // fill_missing skips existing values, then becomes unchanged when all are filled.
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [{
                "asset_id": a,
                "expected_metadata_revision": 2,
                "mode": "fill_missing",
                "patch": { "summary": "新摘要", "series": "其他系列", "category": "新分类" }
            }]
        }),
    );
    let result = tool_ok(&response);
    let item = &result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("updated"));
    assert_eq!(item["metadata_revision"], json!(3));
    assert_eq!(item["changed_fields"], json!(["category"]));
    assert_eq!(item["skipped_fields"], json!(["summary", "series"]));
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [{
                "asset_id": a,
                "expected_metadata_revision": 3,
                "mode": "fill_missing",
                "patch": { "summary": "新摘要", "series": "其他系列", "category": "新分类" }
            }]
        }),
    );
    let result = tool_ok(&response);
    let item = &result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("unchanged"));
    assert_eq!(item["applied"], json!(false));
    assert_eq!(item["changed_fields"], json!([]));
    assert_eq!(item["metadata_revision"], json!(3));

    // Revert restores the earlier (missing) values and writes a new revision.
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [{
                "asset_id": a,
                "expected_metadata_revision": 3,
                "revert_to": 1,
                "fields": ["category", "series"]
            }]
        }),
    );
    let result = tool_ok(&response);
    let item = &result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("updated"));
    assert_eq!(item["metadata_revision"], json!(4));
    assert_eq!(item["changed_fields"], json!(["category", "series"]));
    let view = assert_a(&mut fixture, 4);
    assert!(view.metadata.fields.category.is_none());
    assert!(view.metadata.fields.series.is_none());

    // Stale revision and stale version failures include current values in text.
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [
                { "asset_id": b, "expected_metadata_revision": 99, "patch": { "series": "X" } },
                { "asset_id": b, "expected_metadata_revision": 1, "expected_version": fixture.a.version_id, "patch": { "series": "X" } }
            ]
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["status"], json!("failed"));
    assert_eq!(structured["success_count"], json!(0));
    assert_eq!(structured["failure_count"], json!(2));
    let stale_revision = &structured["items"][0];
    assert_eq!(stale_revision["error"]["code"], json!("stale_revision"));
    assert_eq!(
        stale_revision["error"]["details"]["current"]["metadata_revision"],
        json!(1)
    );
    let stale_version = &structured["items"][1];
    assert_eq!(stale_version["error"]["code"], json!("stale_version"));
    assert_eq!(
        stale_version["error"]["details"]["current"]["current_version_id"],
        json!(fixture.b.version_id)
    );
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!(
        "[0] {b} failed stale_revision: metadata revision changed current_revision=1"
    )));
    assert!(text.contains(&format!(
        "[1] {b} failed stale_version: asset version changed current_version={}",
        fixture.b.version_id
    )));

    // Human/admin written values are protected from AI overwrites.
    fixture
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: b.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("管理员标题".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("admin update");
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [{ "asset_id": b, "expected_metadata_revision": 2, "patch": { "title": "AI标题" } }]
        }),
    );
    let result = tool_ok(&response);
    let error = &result["structuredContent"]["items"][0]["error"];
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["details"]["reason"], json!("human_value_protected"));
    assert_eq!(error["details"]["fields"], json!(["title"]));
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("failed conflict: human_value_protected fields=[title]")
    );

    // Field policy restrictions are reported per item.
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
        .expect("set field policy");
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [{ "asset_id": c, "expected_metadata_revision": 1, "patch": { "notes": "blocked" } }]
        }),
    );
    let result = tool_ok(&response);
    let error = &result["structuredContent"]["items"][0]["error"];
    assert_eq!(error["code"], json!("out_of_scope"));
    assert_eq!(error["details"]["reason"], json!("field_restricted"));
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("failed out_of_scope: field_restricted")
    );

    // Unknown patch fields are per-item invalid_request rather than adapter errors.
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [{ "asset_id": d, "expected_metadata_revision": 1, "patch": { "collections": ["x"] } }]
        }),
    );
    let result = tool_ok(&response);
    let error = &result["structuredContent"]["items"][0]["error"];
    assert_eq!(error["code"], json!("invalid_request"));
    assert_eq!(error["details"]["reason"], json!("field_not_writable"));
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("failed invalid_request: field_not_writable")
    );

    // Atomic batches abort with a top-level conflict and leave no changes.
    let response = client.tools_call(
        "update_metadata",
        json!({
            "atomic": true,
            "items": [
                { "asset_id": c, "expected_metadata_revision": 1, "patch": { "series": "原子" } },
                { "asset_id": d, "expected_metadata_revision": 99, "patch": { "series": "原子" } }
            ]
        }),
    );
    let error = assert_tool_error(&response, ErrorCode::Conflict);
    assert_eq!(error["message"], json!("atomic batch aborted"));
    assert_eq!(error["details"]["reason"], json!("atomic_batch_aborted"));
    let failures = error["details"]["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0]["item_index"], json!(1));
    assert_eq!(failures[0]["asset_id"], json!(d));
    assert_eq!(failures[0]["error"]["code"], json!("stale_revision"));
    let c_view = fixture
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: c.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items
        .remove(0)
        .asset
        .expect("asset");
    assert_eq!(c_view.metadata_revision, 1);
    assert!(c_view.metadata.fields.series.is_none());

    // Idempotency replay returns the recorded result without a second revision,
    // and forwards raw patch content such as relations_add.
    let request = json!({
        "idempotency_key": "idem-1",
        "items": [{
            "asset_id": d,
            "expected_metadata_revision": 1,
            "patch": {
                "series": "幂等",
                "relations_add": [{ "kind": "references", "asset_id": a }]
            }
        }]
    });
    let first = client.tools_call("update_metadata", request.clone());
    let first = tool_ok(&first);
    assert_eq!(
        first["structuredContent"]["items"][0]["status"],
        json!("updated")
    );
    assert_eq!(
        first["structuredContent"]["items"][0]["metadata_revision"],
        json!(2)
    );
    assert_eq!(
        first["structuredContent"]["items"][0]["changed_fields"],
        json!(["series", "relations"])
    );
    let replay = client.tools_call("update_metadata", request);
    let replay = tool_ok(&replay);
    assert_eq!(replay["structuredContent"], first["structuredContent"]);
    let d_view = fixture
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: d.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items
        .remove(0)
        .asset
        .expect("asset");
    assert_eq!(d_view.metadata_revision, 2);
    assert_eq!(d_view.metadata.fields.relations.len(), 1);
    assert_eq!(d_view.metadata.fields.relations[0].asset_id, a);
    let relation_source = d_view
        .metadata
        .field_sources
        .get("relations")
        .expect("relations source");
    assert_eq!(
        relation_source.review_status,
        Some(shiori_api::ReviewStatus::Unreviewed)
    );

    drop(client);
    fixture.stop();
}

#[test]
fn update_collections_operations_errors_and_atomic_abort() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "collections-writer",
        CapabilityTier::MetadataWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let a = fixture.a.asset_id.clone();
    let b = fixture.b.asset_id.clone();
    let c = fixture.c.asset_id.clone();

    // dry_run create does not allocate an ID or write.
    let response = client.tools_call(
        "update_collections",
        json!({ "dry_run": true, "operations": [{ "op": "create", "name": "特效" }] }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["status"], json!("succeeded"));
    let operation = &structured["operations"][0];
    assert_eq!(operation["op"], json!("create"));
    assert_eq!(operation["status"], json!("would_apply"));
    assert!(operation.get("collection_id").is_none());
    assert!(operation.get("revision").is_none());
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("create - would_apply")
    );

    // Real create, duplicate name error, membership add/unchanged/partial.
    let response = client.tools_call(
        "update_collections",
        json!({ "operations": [{ "op": "create", "name": "特效", "description": "特效集合" }] }),
    );
    let result = tool_ok(&response);
    let collection_id = result["structuredContent"]["operations"][0]["collection_id"]
        .as_str()
        .expect("collection id")
        .to_string();
    assert_eq!(
        result["structuredContent"]["operations"][0]["revision"],
        json!(1)
    );
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("create {collection_id} applied revision=1"))
    );

    let response = client.tools_call(
        "update_collections",
        json!({ "operations": [{ "op": "create", "name": "特效" }] }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["status"], json!("failed"));
    let error = &structured["operations"][0]["error"];
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["details"]["reason"], json!("collection_name_exists"));
    assert_eq!(error["details"]["current"]["name"], json!("特效"));
    assert_eq!(error["details"]["current"]["revision"], json!(1));
    assert!(result["content"][0]["text"].as_str().unwrap().contains(
        "create failed conflict: collection_name_exists current_name=特效 current_revision=1"
    ));

    let response = client.tools_call(
        "update_collections",
        json!({
            "idempotency_key": "col-add-1",
            "operations": [{
                "op": "add_members",
                "collection_id": collection_id,
                "asset_ids": [a, b]
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("applied"));
    assert_eq!(operation["revision"], json!(2));
    assert_eq!(operation["added"], json!([a, b]));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!(
        "[0] add_members {collection_id} applied revision=2 added=2 removed=0 unchanged=0"
    )));
    // Membership changes advance each member's metadata revision.
    let a_view = fixture
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items
        .remove(0)
        .asset
        .expect("asset");
    assert_eq!(a_view.metadata_revision, 2);
    assert_eq!(
        a_view.metadata.fields.collections,
        vec![collection_id.clone()]
    );

    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "add_members",
                "collection_id": collection_id,
                "asset_ids": [a, b]
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("unchanged"));
    assert_eq!(operation["revision"], json!(2));
    assert_eq!(operation["unchanged"], json!([a, b]));
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("added=0 removed=0 unchanged=2")
    );

    let missing_asset = "018f4c2a-0000-7000-8000-000000000099";
    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "add_members",
                "collection_id": collection_id,
                "asset_ids": [c, missing_asset]
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["ok"], json!(true));
    assert_eq!(operation["status"], json!("partial"));
    assert_eq!(operation["added"], json!([c]));
    let failed = operation["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["asset_id"], json!(missing_asset));
    assert_eq!(failed[0]["error"]["code"], json!("not_found"));
    assert_eq!(result["structuredContent"]["status"], json!("succeeded"));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!("failed=[{missing_asset}:not_found]")));

    // Rename and stale revision hint.
    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "rename",
                "collection_id": collection_id,
                "name": "新特效",
                "description": "更新描述",
                "expected_revision": 3
            }]
        }),
    );
    let result = tool_ok(&response);
    assert_eq!(
        result["structuredContent"]["operations"][0]["revision"],
        json!(4)
    );
    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "rename",
                "collection_id": collection_id,
                "name": "旧名称",
                "expected_revision": 3
            }]
        }),
    );
    let result = tool_ok(&response);
    let error = &result["structuredContent"]["operations"][0]["error"];
    assert_eq!(error["code"], json!("stale_revision"));
    assert_eq!(error["details"]["current"]["name"], json!("新特效"));
    assert_eq!(error["details"]["current"]["revision"], json!(4));
    assert!(result["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("rename failed stale_revision: collection revision changed current_name=新特效 current_revision=4"));

    // Remove and delete update member metadata and hide the collection.
    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{ "op": "remove_members", "collection_id": collection_id, "asset_ids": [a] }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["removed"], json!([a]));
    assert_eq!(operation["revision"], json!(5));
    let a_view = fixture
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items
        .remove(0)
        .asset
        .expect("asset");
    assert_eq!(a_view.metadata_revision, 3);
    assert!(a_view.metadata.fields.collections.is_empty());

    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{ "op": "delete", "collection_id": collection_id, "expected_revision": 5 }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["op"], json!("delete"));
    assert_eq!(operation["ok"], json!(true));
    assert_eq!(operation["status"], json!("applied"));
    let listed = fixture
        .admin
        .collections_list(&shiori_api::CollectionsListParams {
            collection_ids: None,
        })
        .expect("collections.list");
    assert!(listed.collections.is_empty());

    // Atomic abort reports failures and leaves valid operations unapplied.
    let response = client.tools_call(
        "update_collections",
        json!({
            "atomic": true,
            "operations": [
                { "op": "create", "name": "原子集合" },
                { "op": "rename", "collection_id": "018f4c2a-0000-7000-8000-000000000099", "name": "x" }
            ]
        }),
    );
    let error = assert_tool_error(&response, ErrorCode::Conflict);
    assert_eq!(error["message"], json!("atomic batch aborted"));
    assert_eq!(error["details"]["reason"], json!("atomic_batch_aborted"));
    let failures = error["details"]["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0]["item_index"], json!(1));
    assert_eq!(
        failures[0]["collection_id"],
        json!("018f4c2a-0000-7000-8000-000000000099")
    );
    assert_eq!(failures[0]["error"]["code"], json!("not_found"));
    let listed = fixture
        .admin
        .collections_list(&shiori_api::CollectionsListParams {
            collection_ids: None,
        })
        .expect("collections.list");
    assert!(listed.collections.is_empty());

    drop(client);
    fixture.stop();
}

#[test]
fn search_filters_and_facets_cover_stage_two_fields() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "stage2-search",
        CapabilityTier::MetadataWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let a = fixture.a.asset_id.clone();
    let b = fixture.b.asset_id.clone();

    let created = client.tools_call(
        "update_collections",
        json!({ "operations": [{ "op": "create", "name": "精选合集" }] }),
    );
    let result = tool_ok(&created);
    let collection_id = result["structuredContent"]["operations"][0]["collection_id"]
        .as_str()
        .unwrap()
        .to_string();
    let added = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "add_members",
                "collection_id": collection_id,
                "asset_ids": [a, b]
            }]
        }),
    );
    tool_ok(&added);

    let updated = client.tools_call(
        "update_metadata",
        json!({
            "items": [{ "asset_id": a, "expected_metadata_revision": 2, "patch": { "series": "系列A" } }]
        }),
    );
    tool_ok(&updated);

    let response = client.tools_call(
        "search_assets",
        json!({ "filters": { "collection_ids": [collection_id] } }),
    );
    let result = tool_ok(&response);
    let items = result["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .all(|item| item["series"].is_null() || item["series"] == json!("系列A"))
    );

    let response = client.tools_call(
        "search_assets",
        json!({
            "filters": {
                "collection_ids": [collection_id],
                "series": "系列A",
                "missing_fields": ["notes", "relations"]
            }
        }),
    );
    let result = tool_ok(&response);
    let items = result["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["asset_id"], json!(a));
    assert_eq!(items[0]["series"], json!("系列A"));
    let card_text = result["content"][1]["text"].as_str().unwrap();
    assert!(card_text.contains("series: 系列A"));

    // Missing-field key-set pagination visits every remaining asset once.
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({
            "limit": 1,
            "filters": { "missing_fields": ["series", "relations", "collections"] }
        });
        if let Some(cursor) = &cursor {
            args["cursor"] = json!(cursor);
        }
        let response = client.tools_call("search_assets", args);
        let result = tool_ok(&response);
        let structured = &result["structuredContent"];
        for item in structured["items"].as_array().unwrap() {
            seen.push(item["asset_id"].as_str().unwrap().to_string());
        }
        if !structured["has_more"].as_bool().unwrap() {
            break;
        }
        cursor = structured["next_cursor"].as_str().map(str::to_string);
        assert!(cursor.is_some());
    }
    assert_eq!(seen.len(), 2);
    assert_ne!(seen[0], seen[1]);
    assert!(!seen.contains(&a));
    assert!(!seen.contains(&b));

    let facets = client.tools_call(
        "list_facets",
        json!({ "fields": ["series", "collection", "completeness"] }),
    );
    let result = tool_ok(&facets);
    let fields = result["structuredContent"]["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 3);
    let by_name = |name: &str| -> &Value {
        fields
            .iter()
            .find(|field| field["name"] == json!(name))
            .expect("facet field")
    };
    let series_values = by_name("series")["values"].as_array().unwrap();
    assert!(
        series_values
            .iter()
            .any(|value| value["value"] == json!("系列A") && value["count"] == json!(1))
    );
    let collection_values = by_name("collection")["values"].as_array().unwrap();
    let collection = collection_values
        .iter()
        .find(|value| value["value"] == json!(collection_id))
        .expect("collection facet");
    assert_eq!(collection["aliases"], json!(["精选合集"]));
    assert_eq!(collection["count"], json!(2));
    let completeness = by_name("completeness")["values"].as_array().unwrap();
    assert!(
        completeness
            .iter()
            .any(|value| value["value"] == json!("collections"))
    );

    drop(client);
    fixture.stop();
}
