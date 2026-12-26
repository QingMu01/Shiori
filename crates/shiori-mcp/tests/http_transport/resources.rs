use super::support::*;
use super::*;

#[test]
fn http_search_pagination_missing_fields_errors_and_stale_version() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "search-http", CapabilityTier::ReadOnly);
    let ready = fixture._tmp.path().join("search-ready.json");
    let stdout = fixture._tmp.path().join("search.stdout");
    let stderr = fixture._tmp.path().join("search.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();
    let mut stdio = McpClient::start(&fixture.runtime, &token);
    let init = stdio.request_value(rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "search", "version": "1" }
        }),
    ));
    assert_eq!(
        http_rpc_at(
            addr,
            &token,
            &rpc_request(
                json!(1),
                "initialize",
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "search", "version": "1" }
                })
            )
        ),
        init
    );

    // limit/next_cursor paging over the four fixture assets.
    let first_body = rpc_request(
        json!(2),
        "tools/call",
        json!({"name":"search_assets","arguments":{"limit":2}}),
    );
    let stdio_first = assert_success_tool(&stdio.request_value(first_body.clone()));
    let http_first = assert_success_tool(&http_rpc_at(addr, &token, &first_body));
    assert_eq!(
        normalize_search_result(stdio_first.clone()),
        normalize_search_result(http_first.clone())
    );
    let first_structured = &http_first["structuredContent"];
    assert_eq!(first_structured["has_more"], json!(true));
    let cursor = first_structured["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_string();
    let first_ids: Vec<String> = first_structured["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["asset_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(first_ids.len(), 2);

    let second_body = rpc_request(
        json!(3),
        "tools/call",
        json!({"name":"search_assets","arguments":{"limit":2,"cursor":cursor}}),
    );
    let stdio_second = assert_success_tool(&stdio.request_value(second_body.clone()));
    let http_second = assert_success_tool(&http_rpc_at(addr, &token, &second_body));
    assert_eq!(
        normalize_search_result(stdio_second),
        normalize_search_result(http_second.clone())
    );
    let second_structured = &http_second["structuredContent"];
    assert_eq!(second_structured["has_more"], json!(false));
    assert!(
        second_structured
            .get("next_cursor")
            .is_none_or(Value::is_null)
    );
    let second_ids: Vec<String> = second_structured["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["asset_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(second_ids.len(), 2);
    assert!(second_ids.iter().all(|id| !first_ids.contains(id)));

    // Missing-field keyset paging uses asset_id order and the same cursor.
    let mut missing_ids = Vec::new();
    let mut next_cursor: Option<String> = None;
    for page in 0..4 {
        let mut arguments = json!({
            "filters": { "missing_fields": ["notes"] },
            "limit": 1
        });
        if let Some(cursor) = next_cursor.take() {
            arguments["cursor"] = json!(cursor);
        }
        let body = rpc_request(
            json!(10 + page),
            "tools/call",
            json!({"name":"search_assets","arguments":arguments}),
        );
        let result = assert_success_tool(&http_rpc_at(addr, &token, &body));
        if page == 0 {
            let stdio_result = assert_success_tool(&stdio.request_value(body.clone()));
            assert_eq!(
                normalize_search_result(stdio_result),
                normalize_search_result(result.clone())
            );
        }
        let structured = &result["structuredContent"];
        let items = structured["items"].as_array().expect("items");
        assert_eq!(items.len(), 1, "page {page}: {structured}");
        missing_ids.push(items[0]["asset_id"].as_str().unwrap().to_string());
        let has_more = structured["has_more"].as_bool().expect("has_more");
        if has_more {
            next_cursor = structured["next_cursor"].as_str().map(str::to_string);
            assert!(next_cursor.is_some());
        } else {
            assert!(next_cursor.is_none());
            break;
        }
    }
    missing_ids.sort();
    missing_ids.dedup();
    assert_eq!(missing_ids.len(), 4, "ids: {missing_ids:?}");
    let mut sorted = missing_ids.clone();
    sorted.sort();
    assert_eq!(missing_ids, sorted);

    // Invalid cursor and schema errors stay HTTP 200 tool errors and match stdio.
    for body in [
        rpc_request(
            json!(20),
            "tools/call",
            json!({"name":"search_assets","arguments":{"cursor":"not-a-valid-cursor"}}),
        ),
        rpc_request(
            json!(21),
            "tools/call",
            json!({"name":"search_assets","arguments":{"limit":51}}),
        ),
        rpc_request(
            json!(22),
            "tools/call",
            json!({"name":"get_assets","arguments":{}}),
        ),
    ] {
        let stdio_response = stdio.request_value(body.clone());
        let http_response = http_rpc_at(addr, &token, &body);
        assert_eq!(stdio_response, http_response);
        let error = assert_tool_error_response(&http_response);
        assert_eq!(error["code"], json!("invalid_request"));
    }
    let bad_cursor = http_tool_at(
        addr,
        &token,
        "search_assets",
        json!({"cursor":"not-a-valid-cursor"}),
    );
    let bad_cursor_error = assert_tool_error_response(&bad_cursor);
    assert_eq!(
        bad_cursor_error["details"]["reason"],
        json!("invalid_cursor")
    );
    assert_eq!(bad_cursor_error["details"]["field"], json!("cursor"));

    let bad_limit = http_tool_at(addr, &token, "search_assets", json!({"limit":51}));
    let bad_limit_error = assert_tool_error_response(&bad_limit);
    assert_eq!(bad_limit_error["details"]["field"], json!("limit"));
    assert_eq!(bad_limit_error["details"]["reason"], json!("out_of_range"));

    let bad_get = http_tool_at(addr, &token, "get_assets", json!({}));
    let bad_get_error = assert_tool_error_response(&bad_get);
    assert_eq!(bad_get_error["details"]["field"], json!("items"));
    assert_eq!(bad_get_error["details"]["reason"], json!("missing_field"));

    drop(stdio);
    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    // Stale version error is mapped identically over both transports.
    let full = issue_session(
        &mut fixture.admin,
        "stale-http",
        CapabilityTier::FullContentWrite,
    );
    let stale_ready = fixture._tmp.path().join("stale-ready.json");
    let stale_stdout = fixture._tmp.path().join("stale.stdout");
    let stale_stderr = fixture._tmp.path().join("stale.stderr");
    let stale_server = HttpServer::start(
        &fixture.runtime,
        &full.token,
        &[],
        "127.0.0.1:0",
        &stale_ready,
        &stale_stdout,
        &stale_stderr,
    );
    let mut stale_stdio = McpClient::start(&fixture.runtime, &full.token);
    stale_stdio.initialize_and_notify();
    let stale_body = rpc_request(
        json!(30),
        "tools/call",
        json!({
            "name": "set_frame_structure",
            "arguments": {
                "asset_id": fixture.a.asset_id,
                "expected_version": fixture.b.version_id,
                "frame_structure": grid_frame_structure(24.0),
                "dry_run": true
            }
        }),
    );
    let stdio_stale = stale_stdio.request_value(stale_body.clone());
    let http_stale = http_rpc_at(stale_server.addr, &full.token, &stale_body);
    assert_eq!(stdio_stale, http_stale);
    let stale_error = assert_tool_error_response(&http_stale);
    assert_eq!(stale_error["code"], json!("stale_version"));
    assert_eq!(
        stale_error["details"]["current"]["current_version_id"],
        json!(fixture.a.version_id)
    );
    drop(stale_stdio);
    let status = stale_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

#[test]
fn http_resources_content_preview_errors_and_revocation() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "resource-http",
        CapabilityTier::ReadOnly,
    );
    let ready = fixture._tmp.path().join("res-ready.json");
    let stdout = fixture._tmp.path().join("res.stdout");
    let stderr = fixture._tmp.path().join("res.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();
    let mut stdio = McpClient::start(&fixture.runtime, &token);
    let init = rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "resources", "version": "1" }
        }),
    );
    assert_eq!(
        stdio.request_value(init.clone()),
        http_rpc_at(addr, &token, &init)
    );

    // get_previews returns text, image and resource_link blocks on HTTP.
    let preview_body = rpc_request(
        json!(2),
        "tools/call",
        json!({"name":"get_previews","arguments":{
            "asset_id": fixture.a.asset_id,
            "version_id": fixture.a.version_id,
            "kind": "filmstrip"
        }}),
    );
    let stdio_preview = assert_success_tool(&stdio.request_value(preview_body.clone()));
    let http_preview = assert_success_tool(&http_rpc_at(addr, &token, &preview_body));
    assert_eq!(stdio_preview, http_preview);
    let preview_blocks = http_preview["content"].as_array().expect("blocks");
    let block_types: Vec<&str> = preview_blocks
        .iter()
        .map(|block| block["type"].as_str().expect("block type"))
        .collect();
    assert_eq!(block_types, vec!["text", "image", "resource_link"]);
    assert_eq!(preview_blocks[1]["mimeType"], json!("image/png"));
    assert!(preview_blocks[1]["data"].as_str().is_some());
    let preview_id = http_preview["structuredContent"]["preview"]["preview_id"]
        .as_str()
        .expect("preview id")
        .to_string();
    let preview_uri = format!("shiori://preview/{preview_id}");
    assert_eq!(preview_blocks[2]["uri"], json!(preview_uri));
    assert_eq!(
        preview_blocks[2]["name"],
        json!(format!("preview {preview_id}"))
    );

    // resources/list is static empty without touching Core.
    let listed_body = rpc_request(json!(3), "resources/list", json!({}));
    let stdio_list = stdio.request_value(listed_body.clone());
    let http_list = http_rpc_at(addr, &token, &listed_body);
    assert_eq!(stdio_list, http_list);
    assert_eq!(http_list["result"], json!({ "resources": [] }));

    // resources/read preview resource matches stdio and carries manifest meta.
    let preview_read_body = rpc_request(json!(4), "resources/read", json!({ "uri": preview_uri }));
    let stdio_preview_read = stdio.request_value(preview_read_body.clone());
    let http_preview_read = http_rpc_at(addr, &token, &preview_read_body);
    assert_eq!(stdio_preview_read, http_preview_read);
    let preview_contents = http_preview_read["result"]["contents"].as_array().unwrap();
    assert_eq!(preview_contents.len(), 1);
    assert_eq!(preview_contents[0]["uri"], json!(preview_uri));
    assert_eq!(preview_contents[0]["mimeType"], json!("image/png"));
    assert_eq!(preview_contents[0]["blob"], preview_blocks[1]["data"]);
    assert_eq!(
        preview_contents[0]["_meta"]["shiori"]["preview"],
        http_preview["structuredContent"]["preview"]
    );

    // resources/read content resource returns the original bytes and metadata.
    let content_uri = format!(
        "shiori://content/{}/{}/primary",
        fixture.a.asset_id, fixture.a.version_id
    );
    let content_read_body = rpc_request(json!(5), "resources/read", json!({ "uri": content_uri }));
    let stdio_content_read = stdio.request_value(content_read_body.clone());
    let http_content_read = http_rpc_at(addr, &token, &content_read_body);
    assert_eq!(stdio_content_read, http_content_read);
    let entry = &http_content_read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(content_uri));
    assert_eq!(entry["mimeType"], json!("image/png"));
    assert!(entry["blob"].as_str().is_some());
    let meta = &entry["_meta"]["shiori"];
    assert_eq!(meta["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(meta["version_id"], json!(fixture.a.version_id));
    assert_eq!(meta["file_role"], json!("primary"));
    assert_eq!(meta["ordinal"], json!(0));
    assert_eq!(meta["sha256"], json!(fixture.samples.atlas_sha256));
    assert_eq!(meta["size_bytes"], json!(fixture.samples.atlas_len));

    // Resource errors: malformed URI -> -32602; missing/invisible -> generic -32000 not_found.
    for uri in [
        "shiori://content/not-a-uuid/not-a-uuid/primary",
        "shiori://content/018f4c2a-0000-7000-8000-000000000001/018f4c2a-0000-7000-8000-000000000002",
        "shiori://content/018f4c2a-0000-7000-8000-000000000001/018f4c2a-0000-7000-8000-000000000002/primary?x=1",
        "shiori://preview/not-a-preview-id",
        "shiori://preview/pv_0123456789abcdef0123456789abcdef/extra",
    ] {
        let body = rpc_request(json!(6), "resources/read", json!({ "uri": uri }));
        let stdio_response = stdio.request_value(body.clone());
        let http_response = http_rpc_at(addr, &token, &body);
        assert_eq!(stdio_response, http_response, "uri {uri}");
        assert_eq!(http_response["error"]["code"], json!(-32602), "uri {uri}");
    }
    let bad_params = rpc_request(json!(7), "resources/read", json!({}));
    assert_eq!(
        stdio.request_value(bad_params.clone()),
        http_rpc_at(addr, &token, &bad_params)
    );
    assert_eq!(
        http_rpc_at(addr, &token, &bad_params)["error"]["code"],
        json!(-32602)
    );
    for uri in [
        "shiori://preview/dpv_0123456789abcdef0123456789abcdef".to_string(),
        "shiori://preview/pv_ffffffffffffffffffffffffffffffff".to_string(),
        format!(
            "shiori://content/{}/{}/primary",
            "018f4c2a-0000-7000-8000-000000000099", fixture.a.version_id
        ),
    ] {
        let body = rpc_request(json!(8), "resources/read", json!({ "uri": uri }));
        let stdio_response = stdio.request_value(body.clone());
        let http_response = http_rpc_at(addr, &token, &body);
        assert_eq!(stdio_response, http_response, "uri {uri}");
        let error = &http_response["error"];
        assert_eq!(error["code"], json!(-32000), "uri {uri}");
        assert_eq!(error["message"], json!("resource read failed"));
        assert_eq!(error["data"]["code"], json!("not_found"));
        assert_eq!(error["data"]["message"], json!("resource not found"));
        assert_eq!(error["data"]["details"], json!({}));
    }

    // read_content full image vs ranged/truncated blocks on HTTP.
    let read_full_body = rpc_request(
        json!(9),
        "tools/call",
        json!({"name":"read_content","arguments":{"asset_id":fixture.a.asset_id}}),
    );
    let stdio_full = assert_success_tool(&stdio.request_value(read_full_body.clone()));
    let http_full = assert_success_tool(&http_rpc_at(addr, &token, &read_full_body));
    assert_eq!(stdio_full, http_full);
    let full_blocks = http_full["content"].as_array().unwrap();
    let full_types: Vec<&str> = full_blocks
        .iter()
        .map(|block| block["type"].as_str().unwrap())
        .collect();
    assert_eq!(full_types, vec!["text", "image", "resource_link"]);
    assert_eq!(http_full["structuredContent"]["encoding"], json!("base64"));
    assert!(http_full["structuredContent"].get("data_base64").is_none());
    assert_eq!(
        http_full["structuredContent"]["resource_uri"],
        json!(content_uri)
    );

    let read_range_body = rpc_request(
        json!(10),
        "tools/call",
        json!({"name":"read_content","arguments":{
            "asset_id": fixture.a.asset_id,
            "offset": 0,
            "max_bytes": 128
        }}),
    );
    let stdio_range = assert_success_tool(&stdio.request_value(read_range_body.clone()));
    let http_range = assert_success_tool(&http_rpc_at(addr, &token, &read_range_body));
    assert_eq!(stdio_range, http_range);
    assert_eq!(http_range["structuredContent"]["truncated"], json!(true));
    assert_eq!(
        http_range["structuredContent"]["bytes_returned"],
        json!(128)
    );
    assert!(http_range["structuredContent"]["data_base64"].is_string());
    assert!(
        http_range["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] != json!("image"))
    );

    // Revocation invalidates resources/read while resources/list stays static.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke resource session");
    let revoked_list_body = rpc_request(json!(11), "resources/list", json!({}));
    let stdio_revoked_list = stdio.request_value(revoked_list_body.clone());
    let http_revoked_list = http_rpc_at(addr, &token, &revoked_list_body);
    assert_eq!(stdio_revoked_list, http_revoked_list);
    assert_eq!(http_revoked_list["result"], json!({ "resources": [] }));
    for uri in [content_uri, preview_uri] {
        let body = rpc_request(json!(12), "resources/read", json!({ "uri": uri }));
        let stdio_revoked = stdio.request_value(body.clone());
        let http_revoked = http_rpc_at(addr, &token, &body);
        assert_eq!(stdio_revoked, http_revoked, "revoked uri {uri}");
        assert_eq!(http_revoked["error"]["code"], json!(-32000));
        assert_eq!(
            http_revoked["error"]["data"]["code"],
            json!("unauthenticated")
        );
        assert_eq!(
            http_revoked["error"]["data"]["details"]["reason"],
            json!("session_revoked")
        );
    }
    let revoked_init_body = rpc_request(
        json!(13),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "resources", "version": "1" }
        }),
    );
    let stdio_revoked_init = stdio.request_value(revoked_init_body.clone());
    let http_revoked_init = http_rpc_at(addr, &token, &revoked_init_body);
    assert_eq!(stdio_revoked_init, http_revoked_init);
    assert_eq!(http_revoked_init["error"]["code"], json!(-32000));
    assert_eq!(
        http_revoked_init["error"]["data"]["code"],
        json!("unauthenticated")
    );
    assert_eq!(
        http_revoked_init["error"]["data"]["details"]["reason"],
        json!("session_revoked")
    );

    drop(stdio);
    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

