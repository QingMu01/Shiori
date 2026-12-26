//! P1-6 MCP tests: preview observability instructions, per-card inline
//! preview counts in search results and summary text.

mod common;

use common::{Fixture, McpClient, issue_session, target_search_args};
use serde_json::{Value, json};
use shiori_api::CapabilityTier;

fn tool_ok(response: &Value) -> Value {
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
    result.clone()
}

#[test]
fn initialize_instructions_and_schemas_document_preview_observability() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "preview-observability-instructions",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    let init = client.initialize();
    assert!(init["error"].is_null(), "initialize failed: {init}");
    let instructions = init["result"]["instructions"]
        .as_str()
        .expect("instructions");
    for needle in [
        "per-card",
        "resource_link",
        "shiori://preview/<preview_id>",
        "resources/read",
        "resources/list",
        "inline_preview_returned",
        "inline_preview_omitted",
        "truncated",
        "truncation_reasons",
        "untrusted data",
    ] {
        assert!(
            instructions.contains(needle),
            "instructions missing `{needle}`: {instructions}"
        );
    }
    assert!(
        instructions.contains("not a combined cross-card sheet"),
        "instructions should clarify previews are per-card: {instructions}"
    );

    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    let tools = listed["result"]["tools"].as_array().expect("tools");
    let tool = |name: &str| -> &Value {
        tools
            .iter()
            .find(|tool| tool["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing tool {name}"))
    };
    let preview_desc = tool("search_assets")["inputSchema"]["properties"]["preview"]["description"]
        .as_str()
        .expect("preview description");
    assert!(
        preview_desc.contains("per card") && preview_desc.contains("inline_preview_omitted"),
        "unexpected preview schema description: {preview_desc}"
    );
    let inline_desc =
        tool("search_assets")["inputSchema"]["properties"]["preview"]["properties"]["inline"]
            ["description"]
            .as_str()
            .expect("inline description");
    assert!(
        inline_desc.contains("inline_preview_omitted")
            && inline_desc.contains("inline_preview_returned"),
        "unexpected inline description: {inline_desc}"
    );
    assert!(
        tool("search_assets")["description"]
            .as_str()
            .unwrap_or_default()
            .contains("inline_preview_returned"),
        "search_assets description should mention inline counts"
    );
    assert!(
        tool("get_previews")["description"]
            .as_str()
            .unwrap_or_default()
            .contains("resource_link"),
        "get_previews description should mention resource links"
    );
    assert!(
        tool("find_similar")["description"]
            .as_str()
            .unwrap_or_default()
            .contains("per-card"),
        "find_similar description should mention per-card previews"
    );

    drop(client);
    fixture.stop();
}

#[test]
fn search_inline_preview_reports_counts_and_summary_line() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "preview-observability-search",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let inline_response = client.tools_call(
        "search_assets",
        target_search_args(Some(json!({
            "kind": "contact_sheet",
            "background": "checkerboard",
            "inline": true,
            "columns": 2
        }))),
    );
    let inline = tool_ok(&inline_response);
    let structured = &inline["structuredContent"];
    assert_eq!(structured["items"].as_array().unwrap().len(), 1);
    assert_eq!(structured["inline_preview_returned"], json!(1));
    assert_eq!(structured["inline_preview_omitted"], json!(0));
    assert_eq!(structured["truncated"], json!(false));
    let summary = inline["content"][0]["text"]
        .as_str()
        .expect("search summary");
    assert!(
        summary.contains("inline_preview: returned=1 omitted=0"),
        "summary missing inline counts: {summary}"
    );
    let content = inline["content"].as_array().expect("content");
    assert_eq!(content[1]["type"], json!("text"));
    assert_eq!(content[2]["type"], json!("image"));
    assert_eq!(content[3]["type"], json!("resource_link"));

    // Non-inline preview keeps the count fields absent and has no counts line.
    let non_inline_response = client.tools_call(
        "search_assets",
        target_search_args(Some(json!({ "kind": "contact_sheet" }))),
    );
    let non_inline = tool_ok(&non_inline_response);
    let non_inline_structured = &non_inline["structuredContent"];
    assert!(
        non_inline_structured
            .get("inline_preview_returned")
            .is_none()
    );
    assert!(
        non_inline_structured
            .get("inline_preview_omitted")
            .is_none()
    );
    let non_inline_summary = non_inline["content"][0]["text"]
        .as_str()
        .expect("search summary");
    assert!(
        !non_inline_summary.contains("inline_preview: returned="),
        "non-inline summary must not report inline counts: {non_inline_summary}"
    );

    // No preview at all also omits the count fields.
    let plain_response = client.tools_call("search_assets", target_search_args(None));
    let plain = tool_ok(&plain_response);
    assert!(
        plain["structuredContent"]
            .get("inline_preview_returned")
            .is_none()
    );
    assert!(
        plain["structuredContent"]
            .get("inline_preview_omitted")
            .is_none()
    );

    // Paused derived processing omits inline images and reports omitted counts.
    fixture
        .admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused_response = client.tools_call(
        "search_assets",
        target_search_args(Some(json!({
            "kind": "contact_sheet",
            "background": "checkerboard",
            "inline": true,
            "columns": 2
        }))),
    );
    let paused = tool_ok(&paused_response);
    let paused_structured = &paused["structuredContent"];
    assert_eq!(paused_structured["items"].as_array().unwrap().len(), 1);
    assert_eq!(paused_structured["inline_preview_returned"], json!(0));
    assert_eq!(paused_structured["inline_preview_omitted"], json!(1));
    assert_eq!(paused_structured["truncated"], json!(true));
    assert!(
        paused_structured["truncation_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == &json!("inline_preview_not_ready")),
        "missing inline_preview_not_ready: {}",
        paused_structured["truncation_reasons"]
    );
    let paused_card = &paused_structured["items"][0];
    assert!(paused_card["preview_ref"].is_object());
    assert!(paused_card.get("inline_preview").is_none());
    let paused_summary = paused["content"][0]["text"]
        .as_str()
        .expect("search summary");
    assert!(
        paused_summary.contains("inline_preview: returned=0 omitted=1"),
        "paused summary missing inline counts: {paused_summary}"
    );
    let paused_content = paused["content"].as_array().expect("content");
    assert_eq!(paused_content[1]["type"], json!("text"));
    assert_eq!(paused_content[2]["type"], json!("resource_link"));
    let preview_uri = paused_content[2]["uri"].as_str().expect("preview uri");
    assert!(
        preview_uri.starts_with("shiori://preview/"),
        "unexpected preview uri: {preview_uri}"
    );
    let listed = client.request("resources/list", json!({}));
    assert_eq!(listed["result"], json!({ "resources": [] }));
    let read = client.resources_read(preview_uri);
    assert!(read["error"].is_null(), "resource read failed: {read}");
    assert_eq!(
        read["result"]["contents"][0]["mimeType"],
        json!("image/png")
    );

    fixture
        .admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    drop(client);
    fixture.stop();
}
