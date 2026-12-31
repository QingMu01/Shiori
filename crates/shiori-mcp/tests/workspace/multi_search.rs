use serde_json::{Value, json};

use super::support::*;

fn search_multi(client: &mut WorkspaceMcp, extra: Value) -> Value {
    let mut args = json!({ "query": "Hero" });
    if let Some(object) = args.as_object_mut() {
        for (key, value) in extra.as_object().expect("extra object") {
            object.insert(key.clone(), value.clone());
        }
    }
    client.tools_call("search_assets", args)
}

#[test]
fn workspace_multi_search_merges_dedups_paginates_and_reports_attribution() {
    let fixture = WorkspaceFixture::setup();
    let mut client = fixture.start_mcp();
    client.initialize_and_notify();

    let first_page = search_multi(
        &mut client,
        json!({ "libraries": ["core-a", "core-b"], "limit": 2 }),
    );
    assert_eq!(
        first_page["result"]["isError"],
        json!(false),
        "{first_page}"
    );
    let structured = &first_page["result"]["structuredContent"];
    assert_eq!(structured["query"], json!("Hero"));
    assert_eq!(structured["coverage"]["requested"], json!(2));
    assert_eq!(structured["coverage"]["online"], json!(2));
    assert_eq!(structured["coverage"]["offline"], json!(0));
    assert_eq!(structured["coverage"]["partial"], json!(false));
    assert_eq!(
        structured["index_generations"][&fixture.a.library_id],
        structured["index_generations"][&fixture.a.library_id]
    );
    assert!(
        structured["index_generations"]
            .as_object()
            .unwrap()
            .contains_key(&fixture.a.library_id)
    );
    assert!(
        structured["index_generations"]
            .as_object()
            .unwrap()
            .contains_key(&fixture.b.library_id)
    );
    assert_eq!(structured["has_more"], json!(true));
    assert_eq!(structured["truncated"], json!(false));
    assert_eq!(
        structured["notes"],
        json!(["hub_rrf_merge", "mixed_model_spaces"])
    );
    let cursor = structured["next_cursor"]
        .as_str()
        .expect("cursor")
        .to_string();

    let items = structured["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    for item in items {
        assert!(item["library_alias"].is_string());
        assert!(item["library_id"].is_string());
        assert!(item["library_name"].is_string());
        assert!(item["rank"].as_u64().is_some());
        assert!(item["score"].as_f64().is_some());
        assert!(item["duplicate_sources"].is_array());
        assert_eq!(item["shared_version_id"], json!(false));
    }
    let text = tool_text(&first_page);
    assert!(
        text.contains("coverage: requested=2 online=2 offline=0"),
        "{text}"
    );
    assert!(text.contains("index_generations:"), "{text}");
    assert!(text.contains("next_cursor:"), "{text}");
    assert!(text.contains("library: alias="), "{text}");

    let second_page = search_multi(
        &mut client,
        json!({
            "libraries": ["core-a", "core-b"],
            "limit": 2,
            "cursor": cursor
        }),
    );
    assert_eq!(
        second_page["result"]["isError"],
        json!(false),
        "{second_page}"
    );
    let second = &second_page["result"]["structuredContent"];
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["has_more"], json!(false));
    assert!(second.get("next_cursor").is_none());

    let mut seen = std::collections::BTreeSet::new();
    for item in items.iter().chain(second["items"].as_array().unwrap()) {
        seen.insert(item["asset_id"].as_str().unwrap().to_string());
    }
    assert_eq!(
        seen,
        std::collections::BTreeSet::from([
            fixture.a_hero1.asset_id.clone(),
            fixture.a_hero2.asset_id.clone(),
            fixture.b_hero1.asset_id.clone(),
        ])
    );

    // A library_id is accepted in the explicit selector list.
    let by_id = search_multi(
        &mut client,
        json!({ "libraries": [fixture.b.library_id], "limit": 5 }),
    );
    assert_eq!(by_id["result"]["isError"], json!(false), "{by_id}");
    assert_eq!(
        by_id["result"]["structuredContent"]["coverage"]["requested"],
        json!(1)
    );
    assert_eq!(
        by_id["result"]["structuredContent"]["items"][0]["library_alias"],
        json!("core-b")
    );
    assert_eq!(
        by_id["result"]["structuredContent"]["items"][0]["library_id"],
        json!(fixture.b.library_id)
    );

    // Duplicate content deduplicates, keeping the alternate source.
    let shared = client.tools_call(
        "search_assets",
        json!({ "query": "Shared", "libraries": ["core-a", "core-b"] }),
    );
    assert_eq!(shared["result"]["isError"], json!(false), "{shared}");
    let shared_items = shared["result"]["structuredContent"]["items"]
        .as_array()
        .unwrap();
    assert_eq!(shared_items.len(), 1);
    let duplicate_sources = shared_items[0]["duplicate_sources"].as_array().unwrap();
    assert_eq!(duplicate_sources.len(), 1);
    assert_ne!(
        duplicate_sources[0]["library_id"],
        shared_items[0]["library_id"]
    );
    assert!(
        duplicate_sources[0]["asset_id"] == json!(fixture.a_shared.asset_id)
            || duplicate_sources[0]["asset_id"] == json!(fixture.b_shared.asset_id)
    );
    assert_eq!(shared_items[0]["shared_version_id"], json!(false));
    assert!(
        shared_items[0]["asset_id"] == json!(fixture.a_shared.asset_id)
            || shared_items[0]["asset_id"] == json!(fixture.b_shared.asset_id)
    );
    let shared_text = tool_text(&shared);
    assert!(
        shared_text.contains("duplicate_sources: 1"),
        "{shared_text}"
    );
    assert!(shared_text.contains("duplicate_source[0]"), "{shared_text}");

    // Multi-search card resource links use workspace-qualified URIs.
    let with_preview = search_multi(
        &mut client,
        json!({
            "libraries": ["core-b"],
            "limit": 5,
            "preview": { "kind": "contact_sheet", "columns": 2 }
        }),
    );
    assert_eq!(
        with_preview["result"]["isError"],
        json!(false),
        "{with_preview}"
    );
    let card = &with_preview["result"]["structuredContent"]["items"][0];
    if let Some(preview_ref) = card.get("preview_ref") {
        let preview_id = preview_ref["preview_id"].as_str().unwrap();
        let expected = format!("shiori://library/core-b/preview/{preview_id}");
        let links: Vec<String> = with_preview["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|block| block["type"] == json!("resource_link"))
            .filter_map(|block| block["uri"].as_str().map(str::to_string))
            .collect();
        assert!(
            links.contains(&expected),
            "missing qualified multi preview link {expected}: {links:?}"
        );
        let read = client.resources_read(&expected);
        assert!(
            read.get("error").is_none(),
            "qualified preview read failed: {read}"
        );
    }

    client.close_and_wait();
    drop(fixture);
}

