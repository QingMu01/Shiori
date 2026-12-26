mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::{
    Fixture, McpClient, VisualStub, analyze_visual, configure_visual_provider, insert_job_row,
    issue_session, tool_names, wait_job,
};
use serde_json::{Value, json};
use shiori_api::{
    CapabilityTier, ErrorCode, ExportItemRequest, ExportParams, GetJobParams, JobCancelOutcome,
    JobStatus,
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

#[test]
fn capabilities_candidate_lifecycle_candidate_refs_and_writeback() {
    let mut fixture = Fixture::setup();
    let ro = issue_session(&mut fixture.admin, "p41-ro", CapabilityTier::ReadOnly);
    let ro2 = issue_session(&mut fixture.admin, "p41-ro2", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut fixture.admin, "p41-mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(
        &mut fixture.admin,
        "p41-fw",
        CapabilityTier::FullContentWrite,
    );

    let mut client = McpClient::start(&fixture.runtime, &ro.token);
    client.initialize_and_notify();
    assert_candidate_tool_surface_and_capabilities(
        &fixture,
        &mut client,
        &ro.token,
        &mw.token,
        &fw.token,
    );
    let set_id = create_candidate_set(&mut client, &fixture);
    assert_candidate_get_and_assets_views(&mut client, &fixture, &set_id);
    assert_candidate_previews_and_updates(&mut client, &fixture, &set_id);
    assert_candidate_schema_validation(&mut client, &set_id);
    assert_candidate_session_isolation(&fixture, &ro2.token, &set_id);
    assert_candidate_writeback(&fixture, &mw.token);
    assert_candidate_delete(&mut client, &set_id);

    drop(client);
    fixture.stop();
}

fn assert_candidate_tool_surface_and_capabilities(
    fixture: &Fixture,
    client: &mut McpClient,
    ro_token: &str,
    mw_token: &str,
    fw_token: &str,
) {
    let names = tool_names(client);
    assert_eq!(names.len(), 13, "read_only tool surface: {names:?}");
    for new_tool in [
        "find_similar",
        "manage_candidates",
        "cancel_job",
        "get_capabilities",
    ] {
        assert!(names.iter().any(|name| name == new_tool), "{new_tool}");
    }

    let listed = client.request("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    let by_name = |name: &str| -> &Value {
        tools
            .iter()
            .find(|tool| tool["name"] == json!(name))
            .expect("tool")
    };
    let find_similar = by_name("find_similar");
    assert_eq!(
        find_similar["inputSchema"]["required"],
        json!(["reference"])
    );
    let reference_props = find_similar["inputSchema"]["properties"]["reference"]["properties"]
        .as_object()
        .unwrap();
    for key in [
        "asset_id",
        "version_id",
        "sequence_name",
        "frame_key",
        "candidate_set_id",
        "index",
    ] {
        assert!(reference_props.contains_key(key), "reference missing {key}");
    }
    assert_eq!(
        find_similar["inputSchema"]["properties"]["granularity"]["enum"],
        json!(["asset", "frame"])
    );
    let manage = by_name("manage_candidates");
    assert_eq!(
        manage["inputSchema"]["properties"]["action"]["enum"],
        json!(["create", "get", "update", "delete", "list", "preview"])
    );
    assert_eq!(manage["inputSchema"]["required"], json!(["action"]));
    let cancel = by_name("cancel_job");
    assert_eq!(cancel["inputSchema"]["required"], json!(["job_id"]));
    let capabilities_tool = by_name("get_capabilities");
    assert_eq!(capabilities_tool["inputSchema"]["properties"], json!({}));
    assert_eq!(
        capabilities_tool["inputSchema"]["additionalProperties"],
        json!(false)
    );

    // get_capabilities reflects the effective read-only tier and visible tools.
    let capabilities = client.tools_call("get_capabilities", json!({}));
    let capabilities = tool_ok(&capabilities);
    assert!(
        capabilities["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("effective_tier: read_only")
    );
    let caps = &capabilities["structuredContent"];
    assert_eq!(caps["effective_tier"], json!("read_only"));
    assert_eq!(caps["job_scope"]["view"], json!("own_or_library_visible"));
    assert_eq!(caps["job_scope"]["cancel"], json!("own"));
    assert_eq!(caps["candidate_sets"]["max_sets"], json!(16));
    assert_eq!(caps["candidate_sets"]["max_capacity"], json!(200));
    assert_eq!(caps["candidate_sets"]["min_ttl_seconds"], json!(60));
    assert_eq!(caps["visible_tools"].as_array().unwrap().len(), 13);
    assert!(
        !capabilities.to_string().contains(ro_token),
        "capabilities must not leak the session token"
    );
    assert!(caps.get("token").is_none());
    assert!(caps["session"].get("token").is_none());

    // Higher tiers see the same additional tools through tools/list and visible_tools.
    for (token, expected) in [(mw_token, 15usize), (fw_token, 21usize)] {
        let mut tier_client = McpClient::start(&fixture.runtime, token);
        tier_client.initialize_and_notify();
        assert_eq!(tool_names(&mut tier_client).len(), expected);
        let caps = tier_client.tools_call("get_capabilities", json!({}));
        let caps = tool_ok(&caps);
        assert_eq!(
            caps["structuredContent"]["visible_tools"]
                .as_array()
                .unwrap()
                .len(),
            expected
        );
    }
}

fn create_candidate_set(client: &mut McpClient, fixture: &Fixture) -> String {
    // Create a candidate set (idempotent replay returns the same set).
    let create_args = json!({
        "action": "create",
        "name": "round one",
        "items": [
            {
                "asset_id": fixture.a.asset_id,
                "version_id": fixture.a.version_id,
                "sequence_name": "default",
                "frame_key": "f00"
            },
            { "asset_id": fixture.d.asset_id }
        ],
        "idempotency_key": "p41-mcp-create"
    });
    let created = client.tools_call("manage_candidates", create_args.clone());
    let created_result = tool_ok(&created);
    let set = &created_result["structuredContent"];
    let set_id = set["candidate_set_id"].as_str().unwrap().to_string();
    assert_eq!(set["owner_kind"], json!("session"));
    assert_eq!(set["revision"], json!(1));
    assert_eq!(set["count"], json!(2));
    assert_eq!(set["valid_count"], json!(2));
    assert_eq!(set["items"][0]["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(set["items"][0]["sequence_name"], json!("default"));
    assert_eq!(set["items"][0]["frame_key"], json!("f00"));
    assert_eq!(set["items"][0]["state"], json!("valid"));
    assert_eq!(set["items"][0]["available"], json!(true));
    assert!(set["items"][0].get("asset").is_none());
    assert!(
        created_result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&set_id)
    );
    let replay = tool_ok(&client.tools_call("manage_candidates", create_args));
    assert_eq!(
        replay["structuredContent"]["candidate_set_id"],
        json!(set_id)
    );
    assert_eq!(replay["structuredContent"]["revision"], json!(1));
    set_id
}

fn assert_candidate_get_and_assets_views(client: &mut McpClient, fixture: &Fixture, set_id: &str) {
    // get with include_assets attaches captured-version asset views.
    let got = tool_ok(&client.tools_call(
        "manage_candidates",
        json!({ "action": "get", "candidate_set_id": set_id, "include_assets": true }),
    ));
    assert_eq!(
        got["structuredContent"]["items"][0]["asset"]["selected_version_id"],
        json!(fixture.a.version_id)
    );
    assert_eq!(
        got["structuredContent"]["items"][1]["asset"]["asset_id"],
        json!(fixture.d.asset_id)
    );

    // get_assets candidate mode maps to AssetsGetResult shape.
    let assets = tool_ok(&client.tools_call(
        "get_assets",
        json!({ "candidate_set_id": set_id, "candidate_indexes": [0] }),
    ));
    assert_eq!(
        assets["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        assets["structuredContent"]["items"][0]["asset_id"],
        json!(fixture.a.asset_id)
    );
    assert_eq!(assets["structuredContent"]["items"][0]["ok"], json!(true));
    assert_eq!(
        assets["structuredContent"]["items"][0]["asset"]["selected_version_id"],
        json!(fixture.a.version_id)
    );
    assert_eq!(assets["structuredContent"]["success_count"], json!(1));
    assert!(
        assets["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("summary: success=1 failure=0 status=succeeded")
    );
    let all_assets =
        tool_ok(&client.tools_call("get_assets", json!({ "candidate_set_id": set_id })));
    assert_eq!(
        all_assets["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let missing_index = client.tools_call(
        "get_assets",
        json!({ "candidate_set_id": set_id, "candidate_indexes": [9] }),
    );
    let missing_error = assert_error(&missing_index, ErrorCode::NotFound);
    assert_eq!(
        missing_error["details"]["reason"],
        json!("candidate_item_not_found")
    );
    let mixed_assets = client.tools_call(
        "get_assets",
        json!({
            "candidate_set_id": set_id,
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
    );
    let mixed_error = assert_error(&mixed_assets, ErrorCode::InvalidRequest);
    assert_eq!(mixed_error["details"]["field"], json!("items"));
}

fn assert_candidate_previews_and_updates(client: &mut McpClient, fixture: &Fixture, set_id: &str) {
    // get_previews candidate mode returns candidate metadata, manifest, image and link.
    let preview = client.tools_call(
        "get_previews",
        json!({ "candidate_set_id": set_id, "candidate_index": 0, "kind": "frame" }),
    );
    let preview = tool_ok(&preview);
    assert_eq!(
        preview["structuredContent"]["candidate"]["candidate_set_id"],
        json!(set_id)
    );
    assert_eq!(
        preview["structuredContent"]["candidate"]["state"],
        json!("valid")
    );
    assert_eq!(
        preview["structuredContent"]["candidate"]["asset_id"],
        json!(fixture.a.asset_id)
    );
    assert_eq!(
        preview["structuredContent"]["candidate"]["version_id"],
        json!(fixture.a.version_id)
    );
    assert_eq!(
        preview["structuredContent"]["preview"]["asset_id"],
        json!(fixture.a.asset_id)
    );
    assert_eq!(
        preview["structuredContent"]["preview"]["version_id"],
        json!(fixture.a.version_id)
    );
    assert_eq!(preview["content"].as_array().unwrap().len(), 3);
    assert_eq!(preview["content"][1]["type"], json!("image"));
    assert_eq!(preview["content"][2]["type"], json!("resource_link"));
    let bad_preview = client.tools_call(
        "get_previews",
        json!({
            "candidate_set_id": set_id,
            "candidate_index": 0,
            "asset_id": fixture.a.asset_id,
            "kind": "frame"
        }),
    );
    let bad_preview_error = assert_error(&bad_preview, ErrorCode::InvalidRequest);
    assert_eq!(bad_preview_error["details"]["field"], json!("asset_id"));

    // manage_candidates preview action.
    let action_preview = tool_ok(&client.tools_call(
        "manage_candidates",
        json!({
            "action": "preview",
            "candidate_set_id": set_id,
            "index": 1,
            "kind": "contact_sheet"
        }),
    ));
    assert_eq!(
        action_preview["structuredContent"]["preview"]["asset_id"],
        json!(fixture.d.asset_id)
    );
    assert_eq!(action_preview["structuredContent"]["state"], json!("valid"));
    assert_eq!(action_preview["content"][1]["type"], json!("image"));
    assert_eq!(action_preview["content"][2]["type"], json!("resource_link"));

    // update append with expected_revision advances the revision; stale expectation fails.
    let updated = tool_ok(&client.tools_call(
        "manage_candidates",
        json!({
            "action": "update",
            "candidate_set_id": set_id,
            "expected_revision": 1,
            "mode": "append",
            "items": [{ "asset_id": fixture.b.asset_id }]
        }),
    ));
    assert_eq!(updated["structuredContent"]["revision"], json!(2));
    assert_eq!(updated["structuredContent"]["count"], json!(3));
    let stale_update = client.tools_call(
        "manage_candidates",
        json!({
            "action": "update",
            "candidate_set_id": set_id,
            "expected_revision": 1,
            "mode": "replace",
            "items": []
        }),
    );
    let stale_error = assert_error(&stale_update, ErrorCode::StaleRevision);
    assert_eq!(stale_error["details"]["current"]["revision"], json!(2));

    let listed_sets = tool_ok(&client.tools_call("manage_candidates", json!({ "action": "list" })));
    assert_eq!(
        listed_sets["structuredContent"]["sets"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        listed_sets["structuredContent"]["sets"][0]["candidate_set_id"],
        json!(set_id)
    );
}

fn assert_candidate_schema_validation(client: &mut McpClient, set_id: &str) {
    // Schema validation is strict per action.
    let missing_id = client.tools_call("manage_candidates", json!({ "action": "get" }));
    let missing_id_error = assert_error(&missing_id, ErrorCode::InvalidRequest);
    assert_eq!(
        missing_id_error["details"]["field"],
        json!("candidate_set_id")
    );
    assert_eq!(
        missing_id_error["details"]["reason"],
        json!("missing_field")
    );
    let extra_field = client.tools_call(
        "manage_candidates",
        json!({ "action": "list", "name": "not allowed" }),
    );
    let extra_error = assert_error(&extra_field, ErrorCode::InvalidRequest);
    assert_eq!(extra_error["details"]["field"], json!("name"));
    assert_eq!(extra_error["details"]["reason"], json!("unknown_field"));
    let missing_preview_kind = client.tools_call(
        "manage_candidates",
        json!({ "action": "preview", "candidate_set_id": set_id, "index": 0 }),
    );
    let missing_preview_error = assert_error(&missing_preview_kind, ErrorCode::InvalidRequest);
    assert_eq!(missing_preview_error["details"]["field"], json!("kind"));
    let create_extra = client.tools_call(
        "manage_candidates",
        json!({ "action": "create", "candidate_set_id": set_id }),
    );
    let create_extra_error = assert_error(&create_extra, ErrorCode::InvalidRequest);
    assert_eq!(
        create_extra_error["details"]["field"],
        json!("candidate_set_id")
    );
}

fn assert_candidate_session_isolation(fixture: &Fixture, ro2_token: &str, set_id: &str) {
    // Cross-session isolation: another session sees not_found and an empty list.
    let mut other = McpClient::start(&fixture.runtime, ro2_token);
    other.initialize_and_notify();
    let foreign_get = other.tools_call(
        "manage_candidates",
        json!({ "action": "get", "candidate_set_id": set_id }),
    );
    let foreign_error = assert_error(&foreign_get, ErrorCode::NotFound);
    assert_eq!(
        foreign_error["details"]["reason"],
        json!("candidate_set_not_found")
    );
    let foreign_preview = other.tools_call(
        "manage_candidates",
        json!({
            "action": "preview",
            "candidate_set_id": set_id,
            "index": 0,
            "kind": "frame"
        }),
    );
    let foreign_preview_error = assert_error(&foreign_preview, ErrorCode::NotFound);
    assert_eq!(
        foreign_preview_error["details"]["reason"],
        json!("candidate_set_not_found")
    );
    let foreign_list = tool_ok(&other.tools_call("manage_candidates", json!({ "action": "list" })));
    assert_eq!(
        foreign_list["structuredContent"]["sets"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    drop(other);
}

fn assert_candidate_writeback(fixture: &Fixture, mw_token: &str) {
    // Candidate-referenced metadata writeback on a metadata_write session.
    let mut writer = McpClient::start(&fixture.runtime, mw_token);
    writer.initialize_and_notify();
    let writer_set = tool_ok(&writer.tools_call(
        "manage_candidates",
        json!({
            "action": "create",
            "items": [{ "asset_id": fixture.d.asset_id }]
        }),
    ));
    let writer_set_id = writer_set["structuredContent"]["candidate_set_id"]
        .as_str()
        .unwrap()
        .to_string();
    let write_result = writer.tools_call(
        "update_metadata",
        json!({
            "candidate_set_id": writer_set_id,
            "items": [{
                "index": 0,
                "patch": { "title": "候选写回" }
            }]
        }),
    );
    let write_result = tool_ok(&write_result);
    assert_eq!(
        write_result["structuredContent"]["candidate_set_id"],
        json!(writer_set_id)
    );
    assert_eq!(write_result["structuredContent"]["success_count"], json!(1));
    assert_eq!(
        write_result["structuredContent"]["items"][0]["index"],
        json!(0)
    );
    assert_eq!(
        write_result["structuredContent"]["items"][0]["asset_id"],
        json!(fixture.d.asset_id)
    );
    assert_eq!(
        write_result["structuredContent"]["items"][0]["status"],
        json!("updated")
    );
    assert_eq!(
        write_result["structuredContent"]["items"][0]["metadata_revision"],
        json!(2)
    );
    assert!(
        write_result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("dry_run=false atomic=false status=succeeded success=1 failure=0")
    );
    // A second writeback from the same capture fails with stale_revision per item.
    let stale_write = writer.tools_call(
        "update_metadata",
        json!({
            "candidate_set_id": writer_set_id,
            "items": [{
                "index": 0,
                "patch": { "title": "再次写回" }
            }]
        }),
    );
    let stale_write = tool_ok(&stale_write);
    assert_eq!(stale_write["structuredContent"]["failure_count"], json!(1));
    assert_eq!(
        stale_write["structuredContent"]["items"][0]["ok"],
        json!(false)
    );
    assert_eq!(
        stale_write["structuredContent"]["items"][0]["error"]["code"],
        json!("stale_revision")
    );
    assert!(
        stale_write["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("stale_revision")
    );
    // Candidate mode validation rejects asset-mode fields and vice versa.
    let candidate_bad_item = writer.tools_call(
        "update_metadata",
        json!({
            "candidate_set_id": writer_set_id,
            "items": [{
                "index": 0,
                "asset_id": fixture.d.asset_id,
                "patch": { "title": "x" }
            }]
        }),
    );
    let candidate_bad_error = assert_error(&candidate_bad_item, ErrorCode::InvalidRequest);
    assert_eq!(
        candidate_bad_error["details"]["field"],
        json!("items[0].asset_id")
    );
    assert_eq!(
        candidate_bad_error["details"]["reason"],
        json!("unknown_field")
    );
    let index_without_set = writer.tools_call(
        "update_metadata",
        json!({ "items": [{ "index": 0, "patch": { "title": "x" } }] }),
    );
    let index_error = assert_error(&index_without_set, ErrorCode::InvalidRequest);
    assert_eq!(index_error["details"]["field"], json!("items[0].index"));
    assert_eq!(index_error["details"]["reason"], json!("unknown_field"));
    drop(writer);
}

fn assert_candidate_delete(client: &mut McpClient, set_id: &str) {
    // Delete then read returns not_found.
    let deleted = tool_ok(&client.tools_call(
        "manage_candidates",
        json!({ "action": "delete", "candidate_set_id": set_id }),
    ));
    assert_eq!(deleted["structuredContent"]["deleted"], json!(true));
    let after_delete = client.tools_call(
        "manage_candidates",
        json!({ "action": "get", "candidate_set_id": set_id }),
    );
    assert_error(&after_delete, ErrorCode::NotFound);
}

#[test]
fn find_similar_validation_visual_provider_success_pagination_and_previews() {
    let mut fixture = Fixture::setup();
    let ro = issue_session(&mut fixture.admin, "p41-sim", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &ro.token);
    client.initialize_and_notify();

    // Reference validation failures are adapter-side.
    let no_reference = client.tools_call("find_similar", json!({}));
    let no_reference_error = assert_error(&no_reference, ErrorCode::InvalidRequest);
    assert_eq!(no_reference_error["details"]["field"], json!("reference"));
    assert_eq!(
        no_reference_error["details"]["reason"],
        json!("missing_field")
    );
    for reference in [
        json!({}),
        json!({ "asset_id": fixture.a.asset_id, "candidate_set_id": "x", "index": 0 }),
        json!({ "candidate_set_id": "x" }),
        json!({ "index": 0 }),
        json!({ "candidate_set_id": "x", "index": 0, "frame_key": "f00" }),
    ] {
        let response = client.tools_call("find_similar", json!({ "reference": reference }));
        let error = assert_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["field"], json!("reference"));
        assert_eq!(error["details"]["reason"], json!("invalid_reference"));
    }
    let bad_granularity = client.tools_call(
        "find_similar",
        json!({
            "reference": { "asset_id": fixture.a.asset_id },
            "granularity": "sequence"
        }),
    );
    let bad_granularity_error = assert_error(&bad_granularity, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_granularity_error["details"]["field"],
        json!("granularity")
    );

    // Without a configured visual provider, similarity reports a stable conflict.
    let no_provider = client.tools_call(
        "find_similar",
        json!({ "reference": { "asset_id": fixture.a.asset_id } }),
    );
    let no_provider_error = assert_error(&no_provider, ErrorCode::Conflict);
    assert_eq!(
        no_provider_error["details"]["reason"],
        json!("visual_provider_unavailable")
    );
    assert!(no_provider_error["details"]["hint"].is_string());

    // Provider configured but no visual vectors -> visual_index_missing with hint.
    let stub = VisualStub::start();
    configure_visual_provider(&mut fixture.admin, &stub.endpoint);
    let missing_index = client.tools_call(
        "find_similar",
        json!({ "reference": { "asset_id": fixture.a.asset_id } }),
    );
    let missing_index_error = assert_error(&missing_index, ErrorCode::Conflict);
    assert_eq!(
        missing_index_error["details"]["reason"],
        json!("visual_index_missing")
    );
    assert_eq!(
        missing_index_error["details"]["asset_id"],
        json!(fixture.a.asset_id)
    );
    assert!(missing_index_error["details"]["hint"].is_string());

    // Analyze all samples with the stub to build the visual index.
    let analyzed = analyze_visual(
        &mut fixture.admin,
        &[
            fixture.a.asset_id.clone(),
            fixture.b.asset_id.clone(),
            fixture.c.asset_id.clone(),
            fixture.d.asset_id.clone(),
        ],
    );
    assert_eq!(analyzed.status, JobStatus::Succeeded, "{analyzed:?}");

    // Asset-level similarity with identical-source opt-in finds b and c first.
    let response = client.tools_call(
        "find_similar",
        json!({
            "reference": { "asset_id": fixture.a.asset_id },
            "granularity": "asset",
            "limit": 2,
            "include_identical_sources": true
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(
        structured["reference"]["asset_id"],
        json!(fixture.a.asset_id)
    );
    assert_eq!(
        structured["reference"]["version_id"],
        json!(fixture.a.version_id)
    );
    assert!(
        !structured["reference"]["frames"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let items = structured["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let found: std::collections::HashSet<&str> = items
        .iter()
        .map(|item| item["asset_id"].as_str().unwrap())
        .collect();
    assert!(found.contains(fixture.b.asset_id.as_str()));
    assert!(found.contains(fixture.c.asset_id.as_str()));
    for item in items {
        assert_ne!(item["asset_id"], json!(fixture.a.asset_id));
        assert_eq!(
            item["similar_reference"]["reference_asset_id"],
            json!(fixture.a.asset_id)
        );
        assert!(
            item["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason["kind"] == json!("similar")
                    && reason["field"] == json!("visual_similarity"))
        );
    }
    assert_eq!(
        structured["retrieval"]["modes_used"],
        json!(["visual_vector"])
    );
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Find similar:")
    );
    assert!(
        result["content"][2]["text"]
            .as_str()
            .unwrap()
            .contains("similar_reference:")
    );

    // Pagination cursor is bound to the request; tampering is rejected.
    if let Some(cursor) = structured["next_cursor"].as_str() {
        let mut tampered = cursor.to_string();
        tampered.push('x');
        let bad_cursor = client.tools_call(
            "find_similar",
            json!({
                "reference": { "asset_id": fixture.a.asset_id },
                "granularity": "asset",
                "limit": 2,
                "include_identical_sources": true,
                "cursor": tampered
            }),
        );
        let bad_cursor_error = assert_error(&bad_cursor, ErrorCode::InvalidRequest);
        assert_eq!(bad_cursor_error["details"]["field"], json!("cursor"));
        assert_eq!(
            bad_cursor_error["details"]["reason"],
            json!("invalid_cursor")
        );
        let next_page = tool_ok(&client.tools_call(
            "find_similar",
            json!({
                "reference": { "asset_id": fixture.a.asset_id },
                "granularity": "asset",
                "limit": 2,
                "include_identical_sources": true,
                "cursor": cursor
            }),
        ));
        let next_ids: Vec<&str> = next_page["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["asset_id"].as_str().unwrap())
            .collect();
        assert!(next_ids.iter().all(|id| !found.contains(id)));
    }

    // exclude_same_asset=false keeps the reference asset itself.
    let with_self = tool_ok(&client.tools_call(
        "find_similar",
        json!({
            "reference": { "asset_id": fixture.a.asset_id },
            "limit": 5,
            "include_identical_sources": true,
            "exclude_same_asset": false
        }),
    ));
    assert!(
        with_self["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["asset_id"] == json!(fixture.a.asset_id))
    );

    // Frame granularity and explicit frame_key.
    let frame_result = tool_ok(&client.tools_call(
        "find_similar",
        json!({
            "reference": {
                "asset_id": fixture.a.asset_id,
                "sequence_name": "default",
                "frame_key": "f00"
            },
            "granularity": "frame",
            "limit": 5,
            "include_identical_sources": true
        }),
    ));
    assert_eq!(
        frame_result["structuredContent"]["reference"]["frame_key"],
        json!("f00")
    );
    let frame_items = frame_result["structuredContent"]["items"]
        .as_array()
        .unwrap();
    assert!(!frame_items.is_empty());
    for item in frame_items {
        assert_eq!(item["result_level"], json!("frame"));
        assert!(item["frame_key"].is_string());
        assert_eq!(
            item["similar_reference"]["reference_frame_key"],
            json!("f00")
        );
    }

    // Inline previews reuse search preview blocks and keep structuredContent consistent.
    let preview_result = tool_ok(&client.tools_call(
        "find_similar",
        json!({
            "reference": { "asset_id": fixture.a.asset_id },
            "limit": 1,
            "include_identical_sources": true,
            "preview": { "kind": "contact_sheet", "inline": true, "columns": 2 }
        }),
    ));
    let preview_items = preview_result["structuredContent"]["items"]
        .as_array()
        .unwrap();
    assert_eq!(preview_items.len(), 1);
    assert!(preview_items[0]["inline_preview"]["data_base64"].is_string());
    assert!(preview_items[0]["preview_ref"]["preview_id"].is_string());
    let preview_content = preview_result["content"].as_array().unwrap();
    assert!(
        preview_content
            .iter()
            .any(|block| block["type"] == json!("image"))
    );
    assert!(
        preview_content
            .iter()
            .any(|block| block["type"] == json!("resource_link"))
    );

    // Candidate-set item references resolve through the captured version and report state.
    let set = tool_ok(&client.tools_call(
        "manage_candidates",
        json!({
            "action": "create",
            "items": [{
                "asset_id": fixture.a.asset_id,
                "frame_key": "f00"
            }]
        }),
    ));
    let set_id = set["structuredContent"]["candidate_set_id"]
        .as_str()
        .unwrap()
        .to_string();
    let candidate_result = tool_ok(&client.tools_call(
        "find_similar",
        json!({
            "reference": { "candidate_set_id": set_id, "index": 0 },
            "limit": 2,
            "include_identical_sources": true
        }),
    ));
    assert_eq!(
        candidate_result["structuredContent"]["reference"]["candidate_set_id"],
        json!(set_id)
    );
    assert_eq!(
        candidate_result["structuredContent"]["reference"]["candidate_index"],
        json!(0)
    );
    assert_eq!(
        candidate_result["structuredContent"]["reference"]["candidate_state"],
        json!("valid")
    );
    assert_eq!(
        candidate_result["structuredContent"]["reference"]["frame_key"],
        json!("f00")
    );
    assert!(
        !candidate_result["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let missing_item = client.tools_call(
        "find_similar",
        json!({
            "reference": { "candidate_set_id": set_id, "index": 5 },
            "include_identical_sources": true
        }),
    );
    let missing_item_error = assert_error(&missing_item, ErrorCode::NotFound);
    assert_eq!(
        missing_item_error["details"]["reason"],
        json!("candidate_item_not_found")
    );

    drop(client);
    drop(stub);
    fixture.stop();
}

#[test]
fn cancel_job_queued_terminal_already_cancelled_and_ownership() {
    let mut fixture = Fixture::setup_with_env(&[
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "1500"),
    ]);
    let session_a = issue_session(&mut fixture.admin, "p41-cancel-a", CapabilityTier::ReadOnly);
    let session_b = issue_session(&mut fixture.admin, "p41-cancel-b", CapabilityTier::ReadOnly);
    let session_a_id = session_a.session.session_id.clone();
    let session_b_id = session_b.session.session_id.clone();
    let mut client = McpClient::start(&fixture.runtime, &session_a.token);
    client.initialize_and_notify();
    let mut client_b = McpClient::start(&fixture.runtime, &session_b.token);
    client_b.initialize_and_notify();

    // Create an export job owned by session A, wait for terminal, then cancel it.
    let export_dir = fixture._tmp.path().join("cancel-export");
    fs::create_dir_all(&export_dir).expect("export dir");
    let export = tool_ok(&client.tools_call(
        "export_assets",
        json!({
            "target_dir": export_dir.to_string_lossy(),
            "relative_dir": "cancel-job",
            "items": [{ "asset_id": fixture.d.asset_id }],
            "idempotency_key": "p41-cancel-export"
        }),
    ));
    let export_job_id = export["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    let job = wait_job(&mut fixture.admin, &export_job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let terminal = tool_ok(&client.tools_call(
        "cancel_job",
        json!({ "job_id": export_job_id, "reason": "already done" }),
    ));
    assert_eq!(
        terminal["structuredContent"]["cancel_outcome"],
        json!("already_terminal")
    );
    assert_eq!(terminal["structuredContent"]["status"], json!("succeeded"));
    assert_eq!(
        terminal["structuredContent"]["previous_status"],
        json!("succeeded")
    );
    assert_eq!(terminal["structuredContent"]["cancelled"], json!(false));
    let outputs = terminal["structuredContent"]["published_outputs"]
        .as_array()
        .unwrap();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0]["kind"], json!("delivery"));
    assert_eq!(outputs[0]["status"], json!("delivered"));
    assert!(
        terminal["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("cancel_outcome: already_terminal")
    );
    assert!(
        terminal["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("kind=delivery")
    );

    // Keep the worker busy with a slowed export so queued rows stay queued
    // until this test cancels them deterministically.
    let blocker_dir = fixture._tmp.path().join("cancel-blocker");
    fs::create_dir_all(&blocker_dir).expect("blocker dir");
    let blocker = fixture
        .admin
        .assets_export(
            &ExportParams {
                target_dir: blocker_dir.to_string_lossy().into_owned(),
                relative_dir: Some("blocker".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: fixture.d.asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("submit blocker export");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let job = fixture
            .admin
            .jobs_get(&GetJobParams {
                job_id: blocker.job_id.clone(),
            })
            .expect("blocker job view");
        if job.status == JobStatus::Running {
            break;
        }
        assert!(Instant::now() < deadline, "blocker did not start: {job:?}");
        std::thread::sleep(Duration::from_millis(10));
    }

    // A queued session-owned job is cancelled immediately and idempotently.
    let queued_job_id = "018f4c2a-0000-7000-8000-0000000000c1";
    insert_job_row(
        &fixture.library,
        queued_job_id,
        "export_assets",
        "queued",
        "session",
        Some(&session_a_id),
        false,
        json!({}),
        None,
        &[],
    );
    let cancelled = tool_ok(&client.tools_call(
        "cancel_job",
        json!({ "job_id": queued_job_id, "reason": "no longer needed" }),
    ));
    assert_eq!(
        cancelled["structuredContent"]["cancel_outcome"],
        json!("cancelled")
    );
    assert_eq!(
        cancelled["structuredContent"]["previous_status"],
        json!("queued")
    );
    assert_eq!(cancelled["structuredContent"]["status"], json!("cancelled"));
    assert_eq!(cancelled["structuredContent"]["cancelled"], json!(true));
    assert_eq!(
        cancelled["structuredContent"]["reason"],
        json!("no longer needed")
    );
    assert_eq!(
        cancelled["structuredContent"]["published_outputs"],
        json!([])
    );
    assert!(
        cancelled["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("published_outputs: none")
    );
    let again = tool_ok(&client.tools_call("cancel_job", json!({ "job_id": queued_job_id })));
    assert_eq!(
        again["structuredContent"]["cancel_outcome"],
        json!("already_cancelled")
    );
    assert_eq!(again["structuredContent"]["status"], json!("cancelled"));
    assert_eq!(again["structuredContent"]["cancelled"], json!(true));
    assert_eq!(
        again["structuredContent"]["previous_status"],
        json!("cancelled")
    );
    let view = fixture
        .admin
        .jobs_get(&GetJobParams {
            job_id: queued_job_id.to_string(),
        })
        .expect("job view");
    assert_eq!(view.status, JobStatus::Cancelled);
    assert_eq!(view.cancel_reason.as_deref(), Some("no longer needed"));
    let kinds: Vec<&str> = view
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert_eq!(kinds, vec!["queued", "cancelled"]);

    // Unknown jobs and other sessions' hidden jobs are generic not_found.
    let unknown_id = "018f4c2a-0000-7000-8000-0000000000ff";
    let unknown = client.tools_call("cancel_job", json!({ "job_id": unknown_id }));
    let unknown_error = assert_error(&unknown, ErrorCode::NotFound);
    assert_eq!(unknown_error["details"], json!({}));
    let hidden_job_id = "018f4c2a-0000-7000-8000-0000000000c2";
    insert_job_row(
        &fixture.library,
        hidden_job_id,
        "export_assets",
        "queued",
        "session",
        Some(&session_b_id),
        false,
        json!({}),
        None,
        &[],
    );
    let hidden = client.tools_call("cancel_job", json!({ "job_id": hidden_job_id }));
    let hidden_error = assert_error(&hidden, ErrorCode::NotFound);
    assert_eq!(hidden_error["details"], json!({}));

    // A visible library-level job owned by admin is out_of_scope (job_not_owned).
    let admin_job_id = "018f4c2a-0000-7000-8000-0000000000c3";
    insert_job_row(
        &fixture.library,
        admin_job_id,
        "export_assets",
        "queued",
        "admin",
        None,
        true,
        json!({}),
        None,
        &[],
    );
    let admin_job = client.tools_call("cancel_job", json!({ "job_id": admin_job_id }));
    let admin_error = assert_error(&admin_job, ErrorCode::OutOfScope);
    assert_eq!(admin_error["details"]["reason"], json!("job_not_owned"));

    // Session B can cancel its own hidden job.
    let own = tool_ok(&client_b.tools_call("cancel_job", json!({ "job_id": hidden_job_id })));
    assert_eq!(
        own["structuredContent"]["cancel_outcome"],
        json!("cancelled")
    );
    assert_eq!(own["structuredContent"]["status"], json!("cancelled"));
    assert_eq!(own["structuredContent"]["cancelled"], json!(true));

    // The outcome enum decodes the documented snake_case values.
    assert_eq!(
        serde_json::to_value(JobCancelOutcome::AlreadyTerminal).unwrap(),
        json!("already_terminal")
    );

    drop(client);
    drop(client_b);
    fixture.stop();
}
