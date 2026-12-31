use serde_json::{Value, json};
use shiori_api::CapabilityTier;
use shiori_hub::WorkspaceUpdateParams;

use super::support::*;
use crate::common;

fn assert_resource_core_error(response: &Value, code: &str) -> Value {
    assert_eq!(response["error"]["code"], json!(-32000), "{response}");
    let data = &response["error"]["data"];
    assert_eq!(data["code"], json!(code), "{response}");
    data.clone()
}

#[test]
fn workspace_resources_uri_errors_single_rejection_and_live_workspace_changes() {
    let mut fixture = WorkspaceFixture::setup();
    let hub = fixture.hub();
    let mut client = fixture.start_mcp();
    client.initialize_and_notify();

    let listed = client.request("resources/list", json!({}));
    assert_eq!(listed["result"], json!({ "resources": [] }));

    let pv_id = format!("pv_{}", "ab".repeat(16));
    let content_id = format!(
        "{}/{}",
        fixture.a_hero1.asset_id, fixture.a_hero1.version_id
    );
    let unknown_alias_one = client.resources_read(&format!(
        "shiori://library/missing/content/{content_id}/primary"
    ));
    let unknown_alias_two =
        client.resources_read(&format!("shiori://library/not-a-member/preview/{pv_id}"));
    let error_one = assert_resource_core_error(&unknown_alias_one, "not_found");
    let error_two = assert_resource_core_error(&unknown_alias_two, "not_found");
    assert_eq!(
        error_one, error_two,
        "unknown aliases must be indistinguishable"
    );
    assert_eq!(error_one["message"], json!("resource not found"));
    let serialized = serde_json::to_string(&unknown_alias_one).unwrap();
    assert!(
        !serialized.contains("missing"),
        "alias leaked: {serialized}"
    );
    assert!(
        !serialized.contains("not-a-member"),
        "alias leaked: {serialized}"
    );
    assert!(!serialized.contains(&fixture.a.library_dir()));

    for malformed in [
        format!(
            "shiori://library/core-a/content/{}/primary",
            fixture.a_hero1.asset_id
        ),
        format!("shiori://library/core-a/other/{content_id}"),
        format!("shiori://library//preview/{pv_id}"),
        format!("shiori://library/core-a/preview/dpv_{}", "cd".repeat(16)),
    ] {
        let response = client.resources_read(&malformed);
        if malformed.contains("dpv_") {
            assert_resource_core_error(&response, "not_found");
        } else {
            assert_eq!(
                response["error"]["code"],
                json!(-32602),
                "{malformed}: {response}"
            );
        }
    }

    // Single-library mode rejects workspace-qualified URIs as invalid params.
    let session = common::issue_session(
        &mut fixture.a.admin,
        "single-resource",
        CapabilityTier::ReadOnly,
    );
    let mut single = fixture.start_single_mcp(&session.token);
    single.initialize_and_notify();
    let rejected = single.resources_read(&format!("shiori://library/core-a/preview/{pv_id}"));
    assert_eq!(rejected["error"]["code"], json!(-32602), "{rejected}");
    let legacy_unknown = single.resources_read(&format!("shiori://preview/{pv_id}"));
    assert_resource_core_error(&legacy_unknown, "not_found");
    single.close_and_wait();

    // Workspace updates take effect immediately: default library change,
    // member removal, and workspace deletion.
    hub.workspace_update(
        WORKSPACE_ID,
        WorkspaceUpdateParams {
            name: None,
            libraries: None,
            default_library: Some("core-b".to_string()),
        },
    )
    .expect("update default");
    let default_changed = client.tools_call("search_assets", json!({ "query": "Hero" }));
    assert_eq!(
        default_changed["result"]["isError"],
        json!(false),
        "{default_changed}"
    );
    assert_eq!(
        default_changed["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );

    hub.workspace_update(
        WORKSPACE_ID,
        WorkspaceUpdateParams {
            name: None,
            libraries: Some(vec!["core-a".to_string()]),
            default_library: Some("core-a".to_string()),
        },
    )
    .expect("remove core-b");
    let removed_selector = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "library": "core-b" }),
    );
    assert_eq!(tool_error_code(&removed_selector), Some("invalid_request"));
    assert_eq!(
        tool_error_reason(&removed_selector),
        Some("library_not_found")
    );
    let capabilities = client.tools_call("get_capabilities", json!({}));
    let libraries = capabilities["result"]["structuredContent"]["libraries"]
        .as_array()
        .expect("libraries");
    assert_eq!(libraries.len(), 1);
    assert_eq!(libraries[0]["alias"], json!("core-a"));

    hub.workspace_delete(WORKSPACE_ID)
        .expect("delete workspace");
    let list_after = client.request("tools/list", json!({}));
    assert_eq!(list_after["error"]["code"], json!(-32000));
    assert_eq!(list_after["error"]["data"]["code"], json!("not_found"));
    assert_eq!(
        list_after["error"]["data"]["details"]["reason"],
        json!("workspace_not_found")
    );
    let init_after = client.initialize();
    assert_eq!(init_after["error"]["code"], json!(-32000));
    assert_eq!(
        init_after["error"]["data"]["details"]["reason"],
        json!("workspace_not_found")
    );
    let call_after = client.tools_call("search_assets", json!({ "query": "Hero" }));
    assert_eq!(tool_error_code(&call_after), Some("not_found"));
    assert_eq!(tool_error_reason(&call_after), Some("workspace_not_found"));
    let resource_after = client.resources_read(&format!(
        "shiori://library/core-a/content/{content_id}/primary"
    ));
    let data = assert_resource_core_error(&resource_after, "not_found");
    assert_eq!(data["details"]["reason"], json!("workspace_not_found"));

    client.close_and_wait();
    drop(fixture);
}
