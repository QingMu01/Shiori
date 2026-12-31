use serde_json::{Value, json};
use shiori_testkit::wait::{job_timeout, wait_until};

use super::support::*;

fn resource_link_uris(response: &Value) -> Vec<String> {
    response["result"]["content"]
        .as_array()
        .expect("content")
        .iter()
        .filter(|block| block["type"] == json!("resource_link"))
        .filter_map(|block| block["uri"].as_str().map(str::to_string))
        .collect()
}

fn generate_preview(
    client: &mut WorkspaceMcp,
    asset_id: &str,
    library: Option<&str>,
) -> (String, Value) {
    let mut args = json!({
        "kind": "frame",
        "frame_selector": "representative",
        "asset_id": asset_id
    });
    if let Some(library) = library {
        args["library"] = json!(library);
    }
    let response = client.tools_call("get_previews", args);
    assert_eq!(
        response["result"]["isError"],
        json!(false),
        "get_previews failed: {response}"
    );
    let preview_id = response["result"]["structuredContent"]["preview"]["preview_id"]
        .as_str()
        .expect("preview id")
        .to_string();
    (preview_id, response)
}

#[test]
fn workspace_single_library_tools_and_qualified_resource_uris() {
    let fixture = WorkspaceFixture::setup();
    let mut client = fixture.start_mcp();
    client.initialize_and_notify();

    // Generate previews from a non-default library and the default library.
    let (b_preview, b_preview_response) =
        generate_preview(&mut client, &fixture.b_hero1.asset_id, Some("core-b"));
    assert_eq!(
        b_preview_response["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );
    assert_eq!(
        b_preview_response["result"]["structuredContent"]["library_id"],
        json!(fixture.b.library_id)
    );
    let expected_b_uri = format!("shiori://library/core-b/preview/{b_preview}");
    assert_eq!(
        resource_link_uris(&b_preview_response),
        vec![expected_b_uri.clone()]
    );
    assert!(tool_text(&b_preview_response).contains(&format!(
        "library: alias=core-b library_id={}",
        fixture.b.library_id
    )));

    let read_b = client.resources_read(&expected_b_uri);
    assert!(
        read_b.get("error").is_none(),
        "qualified preview read failed: {read_b}"
    );
    let contents = &read_b["result"]["contents"][0];
    assert_eq!(contents["uri"], json!(expected_b_uri));
    assert_eq!(
        contents["_meta"]["shiori"]["library_alias"],
        json!("core-b")
    );
    assert_eq!(
        contents["_meta"]["shiori"]["library_id"],
        json!(fixture.b.library_id)
    );
    assert_eq!(
        contents["_meta"]["shiori"]["preview"]["preview_id"],
        json!(b_preview)
    );

    // Unqualified preview URI resolves to the workspace default library.
    let (a_preview, a_preview_response) =
        generate_preview(&mut client, &fixture.a_hero1.asset_id, None);
    let expected_a_uri = format!("shiori://library/core-a/preview/{a_preview}");
    assert_eq!(
        resource_link_uris(&a_preview_response),
        vec![expected_a_uri.clone()]
    );
    let legacy_preview = format!("shiori://preview/{a_preview}");
    let read_legacy = client.resources_read(&legacy_preview);
    assert!(
        read_legacy.get("error").is_none(),
        "legacy preview read failed: {read_legacy}"
    );
    assert_eq!(
        read_legacy["result"]["contents"][0]["uri"],
        json!(legacy_preview)
    );
    assert_eq!(
        read_legacy["result"]["contents"][0]["_meta"]["shiori"]["library_alias"],
        json!("core-a")
    );
    assert_eq!(
        read_legacy["result"]["contents"][0]["_meta"]["shiori"]["library_id"],
        json!(fixture.a.library_id)
    );
    // The b preview is not visible through the default library.
    let cross = client.resources_read(&format!("shiori://preview/{b_preview}"));
    assert_eq!(cross["error"]["code"], json!(-32000));
    assert_eq!(cross["error"]["data"]["code"], json!("not_found"));

    // read_content yields a qualified resource link and structured resource_uri.
    let content_response = client.tools_call(
        "read_content",
        json!({
            "asset_id": fixture.b_hero1.asset_id,
            "version_id": fixture.b_hero1.version_id,
            "file_role": "primary",
            "library": "core-b"
        }),
    );
    assert_eq!(
        content_response["result"]["isError"],
        json!(false),
        "read_content failed: {content_response}"
    );
    let expected_content_uri = format!(
        "shiori://library/core-b/content/{}/{}/primary",
        fixture.b_hero1.asset_id, fixture.b_hero1.version_id
    );
    assert_eq!(
        content_response["result"]["structuredContent"]["resource_uri"],
        json!(expected_content_uri)
    );
    assert_eq!(
        content_response["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );
    assert_eq!(
        resource_link_uris(&content_response),
        vec![expected_content_uri.clone()]
    );
    let read_content = client.resources_read(&expected_content_uri);
    assert!(
        read_content.get("error").is_none(),
        "qualified content read failed: {read_content}"
    );
    let meta = &read_content["result"]["contents"][0]["_meta"]["shiori"];
    assert_eq!(
        read_content["result"]["contents"][0]["uri"],
        json!(expected_content_uri)
    );
    assert_eq!(meta["library_alias"], json!("core-b"));
    assert_eq!(meta["library_id"], json!(fixture.b.library_id));
    assert_eq!(meta["file_role"], json!("primary"));
    assert_eq!(meta["asset_id"], json!(fixture.b_hero1.asset_id));

    // Unqualified content URI resolves to the default library; non-default
    // content is not visible there.
    let legacy_content = format!(
        "shiori://content/{}/{}/primary",
        fixture.a_hero1.asset_id, fixture.a_hero1.version_id
    );
    let read_legacy_content = client.resources_read(&legacy_content);
    assert!(read_legacy_content.get("error").is_none());
    assert_eq!(
        read_legacy_content["result"]["contents"][0]["uri"],
        json!(legacy_content)
    );
    assert_eq!(
        read_legacy_content["result"]["contents"][0]["_meta"]["shiori"]["library_alias"],
        json!("core-a")
    );
    let cross_content = client.resources_read(&format!(
        "shiori://content/{}/{}/primary",
        fixture.b_hero1.asset_id, fixture.b_hero1.version_id
    ));
    assert_eq!(cross_content["error"]["code"], json!(-32000));
    assert_eq!(cross_content["error"]["data"]["code"], json!("not_found"));

    // get_assets follows single-library selection and attribution.
    let get_assets = client.tools_call(
        "get_assets",
        json!({
            "library": fixture.b.library_id,
            "items": [{ "asset_id": fixture.b_hero1.asset_id }]
        }),
    );
    assert_eq!(get_assets["result"]["isError"], json!(false));
    assert_eq!(
        get_assets["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );
    assert_eq!(
        get_assets["result"]["structuredContent"]["items"][0]["asset_id"],
        json!(fixture.b_hero1.asset_id)
    );

    // Workspace search_assets card previews use qualified resource links.
    let search = client.tools_call(
        "search_assets",
        json!({
            "query": "Hero",
            "library": "core-b",
            "preview": { "kind": "contact_sheet", "columns": 2 }
        }),
    );
    assert_eq!(search["result"]["isError"], json!(false));
    assert_eq!(
        search["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );
    let cards = search["result"]["structuredContent"]["items"]
        .as_array()
        .unwrap();
    assert!(!cards.is_empty());
    if let Some(preview_ref) = cards[0].get("preview_ref") {
        let preview_id = preview_ref["preview_id"].as_str().expect("preview id");
        let uri = format!("shiori://library/core-b/preview/{preview_id}");
        assert!(
            resource_link_uris(&search).contains(&uri),
            "search card hint missing qualified URI {uri}: {search}"
        );
    }

    client.close_and_wait();
    drop(fixture);
}

#[test]
fn workspace_single_library_candidates_jobs_export_and_target_overlap() {
    let fixture = WorkspaceFixture::setup();
    let mut client = fixture.start_mcp();
    client.initialize_and_notify();

    // Candidate sets are session- and library-scoped.
    let created = client.tools_call(
        "manage_candidates",
        json!({
            "action": "create",
            "library": "core-b",
            "name": "b-only",
            "items": [{ "asset_id": fixture.b_hero1.asset_id }]
        }),
    );
    assert_eq!(created["result"]["isError"], json!(false), "{created}");
    assert_eq!(
        created["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );
    let candidate_set_id = created["result"]["structuredContent"]["candidate_set_id"]
        .as_str()
        .expect("candidate set id")
        .to_string();
    let fetched = client.tools_call(
        "manage_candidates",
        json!({
            "action": "get",
            "library": "core-b",
            "candidate_set_id": candidate_set_id,
            "include_assets": true
        }),
    );
    assert_eq!(fetched["result"]["isError"], json!(false), "{fetched}");
    assert_eq!(
        fetched["result"]["structuredContent"]["library_id"],
        json!(fixture.b.library_id)
    );
    // The same set ID is not visible in the default library.
    let other = client.tools_call(
        "manage_candidates",
        json!({ "action": "get", "candidate_set_id": candidate_set_id }),
    );
    assert_eq!(tool_error_code(&other), Some("not_found"));
    assert!(tool_text(&other).contains("not_found"));

    // Candidate preview resource_link uses the qualified workspace URI.
    let preview = client.tools_call(
        "manage_candidates",
        json!({
            "action": "preview",
            "library": "core-b",
            "candidate_set_id": candidate_set_id,
            "index": 0,
            "kind": "contact_sheet",
            "columns": 2
        }),
    );
    assert_eq!(preview["result"]["isError"], json!(false), "{preview}");
    let candidate_preview_id = preview["result"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == json!("resource_link"))
        .and_then(|block| block["uri"].as_str())
        .expect("candidate preview link")
        .to_string();
    assert!(
        candidate_preview_id.starts_with("shiori://library/core-b/preview/pv_"),
        "unexpected preview uri {candidate_preview_id}"
    );
    let read_candidate_preview = client.resources_read(&candidate_preview_id);
    assert!(read_candidate_preview.get("error").is_none());

    // Export target overlapping any workspace library/runtime directory is
    // rejected before task or approval creation.
    let inside_b_library = fixture.b.ws.library.join("export-inside");
    std::fs::create_dir_all(&inside_b_library).expect("create target");
    let parent_of_b_library = fixture.b.ws.library.parent().expect("parent").to_path_buf();
    let inside_b_runtime = fixture.b.ws.runtime.join("export-inside");
    std::fs::create_dir_all(&inside_b_runtime).expect("create runtime target");
    for forbidden_target in [
        inside_b_library.to_string_lossy().into_owned(),
        parent_of_b_library.to_string_lossy().into_owned(),
        inside_b_runtime.to_string_lossy().into_owned(),
    ] {
        let rejected = client.tools_call(
            "export_assets",
            json!({
                "target_dir": forbidden_target,
                "library": "core-a",
                "spec": { "mode": "source_files" },
                "items": [{ "asset_id": fixture.a_hero1.asset_id }]
            }),
        );
        assert_eq!(
            tool_error_code(&rejected),
            Some("invalid_request"),
            "{rejected}"
        );
        assert_eq!(tool_error_reason(&rejected), Some("path_not_allowed"));
        assert_eq!(
            rejected["result"]["structuredContent"]["error"]["details"]["field"],
            json!("target_dir")
        );
        let serialized = serde_json::to_string(&rejected).expect("json");
        assert!(!serialized.contains(&fixture.b.library_dir()));
        assert!(!serialized.contains(&fixture.b.runtime_dir()));
    }

    // A valid export runs against the selected library and its job is
    // isolated to that library.
    let valid_target = fixture._hub_tmp.path().join("export-out");
    std::fs::create_dir_all(&valid_target).expect("valid target");
    let exported = client.tools_call(
        "export_assets",
        json!({
            "target_dir": valid_target.to_string_lossy(),
            "library": "core-b",
            "spec": { "mode": "source_files" },
            "items": [{ "asset_id": fixture.b_hero1.asset_id }]
        }),
    );
    assert_eq!(exported["result"]["isError"], json!(false), "{exported}");
    assert_eq!(
        exported["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );
    assert_eq!(
        exported["result"]["structuredContent"]["library_id"],
        json!(fixture.b.library_id)
    );
    let job_id = exported["result"]["structuredContent"]["job_id"]
        .as_str()
        .expect("export job id")
        .to_string();
    wait_until("export job finishes", job_timeout(), || {
        let job = client.tools_call("get_job", json!({ "job_id": job_id, "library": "core-b" }));
        (job["result"]["isError"] == json!(false)
            && matches!(
                job["result"]["structuredContent"]["status"].as_str(),
                Some("succeeded" | "partial" | "failed" | "cancelled")
            ))
        .then_some(())
    });
    let other_job = client.tools_call("get_job", json!({ "job_id": job_id }));
    assert_eq!(
        tool_error_code(&other_job),
        Some("not_found"),
        "{other_job}"
    );

    let deleted = client.tools_call(
        "manage_candidates",
        json!({
            "action": "delete",
            "library": "core-b",
            "candidate_set_id": candidate_set_id
        }),
    );
    assert_eq!(deleted["result"]["isError"], json!(false));
    client.close_and_wait();
    drop(fixture);
}
