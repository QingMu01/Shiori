mod common;

use std::time::Duration;

use common::{Fixture, McpClient, issue_session};
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{CapabilityTier, ErrorCode};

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

fn tool_error(response: &Value) -> Value {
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
    result["structuredContent"]["error"].clone()
}

fn assert_error(response: &Value, code: ErrorCode) -> Value {
    let error = tool_error(response);
    assert_eq!(
        error["code"],
        json!(code.as_str()),
        "unexpected error: {error}"
    );
    error
}

fn set_version_stats_manifest(
    library: &std::path::Path,
    asset_id: &str,
    version_id: &str,
    manifest_json: &str,
) {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn.execute(
        "DELETE FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'version_stats'",
        rusqlite::params![version_id],
    )
    .expect("delete old version_stats");
    conn.execute(
        "INSERT INTO derived_outputs(
            cache_key, output_kind, asset_id, version_id, processor_id, processor_version,
            relative_path, content_sha256, generated_at, manifest_json
         ) VALUES (?1, 'version_stats', ?2, ?3, 'shiori-derived-stats', '2', ?4, '', ?5, ?6)",
        rusqlite::params![
            format!("zz-frame-selector-{version_id}"),
            asset_id,
            version_id,
            "derived/stats/frame-selector.json",
            "2099-01-01T00:00:00Z",
            manifest_json,
        ],
    )
    .expect("insert version_stats");
}

#[test]
fn get_previews_and_candidates_support_frame_selector() {
    let mut fixture = Fixture::setup();
    let ro = issue_session(
        &mut fixture.admin,
        "frame-selector-ro",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.runtime, &ro.token);
    client.initialize_and_notify();

    // Schema advertises frame_selector in get_previews and manage_candidates.
    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    let tools = listed["result"]["tools"].as_array().expect("tools");
    let tool = |name: &str| -> &Value {
        tools
            .iter()
            .find(|tool| tool["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing tool {name}"))
    };
    let previews = tool("get_previews");
    assert_eq!(
        previews["inputSchema"]["properties"]["frame_selector"]["enum"],
        json!(["representative"])
    );
    assert_eq!(
        previews["inputSchema"]["properties"]["frame_selector"]["type"],
        json!("string")
    );
    let manage = tool("manage_candidates");
    assert_eq!(
        manage["inputSchema"]["properties"]["frame_selector"]["enum"],
        json!(["representative"])
    );

    let b_asset = fixture.b.asset_id.clone();
    let b_version = fixture.b.version_id.clone();

    // Derived representative frame wins over the default frame.
    set_version_stats_manifest(
        &fixture.library,
        &b_asset,
        &b_version,
        &json!({"derived": {"representative_frame": "f03"}}).to_string(),
    );
    let result = tool_ok(&client.tools_call(
        "get_previews",
        json!({
            "asset_id": b_asset,
            "kind": "frame",
            "frame_selector": "representative"
        }),
    ));
    let preview = &result["structuredContent"]["preview"];
    assert_eq!(preview["frames"][0]["frame_key"], json!("f03"));
    assert_eq!(preview["frames"][0]["empty"], json!(false));
    let text = result["content"][0]["text"].as_str().expect("preview text");
    assert!(text.contains("frame_key=f03"), "{text}");

    // Empty derived representative falls back to the first non-empty default
    // sequence frame (f00 for asset B), not the empty f07.
    set_version_stats_manifest(
        &fixture.library,
        &b_asset,
        &b_version,
        &json!({"derived": {"representative_frame": "f07"}}).to_string(),
    );
    let result = tool_ok(&client.tools_call(
        "get_previews",
        json!({
            "asset_id": b_asset,
            "kind": "frame",
            "frame_selector": "representative"
        }),
    ));
    assert_eq!(
        result["structuredContent"]["preview"]["frames"][0]["frame_key"],
        json!("f00")
    );

    // Kind and conflict validation delegated to Core.
    let contact_sheet = client.tools_call(
        "get_previews",
        json!({
            "asset_id": b_asset,
            "kind": "contact_sheet",
            "frame_selector": "representative"
        }),
    );
    let error = assert_error(&contact_sheet, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("frame_selector"));
    assert_eq!(
        error["details"]["reason"],
        json!("frame_selector_not_allowed")
    );

    let conflict = client.tools_call(
        "get_previews",
        json!({
            "asset_id": b_asset,
            "kind": "frame",
            "frame_key": "f01",
            "frame_selector": "representative"
        }),
    );
    let error = assert_error(&conflict, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("frame_selector"));
    assert_eq!(error["details"]["reason"], json!("frame_selector_conflict"));

    // Invalid enum values are rejected by the adapter schema.
    let invalid = client.tools_call(
        "get_previews",
        json!({
            "asset_id": b_asset,
            "kind": "frame",
            "frame_selector": "first_non_empty"
        }),
    );
    let error = assert_error(&invalid, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("frame_selector"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));

    // model and timed preview modes forbid frame_selector.
    let model = client.tools_call(
        "get_previews",
        json!({
            "asset_id": b_asset,
            "kind": "model",
            "frame_selector": "representative"
        }),
    );
    let error = assert_error(&model, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("frame_selector"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));

    let timed = client.tools_call(
        "get_previews",
        json!({
            "asset_id": b_asset,
            "kind": "filmstrip",
            "frame_selector": "representative",
            "timed": {
                "start_ms": 0,
                "end_ms": 500,
                "sample_rate_hz": { "num": 24, "den": 1 }
            }
        }),
    );
    let error = assert_error(&timed, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("frame_selector"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));

    // Candidate preview: the explicit selector overrides the captured frame_key.
    set_version_stats_manifest(
        &fixture.library,
        &b_asset,
        &b_version,
        &json!({"derived": {"representative_frame": "f03"}}).to_string(),
    );
    let created = tool_ok(&client.tools_call(
        "manage_candidates",
        json!({
            "action": "create",
            "items": [{"asset_id": b_asset, "frame_key": "f00"}]
        }),
    ));
    let set_id = created["structuredContent"]["candidate_set_id"]
        .as_str()
        .expect("candidate_set_id")
        .to_string();

    let candidate_preview = tool_ok(&client.tools_call(
        "manage_candidates",
        json!({
            "action": "preview",
            "candidate_set_id": set_id,
            "index": 0,
            "kind": "frame",
            "frame_selector": "representative"
        }),
    ));
    assert_eq!(
        candidate_preview["structuredContent"]["frame_key"],
        json!("f00")
    );
    assert_eq!(
        candidate_preview["structuredContent"]["preview"]["frames"][0]["frame_key"],
        json!("f03")
    );

    // get_previews candidate mode forwards the selector as well.
    let candidate_get = tool_ok(&client.tools_call(
        "get_previews",
        json!({
            "candidate_set_id": set_id,
            "candidate_index": 0,
            "kind": "frame",
            "frame_selector": "representative"
        }),
    ));
    assert_eq!(
        candidate_get["structuredContent"]["preview"]["frames"][0]["frame_key"],
        json!("f03")
    );
    assert_eq!(
        candidate_get["structuredContent"]["candidate"]["frame_key"],
        json!("f00")
    );

    let candidate_conflict = client.tools_call(
        "manage_candidates",
        json!({
            "action": "preview",
            "candidate_set_id": set_id,
            "index": 0,
            "kind": "frame",
            "frame_key": "f01",
            "frame_selector": "representative"
        }),
    );
    let error = assert_error(&candidate_conflict, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("frame_selector"));
    assert_eq!(error["details"]["reason"], json!("frame_selector_conflict"));

    client.close_and_wait();
    fixture.stop();
}
