//! P1-4 MCP tests: category filter schema and explicit category facet.

mod common;

use std::collections::BTreeMap;

use common::{Fixture, McpClient, issue_session};
use serde_json::{Value, json};
use shiori_api::{
    AccessCollectionScope, AccessEffect, AccessFieldScope, AccessResourceScope,
    AccessRuleSetParams, CapabilityTier, ErrorCode, PrincipalKind,
};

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
    let error = result["structuredContent"]["error"].clone();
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
    error
}

fn allow_rule(
    admin: &mut shiori_api::ApiClient,
    principal_id: &str,
    asset_ids: &[&str],
    fields: &[&str],
) {
    admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: principal_id.to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(asset_ids.iter().map(|item| (*item).to_string()).collect()),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(fields.iter().map(|item| (*item).to_string()).collect()),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("access rule set");
}

#[test]
fn category_filter_and_facet_schema_listed() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "category-schema",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    let tools = listed["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 13, "tier surface must stay 13/15/21");
    let search = tools
        .iter()
        .find(|tool| tool["name"] == json!("search_assets"))
        .expect("search_assets");
    let category = &search["inputSchema"]["properties"]["filters"]["properties"]["category"];
    assert_eq!(category["type"], json!("string"));
    let category_description = category["description"].as_str().expect("description");
    assert!(
        category_description.contains("trimmed")
            && category_description.contains("metadata.category"),
        "unexpected category description: {category_description}"
    );
    assert!(
        search["description"]
            .as_str()
            .unwrap_or_default()
            .contains("category"),
        "search_assets description should mention category"
    );

    let facets = tools
        .iter()
        .find(|tool| tool["name"] == json!("list_facets"))
        .expect("list_facets");
    let enum_values = facets["inputSchema"]["properties"]["fields"]["items"]["enum"]
        .as_array()
        .expect("fields enum");
    assert!(
        enum_values.iter().any(|value| value == &json!("category")),
        "list_facets fields enum missing category: {enum_values:?}"
    );
    let fields_description = facets["inputSchema"]["properties"]["fields"]["description"]
        .as_str()
        .expect("fields description");
    for needle in ["default 12", "category", "unknown_count", "out_of_scope"] {
        assert!(
            fields_description.contains(needle),
            "fields description should mention {needle}: {fields_description}"
        );
    }

    let similar = tools
        .iter()
        .find(|tool| tool["name"] == json!("find_similar"))
        .expect("find_similar");
    let similar_filters = &similar["inputSchema"]["properties"]["filters"]["properties"];
    assert_eq!(similar_filters["category"]["type"], json!("string"));
    assert!(
        similar["description"]
            .as_str()
            .unwrap_or_default()
            .contains("category"),
        "find_similar description should mention category"
    );

    drop(client);
    fixture.stop();
}

#[test]
fn category_filter_search_and_explicit_facet_roundtrip() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "category-writer",
        CapabilityTier::MetadataWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let a = fixture.a.asset_id.clone();
    let b = fixture.b.asset_id.clone();
    let response = client.tools_call(
        "update_metadata",
        json!({
            "items": [
                { "asset_id": a, "expected_metadata_revision": 1, "patch": { "category": "角色立绘" } },
                { "asset_id": b, "expected_metadata_revision": 1, "patch": { "category": "场景" } }
            ]
        }),
    );
    let result = tool_ok(&response);
    let items = result["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for item in items {
        assert_eq!(item["status"], json!("updated"), "{item}");
        assert_eq!(item["changed_fields"], json!(["category"]), "{item}");
    }

    let search_ids = |client: &mut McpClient, category: &str| -> Vec<String> {
        let response = client.tools_call(
            "search_assets",
            json!({ "filters": { "category": category } }),
        );
        let result = tool_ok(&response);
        let mut ids: Vec<String> = result["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["asset_id"].as_str().unwrap().to_string())
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(search_ids(&mut client, "角色立绘"), vec![a.clone()]);
    assert_eq!(search_ids(&mut client, "场景"), vec![b.clone()]);
    assert!(search_ids(&mut client, "不存在").is_empty());

    // Explicit category facet reports authoritative counts and counts assets
    // with a missing/blank category as unknown_count.
    let response = client.tools_call("list_facets", json!({ "fields": ["category"] }));
    let result = tool_ok(&response);
    let fields = result["structuredContent"]["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 1);
    let category = &fields[0];
    assert_eq!(category["name"], json!("category"));
    assert_eq!(category["unknown_count"], json!(2));
    let values: BTreeMap<String, u64> = category["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| {
            (
                value["value"].as_str().unwrap().to_string(),
                value["count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(values.get("角色立绘"), Some(&1));
    assert_eq!(values.get("场景"), Some(&1));
    assert_eq!(values.len(), 2);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("category [enum] unknown_count=2")
    );

    // The default 12 facets must not include category.
    let response = client.tools_call("list_facets", json!({}));
    let result = tool_ok(&response);
    let fields = result["structuredContent"]["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 12);
    assert!(
        fields
            .iter()
            .all(|field| field["name"] != json!("category")),
        "default facets must not include category"
    );

    // A principal without category read access cannot filter or facet on it.
    allow_rule(&mut fixture.admin, "category-limited", &[&a], &["summary"]);
    let limited = issue_session(
        &mut fixture.admin,
        "category-limited",
        CapabilityTier::ReadOnly,
    );
    let mut limited_client = McpClient::start(&fixture.runtime, &limited.token);
    limited_client.initialize_and_notify();
    let response = limited_client.tools_call(
        "search_assets",
        json!({ "filters": { "category": "角色立绘" } }),
    );
    let error = assert_tool_error(&response, ErrorCode::OutOfScope);
    assert_eq!(error["details"]["field"], json!("category"));
    let response = limited_client.tools_call("list_facets", json!({ "fields": ["category"] }));
    let error = assert_tool_error(&response, ErrorCode::OutOfScope);
    assert_eq!(error["details"]["field"], json!("category"));

    drop(limited_client);
    drop(client);
    fixture.stop();
}
