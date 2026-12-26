mod common;

use common::{Fixture, McpClient, issue_session};
use serde_json::{Value, json};
use shiori_api::CapabilityTier;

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

#[test]
fn update_collections_reports_name_in_results_and_text() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "collections-name-writer",
        CapabilityTier::MetadataWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let asset_id = fixture.a.asset_id.clone();

    // Dry-run create exposes the normalized name in structuredContent and text.
    let response = client.tools_call(
        "update_collections",
        json!({ "dry_run": true, "operations": [{ "op": "create", "name": " 特效 " }] }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("would_apply"));
    assert_eq!(operation["name"], json!("特效"));
    assert!(operation.get("collection_id").is_none());
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("create - would_apply revision=- name=特效"),
        "{text}"
    );

    // Real create echoes both the new ID and the stored name.
    let response = client.tools_call(
        "update_collections",
        json!({ "operations": [{ "op": "create", "name": " 特效 ", "description": "特效集合" }] }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    let collection_id = operation["collection_id"]
        .as_str()
        .expect("collection id")
        .to_string();
    assert_eq!(operation["name"], json!("特效"));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!(
        "create {collection_id} applied revision=1 name=特效"
    )));

    // Duplicate-name failure omits name from the result but keeps current_name in the error text.
    let response = client.tools_call(
        "update_collections",
        json!({ "operations": [{ "op": "create", "name": "特效" }] }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["ok"], json!(false));
    assert!(operation.get("name").is_none());
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains(
            "create failed conflict: collection_name_exists current_name=特效 current_revision=1"
        ),
        "{text}"
    );

    // Dry-run rename reports the target name.
    let response = client.tools_call(
        "update_collections",
        json!({
            "dry_run": true,
            "operations": [{
                "op": "rename",
                "collection_id": collection_id,
                "name": "新特效"
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("would_apply"));
    assert_eq!(operation["name"], json!("新特效"));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains(&format!(
            "rename {collection_id} would_apply revision=1 name=新特效"
        )),
        "{text}"
    );

    // Real rename echoes the new name; unchanged rename and description-only rename echo the current name.
    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "rename",
                "collection_id": collection_id,
                "name": "新特效"
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("applied"));
    assert_eq!(operation["name"], json!("新特效"));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!(
        "rename {collection_id} applied revision=2 name=新特效"
    )));

    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "rename",
                "collection_id": collection_id,
                "name": "新特效"
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("unchanged"));
    assert_eq!(operation["name"], json!("新特效"));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!(
        "rename {collection_id} unchanged revision=2 name=新特效"
    )));

    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "rename",
                "collection_id": collection_id,
                "description": "更新描述"
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("applied"));
    assert_eq!(operation["name"], json!("新特效"));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!(
        "rename {collection_id} applied revision=3 name=新特效"
    )));

    // Membership and delete operations do not serialize or print name.
    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "add_members",
                "collection_id": collection_id,
                "asset_ids": [asset_id]
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("applied"));
    assert!(operation.get("name").is_none());
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("name="), "{text}");

    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{
                "op": "remove_members",
                "collection_id": collection_id,
                "asset_ids": [asset_id]
            }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert!(operation.get("name").is_none());

    let response = client.tools_call(
        "update_collections",
        json!({
            "operations": [{ "op": "delete", "collection_id": collection_id }]
        }),
    );
    let result = tool_ok(&response);
    let operation = &result["structuredContent"]["operations"][0];
    assert_eq!(operation["status"], json!("applied"));
    assert!(operation.get("name").is_none());
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("name="), "{text}");

    drop(client);
    fixture.stop();
}
