mod common;

use common::{Fixture, McpClient, issue_session};
use serde_json::{Value, json};
use shiori_api::CapabilityTier;

fn assert_jsonrpc_success(response: &Value) {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected JSON-RPC success, got: {response}"
    );
}

fn assert_jsonrpc_invalid_params(response: &Value) {
    assert_eq!(
        response["error"]["code"],
        json!(-32602),
        "expected Invalid params, got: {response}"
    );
}

fn assert_tool_success(response: &Value) -> Value {
    assert_jsonrpc_success(response);
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(false),
        "tool returned error: {result}"
    );
    result.clone()
}

#[test]
fn tools_call_and_resources_read_accept_meta_and_reject_unknown_params() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "params-meta", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    // tools/call with arguments and a RequestParams `_meta` object succeeds and
    // produces the same result as the call without `_meta` (it is never
    // forwarded to Core).
    let search_args = json!({ "query": "向上爆发" });
    let with_meta = client.request(
        "tools/call",
        json!({
            "name": "search_assets",
            "arguments": search_args.clone(),
            "_meta": { "progressToken": "p1" }
        }),
    );
    let plain = client.request(
        "tools/call",
        json!({ "name": "search_assets", "arguments": search_args }),
    );
    assert_eq!(assert_tool_success(&with_meta), assert_tool_success(&plain));

    // tools/call without `arguments` (name only) also accepts `_meta`.
    let no_arguments = client.request(
        "tools/call",
        json!({
            "name": "get_capabilities",
            "_meta": { "progressToken": "p2" }
        }),
    );
    assert_tool_success(&no_arguments);

    // `_meta` is accepted regardless of its value type.
    for meta in [
        json!({ "progressToken": "p3" }),
        json!("opaque"),
        json!(7),
        json!(null),
        json!([1, 2, 3]),
    ] {
        let response = client.request(
            "tools/call",
            json!({ "name": "get_capabilities", "arguments": {}, "_meta": meta }),
        );
        assert_tool_success(&response);
    }

    // Unknown params keys are still rejected with -32602, with or without
    // `_meta` present.
    for params in [
        json!({ "name": "get_capabilities", "arguments": {}, "extra": true }),
        json!({
            "name": "get_capabilities",
            "_meta": { "progressToken": "p4" },
            "extra": true
        }),
    ] {
        let response = client.request("tools/call", params);
        assert_jsonrpc_invalid_params(&response);
    }

    // Unknown fields inside `arguments` still go through tool argument
    // validation and return a tool error, while `_meta` stays ignored.
    let invalid_arguments = client.request(
        "tools/call",
        json!({
            "name": "get_capabilities",
            "arguments": { "bogus": true },
            "_meta": { "progressToken": "p5" }
        }),
    );
    assert_jsonrpc_success(&invalid_arguments);
    let result = &invalid_arguments["result"];
    assert_eq!(result["isError"], json!(true));
    let error = &result["structuredContent"]["error"];
    assert_eq!(error["code"], json!("invalid_request"));
    assert_eq!(error["details"]["field"], json!("bogus"));
    assert_eq!(error["details"]["reason"], json!("unknown_field"));

    // resources/read accepts `_meta` and still reads a readable resource.
    let content_uri = format!(
        "shiori://content/{}/{}/primary",
        fixture.a.asset_id, fixture.a.version_id
    );
    let plain_read = client.resources_read(&content_uri);
    assert_jsonrpc_success(&plain_read);
    let meta_read = client.request(
        "resources/read",
        json!({
            "uri": content_uri,
            "_meta": { "progressToken": "p6" }
        }),
    );
    assert_jsonrpc_success(&meta_read);
    assert_eq!(meta_read["result"], plain_read["result"]);
    assert_eq!(
        meta_read["result"]["contents"][0]["_meta"]["shiori"]["asset_id"],
        json!(fixture.a.asset_id)
    );

    for meta in [json!("opaque"), json!(42), json!(null), json!([])] {
        let response = client.request(
            "resources/read",
            json!({ "uri": content_uri, "_meta": meta }),
        );
        assert_jsonrpc_success(&response);
    }

    // Unknown params keys on resources/read remain Invalid params.
    for params in [
        json!({ "uri": content_uri, "extra": true }),
        json!({
            "uri": content_uri,
            "_meta": { "progressToken": "p7" },
            "extra": true
        }),
    ] {
        let response = client.request("resources/read", params);
        assert_jsonrpc_invalid_params(&response);
    }

    drop(client);
    fixture.stop();
}