#[test]
fn http_resources_content_too_large_and_ranged_content_read() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    let sample_dir = samples_root.join("large");
    fs::create_dir_all(&sample_dir).expect("sample dir");
    let png = large_noise_png(2304, 2304);
    assert!(png.len() > 16 * 1024 * 1024);
    fs::write(sample_dir.join("noise.png"), &png).expect("sample write");

    let (mut core, mut admin) = common::start_core(&library, &runtime, &log, &[]);
    let root_id = common::add_root(&mut admin, &samples_root);
    let manifest = shiori_api::ImportManifest {
        items: vec![shiori_api::ImportManifestItem {
            source: "large/noise.png".to_string(),
            metadata: Some(shiori_api::MetadataFields::default()),
            frame_structure: Some(shiori_api::FrameStructureSpec {
                mode: shiori_api::FrameStructureMode::Single,
                grid: None,
                empty_keys: None,
                sequences: None,
                frames: None,
            }),
            files: None,
            placement: None,
        }],
    };
    let (_job_id, items) = common::commit_manifest(&mut admin, &root_id, manifest);
    let asset_id = items[0].asset_id.clone().expect("asset id");
    let version_id = items[0].version_id.clone().expect("version id");
    let session = issue_session(&mut admin, "http-large", CapabilityTier::ReadOnly);

    let ready = tmp.path().join("large-ready.json");
    let stdout = tmp.path().join("large.stdout");
    let stderr = tmp.path().join("large.stderr");
    let server = HttpServer::start(
        &runtime,
        &session.token,
        &[],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let token = session.token.clone();
    let addr = server.addr;
    let init = rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "large", "version": "1" }
        }),
    );
    assert_eq!(
        http_rpc_at(addr, &token, &init)["result"]["protocolVersion"],
        json!("2025-06-18")
    );

    let uri = format!("shiori://content/{asset_id}/{version_id}/primary");
    let body = rpc_request(json!(2), "resources/read", json!({ "uri": uri }));
    let response = http_rpc_at(addr, &token, &body);
    assert_eq!(response["error"]["code"], json!(-32000));
    assert_eq!(response["error"]["message"], json!("resource read failed"));
    let data = &response["error"]["data"];
    assert_eq!(data["code"], json!("invalid_request"));
    assert_eq!(data["details"]["reason"], json!("content_too_large"));
    assert_eq!(data["details"]["max_bytes"], json!(16 * 1024 * 1024));
    assert_eq!(data["details"]["total_size"], json!(png.len() as u64));

    let boundary_offset: u64 = 16 * 1024 * 1024;
    let body = rpc_request(
        json!(3),
        "tools/call",
        json!({
            "name": "read_content",
            "arguments": {
                "asset_id": asset_id,
                "offset": boundary_offset,
                "max_bytes": 1024
            }
        }),
    );
    let response = assert_success_tool(&http_rpc_at(addr, &token, &body));
    let structured = &response["structuredContent"];
    assert_eq!(structured["offset"], json!(boundary_offset));
    assert_eq!(structured["bytes_returned"], json!(1024));
    assert_eq!(structured["truncated"], json!(true));
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(structured["data_base64"].as_str().expect("data_base64"))
        .expect("base64");
    assert_eq!(
        bytes,
        &png[boundary_offset as usize..boundary_offset as usize + 1024]
    );
    assert!(
        response["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] != json!("image"))
    );

    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    core.stop();
}