#[test]
fn workspace_multi_search_cursor_conflicts_offline_and_generation_changes() {
    let mut fixture = WorkspaceFixture::setup();
    let mut client = fixture.start_mcp();
    client.initialize_and_notify();

    // Establish sessions and a cursor while both libraries are online.
    let base = search_multi(
        &mut client,
        json!({ "libraries": ["core-a", "core-b"], "limit": 1 }),
    );
    assert_eq!(base["result"]["isError"], json!(false), "{base}");
    let cursor = base["result"]["structuredContent"]["next_cursor"]
        .as_str()
        .expect("base cursor")
        .to_string();

    // Cursor binding conflicts across query/filter/limit/libraries selection.
    let changed_query = client.tools_call(
        "search_assets",
        json!({ "query": "Shared", "libraries": ["core-a", "core-b"], "limit": 1, "cursor": cursor }),
    );
    assert_eq!(
        tool_error_code(&changed_query),
        Some("invalid_request"),
        "{changed_query}"
    );
    assert_eq!(tool_error_reason(&changed_query), Some("cursor_mismatch"));
    let changed_filter = client.tools_call(
        "search_assets",
        json!({
            "query": "Hero",
            "libraries": ["core-a", "core-b"],
            "limit": 1,
            "filters": { "mime": "image/png" },
            "cursor": cursor
        }),
    );
    assert_eq!(tool_error_reason(&changed_filter), Some("cursor_mismatch"));
    let changed_limit = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "libraries": ["core-a", "core-b"], "limit": 2, "cursor": cursor }),
    );
    assert_eq!(tool_error_reason(&changed_limit), Some("cursor_mismatch"));
    let changed_libraries = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "libraries": ["core-a"], "limit": 1, "cursor": cursor }),
    );
    assert_eq!(
        tool_error_reason(&changed_libraries),
        Some("cursor_mismatch")
    );
    let malformed = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "libraries": ["core-a", "core-b"], "limit": 1, "cursor": "not-a-cursor" }),
    );
    assert_eq!(tool_error_reason(&malformed), Some("invalid_cursor"));

    // Index generation change invalidates a cursor with a conflict.
    let _new_asset = fixture
        .b
        .import_png("hero-b-2.png", "Hero Delta", &solid_png(7), "/hero/b2");
    fixture.b.wait_search("Hero", 2);
    let generation_changed = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "libraries": ["core-a", "core-b"], "limit": 1, "cursor": cursor }),
    );
    assert_eq!(
        tool_error_code(&generation_changed),
        Some("conflict"),
        "{generation_changed}"
    );
    assert_eq!(
        tool_error_reason(&generation_changed),
        Some("index_generation_changed")
    );
    let details = &generation_changed["result"]["structuredContent"]["error"]["details"];
    assert_eq!(details["library_id"], json!(fixture.b.library_id));
    assert_eq!(details["library_alias"], json!("core-b"));

    // A fresh cursor issued online fails with library_offline after a library
    // goes offline.
    let fresh = search_multi(
        &mut client,
        json!({ "libraries": ["core-a", "core-b"], "limit": 1 }),
    );
    let fresh_cursor = fresh["result"]["structuredContent"]["next_cursor"]
        .as_str()
        .expect("fresh cursor")
        .to_string();
    fixture.b.ws.stop_core();

    let partial = search_multi(
        &mut client,
        json!({ "libraries": ["core-a", "core-b"], "limit": 5 }),
    );
    assert_eq!(partial["result"]["isError"], json!(false), "{partial}");
    let partial_structured = &partial["result"]["structuredContent"];
    assert_eq!(partial_structured["coverage"]["requested"], json!(2));
    assert_eq!(partial_structured["coverage"]["online"], json!(1));
    assert_eq!(partial_structured["coverage"]["offline"], json!(1));
    assert_eq!(partial_structured["coverage"]["partial"], json!(true));
    assert_eq!(
        partial_structured["coverage"]["libraries"][1]["library_alias"],
        json!("core-b")
    );
    assert_eq!(
        partial_structured["coverage"]["libraries"][1]["error_code"],
        json!("library_offline")
    );
    assert_eq!(partial_structured["truncated"], json!(true));
    assert!(
        partial_structured["truncation_reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("offline_libraries"))
    );
    for item in partial_structured["items"].as_array().unwrap() {
        assert_eq!(item["library_alias"], json!("core-a"));
    }

    let offline_cursor = client.tools_call(
        "search_assets",
        json!({
            "query": "Hero",
            "libraries": ["core-a", "core-b"],
            "limit": 1,
            "cursor": fresh_cursor
        }),
    );
    assert_eq!(
        tool_error_code(&offline_cursor),
        Some("conflict"),
        "{offline_cursor}"
    );
    assert_eq!(tool_error_reason(&offline_cursor), Some("library_offline"));
    assert_eq!(
        offline_cursor["result"]["structuredContent"]["error"]["details"]["library_id"],
        json!(fixture.b.library_id)
    );

    // All libraries offline returns an empty result with full offline coverage.
    fixture.a.ws.stop_core();
    let all_offline = search_multi(
        &mut client,
        json!({ "libraries": ["core-a", "core-b"], "limit": 5 }),
    );
    assert_eq!(
        all_offline["result"]["isError"],
        json!(false),
        "{all_offline}"
    );
    let all_structured = &all_offline["result"]["structuredContent"];
    assert_eq!(all_structured["items"], json!([]));
    assert_eq!(all_structured["coverage"]["requested"], json!(2));
    assert_eq!(all_structured["coverage"]["online"], json!(0));
    assert_eq!(all_structured["coverage"]["offline"], json!(2));
    assert!(
        all_structured["notes"]
            .as_array()
            .unwrap()
            .contains(&json!("all_libraries_offline"))
    );
    assert!(
        all_structured["index_generations"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert_eq!(all_structured["truncated"], json!(true));

    client.close_and_wait();
    drop(fixture);
}
