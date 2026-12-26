use super::support::*;
use super::*;

#[test]
fn search_assets_inline_preview_and_resource_reads() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "search-tool", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let args = target_search_args(Some(json!({
        "kind": "contact_sheet",
        "background": "checkerboard",
        "inline": true,
        "columns": 2
    })));
    let response = client.tools_call("search_assets", args);
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["items"].as_array().unwrap().len(), 1);
    let card = &structured["items"][0];
    assert_eq!(card["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(card["version_id"], json!(fixture.a.version_id));
    assert_eq!(card["asset_class"], json!("frame_sequence"));
    assert_eq!(card["title"], json!("向上爆发"));
    assert_eq!(card["tags"], json!(["向上爆发", "灰白", "爆发"]));
    assert_eq!(card["facts"]["source_width"], json!(256));
    assert_eq!(card["facts"]["source_height"], json!(128));
    assert_eq!(card["facts"]["cell_width"], json!(64));
    assert_eq!(card["facts"]["cell_height"], json!(64));
    assert_eq!(card["facts"]["frame_structure_mode"], json!("grid"));
    assert_eq!(card["facts"]["slot_count"], json!(8));
    assert_eq!(card["facts"]["empty_slot_count"], json!(1));
    assert_eq!(card["facts"]["playback_frame_count"], json!(7));
    assert_eq!(card["facts"]["fps"], json!(12.0));
    assert_eq!(card["facts"]["loop"], json!(false));
    assert_eq!(card["facts"]["has_alpha_channel"], json!(true));
    assert!(card["facts"]["transparent_pixel_count"].as_u64().unwrap() > 0);
    assert_eq!(card["facts"]["is_fully_opaque"], json!(false));
    assert_eq!(card["matched_sequence"], json!("default"));
    assert!(
        card["reasons"].as_array().unwrap().iter().any(|reason| {
            reason["kind"] == json!("lexical") && reason["field"] == json!("title")
        })
    );
    assert!(card["reasons"].as_array().unwrap().iter().any(|reason| {
        reason["kind"] == json!("filter") && reason["field"] == json!("playback_frame_count")
    }));
    assert_eq!(structured["interpretation"]["raw_query"], json!("向上爆发"));
    assert_eq!(structured["interpretation"]["terms"], json!(["向上爆发"]));
    assert_eq!(
        structured["interpretation"]["explicit_filters"],
        structured["interpretation"]["effective_filters"]
    );
    assert_eq!(structured["retrieval"]["modes_used"], json!(["lexical"]));
    assert_eq!(
        structured["retrieval"]["coverage"]["total_active"],
        json!(4)
    );
    assert_eq!(
        structured["retrieval"]["coverage"]["lexical_indexed"],
        json!(4)
    );
    assert_eq!(structured["has_more"], json!(false));
    assert_eq!(structured["truncated"], json!(false));
    assert_eq!(card["processing"]["derived_paused"], json!(false));
    let summary_text = result["content"][0]["text"]
        .as_str()
        .expect("search summary text");
    for key in [
        "total_active",
        "lexical_indexed",
        "semantic_indexed",
        "derived_features_indexed",
        "text_vector_indexed",
        "visual_vector_indexed",
    ] {
        let value = structured["retrieval"]["coverage"][key]
            .as_u64()
            .unwrap_or_else(|| panic!("coverage {key} missing: {structured}"));
        assert!(
            summary_text.contains(&format!("{key}:{value}")),
            "summary missing {key}:{value}: {summary_text}"
        );
    }

    let inline = &card["inline_preview"];
    assert_eq!(inline["mime"], json!("image/png"));
    assert_eq!(inline["preview"]["kind"], json!("contact_sheet"));
    assert_eq!(inline["preview"]["background"], json!("checkerboard"));
    assert_eq!(inline["preview"]["frames"].as_array().unwrap().len(), 7);
    for (index, frame) in inline["preview"]["frames"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        assert_eq!(frame["label"], json!(index + 1));
        assert_eq!(frame["frame_key"], json!(format!("f{index:02}")));
    }
    let inline_bytes = png_bytes(inline["data_base64"].as_str().unwrap());
    assert_eq!(
        &inline_bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
    );
    assert_eq!(
        inline_bytes.len() as u64,
        inline["byte_length"].as_u64().unwrap()
    );
    assert_eq!(
        common::sha256_hex(&inline_bytes),
        inline["image_sha256"].as_str().unwrap()
    );

    // max_size only shrinks inline PNG bytes and propagates on preview_ref.
    let scaled_args = target_search_args(Some(json!({
        "kind": "contact_sheet",
        "background": "checkerboard",
        "inline": true,
        "columns": 2,
        "max_size": 64
    })));
    let scaled_response = client.tools_call("search_assets", scaled_args);
    let scaled_result = tool_ok(&scaled_response);
    let scaled_card = &scaled_result["structuredContent"]["items"][0];
    assert_eq!(scaled_card["preview_ref"]["max_size"], json!(64));
    let scaled_inline = &scaled_card["inline_preview"];
    assert_eq!(
        scaled_inline["preview"]["preview_id"],
        inline["preview"]["preview_id"]
    );
    assert_eq!(
        scaled_inline["preview"]["width"],
        inline["preview"]["width"]
    );
    let scaled_bytes = png_bytes(scaled_inline["data_base64"].as_str().unwrap());
    assert_eq!(
        scaled_bytes.len() as u64,
        scaled_inline["byte_length"].as_u64().unwrap()
    );
    assert!(scaled_bytes.len() < inline_bytes.len());
    assert_eq!(
        common::sha256_hex(&scaled_bytes),
        scaled_inline["image_sha256"].as_str().unwrap()
    );

    let content = result["content"].as_array().expect("content blocks");
    assert!(content.len() >= 4, "blocks: {content:?}");
    assert_eq!(content[0]["type"], json!("text"));
    assert!(content[0]["text"].as_str().unwrap().contains("Search:"));
    assert_eq!(content[1]["type"], json!("text"));
    let card_text = content[1]["text"].as_str().unwrap();
    assert!(card_text.contains(&fixture.a.asset_id));
    assert!(card_text.contains("1 -> f00"));
    assert!(card_text.contains("preview_id="));
    assert_eq!(content[2]["type"], json!("image"));
    assert_eq!(content[2]["mimeType"], json!("image/png"));
    assert_eq!(content[2]["data"], inline["data_base64"]);
    assert_eq!(content[3]["type"], json!("resource_link"));
    let preview_id = inline["preview"]["preview_id"].as_str().unwrap();
    let preview_uri = format!("shiori://preview/{preview_id}");
    assert_eq!(content[3]["uri"], json!(preview_uri));
    assert_eq!(content[3]["name"], json!(format!("preview {preview_id}")));
    assert_eq!(content[3]["mimeType"], json!("image/png"));

    // resources/list is empty and resources/read resolves the preview URI.
    let listed = client.request("resources/list", json!({}));
    assert_eq!(listed["result"], json!({ "resources": [] }));
    let preview_read = client.resources_read(&preview_uri);
    assert!(
        preview_read["error"].is_null(),
        "resource read failed: {preview_read}"
    );
    let preview_contents = preview_read["result"]["contents"].as_array().unwrap();
    assert_eq!(preview_contents.len(), 1);
    assert_eq!(preview_contents[0]["uri"], json!(preview_uri));
    assert_eq!(preview_contents[0]["mimeType"], json!("image/png"));
    assert_eq!(preview_contents[0]["blob"], inline["data_base64"]);
    assert_eq!(
        preview_contents[0]["_meta"]["shiori"]["preview"],
        inline["preview"]
    );

    // Content resource returns original bytes and metadata.
    let content_uri = format!(
        "shiori://content/{}/{}/primary",
        fixture.a.asset_id, fixture.a.version_id
    );
    let content_read = client.resources_read(&content_uri);
    assert!(
        content_read["error"].is_null(),
        "content resource failed: {content_read}"
    );
    let entry = &content_read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(content_uri));
    assert_eq!(entry["mimeType"], json!("image/png"));
    let blob = png_bytes(entry["blob"].as_str().unwrap());
    let sample_bytes = fs::read(fixture.samples.root.join("a/upward_burst.png")).unwrap();
    assert_eq!(blob, sample_bytes);
    assert_eq!(
        entry["_meta"]["shiori"]["asset_id"],
        json!(fixture.a.asset_id)
    );
    assert_eq!(
        entry["_meta"]["shiori"]["version_id"],
        json!(fixture.a.version_id)
    );
    assert_eq!(entry["_meta"]["shiori"]["file_role"], json!("primary"));
    assert_eq!(
        entry["_meta"]["shiori"]["sha256"],
        json!(fixture.samples.atlas_sha256)
    );
    assert_eq!(
        entry["_meta"]["shiori"]["size_bytes"],
        json!(fixture.samples.atlas_len)
    );

    // Draft preview URIs and missing previews are generic not_found.
    for uri in [
        "shiori://preview/dpv_0123456789abcdef0123456789abcdef".to_string(),
        "shiori://preview/pv_ffffffffffffffffffffffffffffffff".to_string(),
        format!(
            "shiori://content/{}/{}/primary",
            "018f4c2a-0000-7000-8000-000000000099", fixture.a.version_id
        ),
    ] {
        let response = client.resources_read(&uri);
        assert_eq!(
            response["error"]["code"],
            json!(-32000),
            "uri {uri}: {response}"
        );
        assert_eq!(response["error"]["message"], json!("resource read failed"));
        assert_eq!(response["error"]["data"]["code"], json!("not_found"));
        assert_eq!(
            response["error"]["data"]["message"],
            json!("resource not found")
        );
        assert_eq!(response["error"]["data"]["details"], json!({}));
    }

    // Malformed resource URIs are invalid params (-32602).
    for uri in [
        "shiori://content/not-a-uuid/not-a-uuid/primary",
        "shiori://content/018f4c2a-0000-7000-8000-000000000001/018f4c2a-0000-7000-8000-000000000002",
        "shiori://content/018f4c2a-0000-7000-8000-000000000001/018f4c2a-0000-7000-8000-000000000002/primary/extra",
        "shiori://content/018f4c2a-0000-7000-8000-000000000001/018f4c2a-0000-7000-8000-000000000002/primary?x=1",
        "shiori://content/018f4c2a-0000-7000-8000-000000000001/018f4c2a-0000-7000-8000-000000000002/unknown",
        "shiori://preview/not-a-preview-id",
        "shiori://preview/pv_0123456789abcdef0123456789abcdef/extra",
    ] {
        let response = client.resources_read(uri);
        assert_eq!(
            response["error"]["code"],
            json!(-32602),
            "uri {uri}: {response}"
        );
    }
    let bad_params = client.request("resources/read", json!({}));
    assert_eq!(bad_params["error"]["code"], json!(-32602));

    // Another read_only session in the same library can read the same resource
    // URI; revoking the session makes every resource/tool call fail.
    let other = issue_session(&mut fixture.admin, "other-ro", CapabilityTier::ReadOnly);
    let mut other_client = McpClient::start(&fixture.runtime, &other.token);
    other_client.initialize_and_notify();
    let other_read = other_client.resources_read(&content_uri);
    assert!(other_read["error"].is_null());

    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    let revoked_tool = client.tools_call("search_assets", target_search_args(None));
    let error = assert_tool_error(&revoked_tool, ErrorCode::Unauthenticated);
    assert_eq!(error["message"], json!("session revoked"));
    assert_eq!(error["details"]["reason"], json!("session_revoked"));
    assert_eq!(
        revoked_tool["result"]["content"][0]["text"],
        json!("unauthenticated: session revoked")
    );
    for uri in [preview_uri, content_uri] {
        let revoked_read = client.resources_read(&uri);
        assert_eq!(revoked_read["error"]["code"], json!(-32000));
        assert_eq!(
            revoked_read["error"]["data"]["code"],
            json!("unauthenticated")
        );
        assert_eq!(
            revoked_read["error"]["data"]["details"]["reason"],
            json!("session_revoked")
        );
    }
    let revoked_list = client.request("tools/list", json!({}));
    assert_eq!(revoked_list["error"]["code"], json!(-32000));
    assert_eq!(
        revoked_list["error"]["data"]["code"],
        json!("unauthenticated")
    );

    // The other session remains usable.
    let other_search = other_client.tools_call("search_assets", target_search_args(None));
    assert_eq!(
        tool_ok(&other_search)["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(other_client);
    drop(client);
    fixture.stop();
}

#[test]
fn search_assets_frame_level_cards_and_result_level_validation() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "frame-search", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let mut args = target_search_args(None);
    args["result_level"] = json!("frame");
    args["limit"] = json!(2);
    let response = client.tools_call("search_assets", args);
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    let items = structured["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    let card = &items[0];
    assert_eq!(card["result_level"], json!("frame"));
    assert_eq!(card["asset_id"], json!(fixture.a.asset_id));
    assert!(card["frame_key"].as_str().is_some());
    assert!(card["sequence"].as_str().is_some());
    assert!(card["frame_index"].as_u64().is_some());
    assert!(card["frame_label"].as_u64().is_some());
    assert!(card["time_ms"].is_number());
    assert_eq!(
        card["frame_label"].as_u64().unwrap(),
        card["frame_index"].as_u64().unwrap() + 1
    );
    assert_eq!(structured["has_more"], json!(true));
    assert!(structured["next_cursor"].as_str().is_some());
    let interpretation = &structured["interpretation"];
    assert!(interpretation["parsed_constraints"].is_object());
    assert!(interpretation["effective_filters"].is_object());
    assert!(interpretation["soft_intents"].is_array());
    assert!(interpretation["alias_matches"].is_array());
    let content = result["content"].as_array().expect("content");
    let card_text = content[1]["text"].as_str().expect("card text");
    assert!(card_text.contains("result_level: frame"));
    assert!(card_text.contains("frame_key:"));
    assert!(card_text.contains("frame_label:"));
    assert!(structured["retrieval"]["coverage"]["semantic_indexed"].is_number());
    assert!(structured["retrieval"]["coverage"]["derived_features_indexed"].is_number());

    let invalid = client.tools_call(
        "search_assets",
        json!({ "query": "向上爆发", "result_level": "sequence" }),
    );
    let error = assert_tool_error(&invalid, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("result_level"));
}
