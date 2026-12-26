mod common;

use std::fs;

use base64::Engine as _;
use common::{
    CoreProc, Fixture, McpClient, add_root, commit_manifest, issue_session, target_search_args,
    wait_job,
};
use serde_json::{Value, json};
use shiori_api::{
    ApiClient, CapabilityTier, ErrorCode, FacetsListParams, FileRole, FileSpec, FrameSpec,
    FrameStructureMode, FrameStructureSpec, ImportManifest, ImportManifestItem, MetadataFields,
    PreviewReadParams, PreviewReadResult, RevokeSessionParams, SequenceSpec,
};

fn png_bytes(base64_text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(base64_text)
        .expect("base64 decode")
}

fn tool_ok(response: &Value) -> &Value {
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
    result
}

fn tool_err(response: &Value) -> &Value {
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
    // Error text matches `code: message` from structuredContent.error.
    let error = &result["structuredContent"]["error"];
    let expected_text = format!(
        "{}: {}",
        error["code"].as_str().unwrap_or(""),
        error["message"].as_str().unwrap_or("")
    );
    assert_eq!(result["content"][0]["text"], json!(expected_text));
    result
}

fn assert_tool_error(response: &Value, code: ErrorCode) -> Value {
    let result = tool_err(response);
    let error = result["structuredContent"]["error"].clone();
    assert_eq!(
        error["code"],
        json!(code.as_str()),
        "unexpected error: {error}"
    );
    assert!(error["retryable"].is_boolean());
    assert!(error["details"].is_object());
    error
}

fn search_filter_schema_properties(schema: &Value) -> Vec<&str> {
    schema["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .map(String::as_str)
        .collect()
}

#[test]
fn tools_list_schema_visibility_and_session_restart() {
    let mut fixture = Fixture::setup();
    let ro = issue_session(&mut fixture.admin, "list-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut fixture.admin, "list-mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(
        &mut fixture.admin,
        "list-fw",
        CapabilityTier::FullContentWrite,
    );

    let read_only_names = [
        "search_assets",
        "get_assets",
        "get_previews",
        "read_content",
        "list_facets",
        "get_job",
        "export_assets",
        "find_similar",
        "manage_candidates",
        "cancel_job",
        "get_capabilities",
        "get_rights",
        "inspect_content",
    ];
    let write_names = [
        "search_assets",
        "get_assets",
        "get_previews",
        "read_content",
        "list_facets",
        "get_job",
        "update_metadata",
        "update_collections",
        "export_assets",
        "find_similar",
        "manage_candidates",
        "cancel_job",
        "get_capabilities",
        "get_rights",
        "inspect_content",
    ];
    let content_names = [
        "import_assets",
        "replace_asset_content",
        "set_frame_structure",
        "move_assets",
        "delete_assets",
        "restore_assets",
    ];
    let full_names: Vec<&str> = read_only_names[..6]
        .iter()
        .chain(["update_metadata", "update_collections"].iter())
        .chain(content_names.iter())
        .chain(
            [
                "export_assets",
                "find_similar",
                "manage_candidates",
                "cancel_job",
                "get_capabilities",
                "get_rights",
                "inspect_content",
            ]
            .iter(),
        )
        .copied()
        .collect();
    for (session, expected_names) in [
        (&ro, &read_only_names[..]),
        (&mw, &write_names[..]),
        (&fw, &full_names[..]),
    ] {
        let mut client = McpClient::start(&fixture.runtime, &session.token);
        client.initialize_and_notify();
        let response = client.request("tools/list", json!({}));
        assert!(response["error"].is_null());
        let result = &response["result"];
        assert!(result.get("nextCursor").is_none());
        let tools = result["tools"].as_array().expect("tools");
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names, expected_names,
            "tools are filtered by effective tier"
        );
        for tool in tools {
            assert!(
                tool["description"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty())
            );
            assert_eq!(tool["inputSchema"]["type"], json!("object"));
            assert_eq!(tool["inputSchema"]["additionalProperties"], json!(false));
        }
        let by_name = |name: &str| -> &Value {
            tools
                .iter()
                .find(|tool| tool["name"] == json!(name))
                .expect("tool")
        };
        let search = by_name("search_assets");
        assert_eq!(
            search["description"],
            json!(
                "Search active assets by query and structured facts; optionally return per-card numbered previews (preview renders one image per card, not a combined cross-card sheet; inline=true embeds one PNG block per card within budget and results report inline_preview_returned/inline_preview_omitted counts; preview resource_link URIs (shiori://preview/<preview_id>) are readable via resources/read). filters.category matches exact trimmed authoritative metadata.category; request the category facet explicitly via list_facets."
            )
        );
        let search_props = search["inputSchema"]["properties"].as_object().unwrap();
        for key in [
            "query",
            "filters",
            "limit",
            "cursor",
            "preview",
            "result_level",
        ] {
            assert!(search_props.contains_key(key), "search missing {key}");
        }
        assert_eq!(
            search_props["result_level"]["enum"],
            json!(["asset", "frame"])
        );
        assert_eq!(search_props["limit"]["minimum"], json!(1));
        assert_eq!(search_props["limit"]["maximum"], json!(50));
        assert_eq!(search_props["preview"]["required"], json!(["kind"]));
        assert_eq!(
            search_props["preview"]["properties"]["kind"]["enum"],
            json!(["contact_sheet", "filmstrip"])
        );
        assert_eq!(
            search_props["preview"]["properties"]["columns"]["maximum"],
            json!(16)
        );
        let filters = &search_props["filters"];
        assert_eq!(filters["additionalProperties"], json!(false));
        let filter_props = search_filter_schema_properties(filters);
        for key in [
            "asset_class",
            "mime",
            "width",
            "height",
            "cell_size",
            "transparent",
            "has_alpha_channel",
            "frame_structure_mode",
            "slot_count",
            "playback_frame_count",
            "fps",
            "loop",
            "missing_fields",
            "tags",
            "collection_ids",
            "series",
            "rights_status",
            "rights_review_status",
            "rights_license_scope",
            "rights_responsible_party",
            "rights_missing_fields",
            "format_id",
            "format_subtype",
        ] {
            assert!(filter_props.contains(&key), "search filters missing {key}");
        }
        assert_eq!(filters["properties"]["fps"]["exclusiveMinimum"], json!(0));
        assert_eq!(
            filters["properties"]["cell_size"]["required"],
            json!(["width", "height"])
        );
        assert_eq!(
            filters["properties"]["asset_class"]["enum"],
            json!([
                "static_image",
                "frame_sequence",
                "document",
                "timed_media",
                "model",
                "bundle",
                "opaque"
            ])
        );
        assert_eq!(
            filters["properties"]["frame_structure_mode"]["enum"],
            json!(["single", "grid", "explicit", "files", "none"])
        );
        assert_eq!(
            filters["properties"]["missing_fields"]["items"]["enum"]
                .as_array()
                .unwrap()
                .len(),
            11
        );
        assert_eq!(
            filters["properties"]["collection_ids"]["minItems"],
            json!(1)
        );
        assert_eq!(
            filters["properties"]["collection_ids"]["maxItems"],
            json!(50)
        );

        let get_assets = by_name("get_assets");
        assert!(get_assets["inputSchema"].get("required").is_none());
        assert_eq!(
            get_assets["inputSchema"]["properties"]["items"]["minItems"],
            json!(1)
        );
        assert_eq!(
            get_assets["inputSchema"]["properties"]["items"]["maxItems"],
            json!(100)
        );
        let get_previews = by_name("get_previews");
        assert_eq!(get_previews["inputSchema"]["required"], json!(["kind"]));
        assert_eq!(
            get_previews["inputSchema"]["properties"]["kind"]["enum"],
            json!([
                "frame",
                "contact_sheet",
                "filmstrip",
                "slot_overlay",
                "model"
            ])
        );
        assert!(
            get_previews["inputSchema"]["properties"]["model"]["properties"]["skin"].is_object()
        );
        let read_content = by_name("read_content");
        assert_eq!(read_content["inputSchema"]["required"], json!(["asset_id"]));
        assert_eq!(
            read_content["inputSchema"]["properties"]["file_role"]["enum"],
            json!([
                "primary",
                "attachment",
                "atlas_metadata",
                "texture",
                "skeleton",
                "other",
                "manifest",
                "subtitle",
                "model",
                "material",
                "animation",
                "motion",
                "expression"
            ])
        );
        assert_eq!(
            read_content["inputSchema"]["properties"]["max_bytes"]["maximum"],
            json!(16777216)
        );
        assert_eq!(
            read_content["inputSchema"]["properties"]["ordinal"]["minimum"],
            json!(0)
        );
        let list_facets = by_name("list_facets");
        assert_eq!(
            list_facets["inputSchema"]["properties"]["fields"]["items"]["enum"],
            json!([
                "asset_class",
                "mime",
                "frame_structure_mode",
                "transparent",
                "has_alpha_channel",
                "slot_count",
                "playback_frame_count",
                "fps",
                "loop",
                "tags",
                "series",
                "collection",
                "completeness",
                "format_id",
                "format_subtype",
                "model_family",
                "model_action",
                "model_skin",
                "model_expression",
                "model_material",
                "model_motion_group",
                "rights_status",
                "rights_review_status",
                "rights_license_scope",
                "rights_responsible_party",
                "category"
            ])
        );
        assert_eq!(
            list_facets["inputSchema"]["properties"]["filters"]["additionalProperties"],
            json!(false)
        );
        let get_job = by_name("get_job");
        assert_eq!(get_job["inputSchema"]["required"], json!(["job_id"]));
        for hidden in ["admin.session.list", "replace_content"] {
            assert!(!names.contains(&hidden), "unexpected tool {hidden}");
        }
        if expected_names.contains(&"update_metadata") {
            let update_metadata = by_name("update_metadata");
            assert_eq!(update_metadata["inputSchema"]["required"], json!(["items"]));
            let update_collections = by_name("update_collections");
            assert_eq!(
                update_collections["inputSchema"]["required"],
                json!(["operations"])
            );
        }
        if expected_names.len() == 21 {
            let import_assets = by_name("import_assets");
            assert!(import_assets["inputSchema"].get("required").is_none());
            let replace = by_name("replace_asset_content");
            assert_eq!(
                replace["inputSchema"]["required"],
                json!(["asset_id", "expected_version", "source"])
            );
            let set_structure = by_name("set_frame_structure");
            assert_eq!(
                set_structure["inputSchema"]["required"],
                json!(["asset_id", "expected_version", "frame_structure"])
            );
            let move_assets = by_name("move_assets");
            assert_eq!(move_assets["inputSchema"]["required"], json!(["items"]));
            let delete_assets = by_name("delete_assets");
            assert_eq!(delete_assets["inputSchema"]["required"], json!(["items"]));
            let restore_assets = by_name("restore_assets");
            assert_eq!(restore_assets["inputSchema"]["required"], json!(["items"]));
            let export_assets = by_name("export_assets");
            assert_eq!(
                export_assets["inputSchema"]["required"],
                json!(["target_dir", "items"])
            );
            assert_eq!(
                export_assets["inputSchema"]["properties"]["items"]["maxItems"],
                json!(100)
            );
            assert_eq!(
                export_assets["inputSchema"]["properties"]["spec"]["properties"]["mode"]["enum"],
                json!(["frames", "source_files", "timed_frames"])
            );
        }
        drop(client);
    }

    // Revoked session fails tools/list with JSON-RPC core error.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: ro.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke ro");
    let mut client = McpClient::start(&fixture.runtime, &ro.token);
    let response = client.request(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }),
    );
    assert_eq!(response["error"]["code"], json!(-32000));
    let response = client.request("tools/list", json!({}));
    assert_eq!(response["error"]["code"], json!(-32000));
    assert_eq!(response["error"]["data"]["code"], json!("unauthenticated"));
    assert_eq!(
        response["error"]["data"]["details"]["reason"],
        json!("session_revoked")
    );
    drop(client);

    // Restarting the MCP process with the still-active metadata session works.
    let mut first = McpClient::start(&fixture.runtime, &mw.token);
    first.initialize_and_notify();
    let first_list = first.request("tools/list", json!({}));
    assert_eq!(first_list["result"]["tools"].as_array().unwrap().len(), 15);
    drop(first);
    let mut second = McpClient::start(&fixture.runtime, &mw.token);
    second.initialize_and_notify();
    let second_list = second.request("tools/list", json!({}));
    assert_eq!(second_list["result"]["tools"].as_array().unwrap().len(), 15);
    drop(second);

    fixture.stop();
}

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
fn get_assets_get_previews_and_read_content_tools() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "content-tool", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    // get_assets batch.
    let response = client.tools_call(
        "get_assets",
        json!({
            "items": [
                { "asset_id": fixture.a.asset_id },
                { "asset_id": fixture.b.asset_id },
                { "asset_id": fixture.c.asset_id },
                { "asset_id": fixture.d.asset_id }
            ]
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["success_count"], json!(4));
    assert_eq!(structured["failure_count"], json!(0));
    let items = structured["items"].as_array().unwrap();
    let a_asset = &items[0]["asset"];
    assert_eq!(a_asset["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(a_asset["current_version_id"], json!(fixture.a.version_id));
    assert_eq!(a_asset["lifecycle"]["status"], json!("active"));
    assert_eq!(a_asset["metadata"]["fields"]["title"], json!("向上爆发"));
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["slot_count"],
        json!(8)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["empty_slot_count"],
        json!(1)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["playback_frame_count"],
        json!(7)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["fps"],
        json!(12.0)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["loop"],
        json!(false)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["default_sequence"],
        json!("default")
    );
    let b_asset = &items[1]["asset"];
    assert_eq!(
        b_asset["version"]["frame_structure_summary"]["playback_frame_count"],
        json!(8)
    );
    let c_asset = &items[2]["asset"];
    assert_eq!(
        c_asset["version"]["frame_structure_summary"]["loop"],
        json!(true)
    );
    let d_asset = &items[3]["asset"];
    assert_eq!(d_asset["asset_class"], json!("static_image"));
    assert_eq!(
        d_asset["version"]["frame_structure_summary"]["mode"],
        json!("single")
    );
    assert!(
        d_asset["version"]["frame_structure_summary"]
            .get("playback_frame_count")
            .is_none()
    );
    assert_eq!(result["content"].as_array().unwrap().len(), 1);
    let assets_text = result["content"][0]["text"].as_str().unwrap();
    for asset in [&fixture.a, &fixture.b, &fixture.c, &fixture.d] {
        assert!(assets_text.contains(&asset.asset_id));
    }
    assert!(assets_text.contains("slot_count=8"));
    assert!(assets_text.contains("playback_frame_count=7"));
    assert!(assets_text.contains("default_sequence=default"));

    // Old/unknown version and unknown asset return identical generic not_found.
    let fake_version = "018f4c2a-0000-7000-8000-000000000088";
    let unknown_asset = "018f4c2a-0000-7000-8000-000000000099";
    let wrong_version = client.tools_call(
        "get_assets",
        json!({ "items": [{ "asset_id": fixture.a.asset_id, "version_id": fake_version }] }),
    );
    let wrong_version_result = tool_ok(&wrong_version);
    let wrong_item = &wrong_version_result["structuredContent"]["items"][0];
    assert_eq!(wrong_item["ok"], json!(false));
    assert_eq!(wrong_item["error"]["code"], json!("not_found"));
    assert_eq!(wrong_item["error"]["message"], json!("resource not found"));
    assert_eq!(wrong_item["error"]["details"], json!({}));
    let unknown_result = client.tools_call(
        "get_assets",
        json!({ "items": [{ "asset_id": unknown_asset }] }),
    );
    let unknown_result = tool_ok(&unknown_result);
    assert_eq!(
        unknown_result["structuredContent"]["items"][0]["error"],
        wrong_item["error"]
    );

    // get_previews A filmstrip: 7 ordered frames, f04 locatable, PNG + link.
    let response = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "filmstrip" }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    let preview = &structured["preview"];
    assert_eq!(structured["mime"], json!("image/png"));
    assert_eq!(preview["kind"], json!("filmstrip"));
    assert_eq!(preview["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(preview["version_id"], json!(fixture.a.version_id));
    assert_eq!(preview["sequence"], json!("default"));
    let frames = preview["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 7);
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(frame["label"], json!(index + 1));
        assert_eq!(frame["index"], json!(index));
        assert_eq!(frame["frame_key"], json!(format!("f{index:02}")));
    }
    assert_eq!(frames[4]["frame_key"], json!("f04"));
    assert_eq!(
        frames[4]["source_rect"],
        json!({ "x": 0, "y": 64, "width": 64, "height": 64 })
    );
    let fidx = preview["preview_id"].as_str().unwrap();
    let content = result["content"].as_array().unwrap();
    assert_eq!(content.len(), 3);
    assert_eq!(content[0]["type"], json!("text"));
    let manifest_text = content[0]["text"].as_str().unwrap();
    assert!(manifest_text.contains(fidx));
    assert!(manifest_text.contains("label=5 index=4 frame_key=f04"));
    assert_eq!(content[1]["type"], json!("image"));
    assert_eq!(content[1]["mimeType"], json!("image/png"));
    assert_eq!(
        &png_bytes(content[1]["data"].as_str().unwrap())[..4],
        b"\x89PNG"
    );
    assert_eq!(content[2]["type"], json!("resource_link"));
    assert_eq!(content[2]["uri"], json!(format!("shiori://preview/{fidx}")));
    assert_eq!(struct_image_sha(structured, content), json!(true));
    let _ = preview_id_read_succeeds(&mut fixture.admin, fidx);

    // B filmstrip includes trailing empty f07; slot_overlay has all 8 slots.
    let b_response = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.b.asset_id, "kind": "filmstrip" }),
    );
    let b_result = tool_ok(&b_response);
    let b_frames = b_result["structuredContent"]["preview"]["frames"]
        .as_array()
        .unwrap();
    assert_eq!(b_frames.len(), 8);
    assert_eq!(b_frames[7]["frame_key"], json!("f07"));
    assert_eq!(b_frames[7]["empty"], json!(true));
    assert_eq!(b_frames[7]["label"], json!(8));
    let overlay = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "slot_overlay", "background": "dark" }),
    );
    let overlay_result = tool_ok(&overlay);
    let overlay_preview = &overlay_result["structuredContent"]["preview"];
    assert_eq!(overlay_preview["kind"], json!("slot_overlay"));
    assert_eq!(overlay_preview["background"], json!("dark"));
    assert_eq!(overlay_preview["frames"].as_array().unwrap().len(), 8);
    assert_eq!(overlay_preview["frames"][7]["empty"], json!(true));
    assert_eq!(overlay_preview["frames"][0]["label"], json!(1));
    let scaled_overlay = client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "slot_overlay",
            "background": "dark",
            "max_size": 64
        }),
    );
    let scaled_overlay_result = tool_ok(&scaled_overlay);
    let scaled_overlay_preview = &scaled_overlay_result["structuredContent"]["preview"];
    assert_eq!(
        scaled_overlay_preview["preview_id"],
        overlay_preview["preview_id"]
    );
    assert_eq!(scaled_overlay_preview["width"], overlay_preview["width"]);
    assert_eq!(scaled_overlay_preview["height"], overlay_preview["height"]);
    let scaled_overlay_bytes = png_bytes(
        scaled_overlay_result["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["type"] == json!("image"))
            .expect("scaled image block")["data"]
            .as_str()
            .unwrap(),
    );
    let overlay_bytes = png_bytes(
        overlay_result["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["type"] == json!("image"))
            .expect("overlay image block")["data"]
            .as_str()
            .unwrap(),
    );
    assert!(scaled_overlay_bytes.len() < overlay_bytes.len());
    assert_eq!(
        scaled_overlay_result["structuredContent"]["byte_length"],
        json!(scaled_overlay_bytes.len() as u64)
    );
    assert_eq!(
        scaled_overlay_result["structuredContent"]["image_sha256"],
        json!(common::sha256_hex(&scaled_overlay_bytes))
    );

    // Preview errors: invalid combo, missing frame key, missing sequence/version.
    let frame_without_key = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "frame" }),
    );
    let error = assert_tool_error(&frame_without_key, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("frame_key"));
    let missing_sequence = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "filmstrip", "sequence": "missing" }),
    );
    let error = assert_tool_error(&missing_sequence, ErrorCode::NotFound);
    assert_eq!(error["message"], json!("resource not found"));
    assert_eq!(error["details"], json!({}));
    let wrong_version = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "version_id": fake_version, "kind": "filmstrip" }),
    );
    let error = assert_tool_error(&wrong_version, ErrorCode::NotFound);
    assert_eq!(error["message"], json!("resource not found"));
    assert_eq!(error["details"], json!({}));

    // Paused derived preview cache miss maps to conflict.
    fixture
        .admin
        .admin_maintenance_pause_derived(None)
        .expect("pause");
    let paused_preview = client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "filmstrip",
            "background": "light"
        }),
    );
    let error = assert_tool_error(&paused_preview, ErrorCode::Conflict);
    assert_eq!(error["details"]["reason"], json!("derived_paused"));
    fixture
        .admin
        .admin_maintenance_resume_derived(None)
        .expect("resume");

    // read_content original bytes.
    let response = client.tools_call("read_content", json!({ "asset_id": fixture.a.asset_id }));
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(structured["version_id"], json!(fixture.a.version_id));
    assert_eq!(structured["file_role"], json!("primary"));
    assert_eq!(structured["name"], json!("upward_burst.png"));
    assert_eq!(structured["mime"], json!("image/png"));
    assert_eq!(structured["sha256"], json!(fixture.samples.atlas_sha256));
    assert_eq!(structured["total_size"], json!(fixture.samples.atlas_len));
    assert_eq!(structured["offset"], json!(0));
    assert_eq!(
        structured["bytes_returned"],
        json!(fixture.samples.atlas_len)
    );
    assert_eq!(structured["truncated"], json!(false));
    assert_eq!(structured["encoding"], json!("base64"));
    let content_uri = format!(
        "shiori://content/{}/{}/primary",
        fixture.a.asset_id, fixture.a.version_id
    );
    assert_eq!(structured["resource_uri"], json!(content_uri));
    assert!(structured.get("data_base64").is_none());
    let content = result["content"].as_array().unwrap();
    assert!(content.len() >= 3);
    assert_eq!(content[0]["type"], json!("text"));
    let content_text = content[0]["text"].as_str().unwrap();
    assert!(content_text.contains(&fixture.samples.atlas_sha256));
    assert!(content_text.contains("truncated=false"));
    let image = content
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    let bytes = png_bytes(image["data"].as_str().unwrap());
    let sample_bytes = fs::read(fixture.samples.root.join("a/upward_burst.png")).unwrap();
    assert_eq!(bytes, sample_bytes);
    let link = content
        .iter()
        .find(|block| block["type"] == json!("resource_link"))
        .expect("resource link");
    assert_eq!(link["uri"], json!(content_uri));
    assert_eq!(link["name"], json!("upward_burst.png"));
    assert_eq!(link["mimeType"], json!("image/png"));

    // Ranged read is explicitly truncated and returns the range bytes in
    // structuredContent.data_base64 instead of inlining them.
    let sample_bytes = fs::read(fixture.samples.root.join("a/upward_burst.png")).unwrap();
    let ranged = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "offset": 10, "max_bytes": 20 }),
    );
    let ranged_result = tool_ok(&ranged);
    let ranged_structured = &ranged_result["structuredContent"];
    assert_eq!(ranged_structured["offset"], json!(10));
    assert_eq!(ranged_structured["bytes_returned"], json!(20));
    assert_eq!(ranged_structured["truncated"], json!(true));
    assert_eq!(
        png_bytes(ranged_structured["data_base64"].as_str().unwrap()),
        sample_bytes[10..30]
    );
    let ranged_content = ranged_result["content"].as_array().unwrap();
    assert!(
        ranged_content
            .iter()
            .all(|block| block["type"] != json!("image"))
    );
    let ranged_summary = ranged_content[0]["text"].as_str().unwrap();
    assert!(ranged_summary.contains("truncated=true"));
    assert!(ranged_summary.contains("structuredContent.data_base64"));
    assert!(!ranged_summary.contains("omitted"));
    assert!(
        ranged_content
            .iter()
            .any(|block| block["type"] == json!("resource_link"))
    );

    // Reading every chunk by offset reconstructs the full file hash; even the
    // final chunk (truncated=false, offset>0) must not become an image block.
    let chunk_size: u64 = 137;
    let total_len = sample_bytes.len() as u64;
    let mut offset = 0u64;
    let mut assembled = Vec::new();
    let mut block_count = 0usize;
    while offset < total_len {
        let chunk = client.tools_call(
            "read_content",
            json!({
                "asset_id": fixture.a.asset_id,
                "offset": offset,
                "max_bytes": chunk_size
            }),
        );
        let chunk_result = tool_ok(&chunk);
        let chunk_structured = &chunk_result["structuredContent"];
        let expected_len = (total_len - offset).min(chunk_size);
        let is_last = offset + expected_len == total_len;
        assert_eq!(chunk_structured["offset"], json!(offset));
        assert_eq!(chunk_structured["bytes_returned"], json!(expected_len));
        assert_eq!(chunk_structured["truncated"], json!(!is_last));
        let block_bytes = png_bytes(
            chunk_structured["data_base64"]
                .as_str()
                .expect("range bytes"),
        );
        assert_eq!(block_bytes.len() as u64, expected_len);
        assert_eq!(
            block_bytes,
            sample_bytes[offset as usize..(offset + expected_len) as usize]
        );
        let chunk_content = chunk_result["content"].as_array().unwrap();
        assert!(
            chunk_content
                .iter()
                .all(|block| block["type"] != json!("image"))
        );
        let chunk_summary = chunk_content[0]["text"].as_str().unwrap();
        assert!(chunk_summary.contains(&format!("offset={offset}")));
        assert!(chunk_summary.contains(&format!("bytes_returned={expected_len}")));
        assert!(chunk_summary.contains("structuredContent.data_base64"));
        assert!(!chunk_summary.contains("omitted"));
        if is_last {
            assert!(offset > 0, "final chunk is a partial range");
            assert!(chunk_summary.contains("not the complete file"));
        }
        assembled.extend_from_slice(&block_bytes);
        offset += expected_len;
        block_count += 1;
    }
    assert!(block_count > 1, "fixture should span multiple chunks");
    assert_eq!(assembled, sample_bytes);
    assert_eq!(common::sha256_hex(&assembled), fixture.samples.atlas_sha256);

    // read_content D has distinct bytes; offset past EOF and schema errors.
    let d_read = client.tools_call("read_content", json!({ "asset_id": fixture.d.asset_id }));
    let d_result = tool_ok(&d_read);
    assert_eq!(
        d_result["structuredContent"]["sha256"],
        json!(fixture.samples.d_sha256)
    );
    assert_eq!(
        d_result["structuredContent"]["total_size"],
        json!(fixture.samples.d_len)
    );
    let past_eof = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "offset": fixture.samples.atlas_len + 10 }),
    );
    let error = assert_tool_error(&past_eof, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("offset"));

    // Schema validation happens before Core.
    let bad_extra = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "bogus": 1 }),
    );
    let error = assert_tool_error(&bad_extra, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("bogus"));
    let bad_max = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "max_bytes": 0 }),
    );
    let error = assert_tool_error(&bad_max, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("max_bytes"));
    let bad_role = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "file_role": "nope" }),
    );
    let error = assert_tool_error(&bad_role, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("file_role"));
    let bad_columns = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "filmstrip", "columns": "2" }),
    );
    let error = assert_tool_error(&bad_columns, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("columns"));

    drop(client);
    fixture.stop();
}

fn struct_image_sha(structured: &Value, content: &[Value]) -> Value {
    let image = content
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    let bytes = png_bytes(image["data"].as_str().unwrap());
    assert_eq!(
        structured["byte_length"].as_u64().unwrap() as usize,
        bytes.len()
    );
    assert_eq!(
        structured["image_sha256"].as_str().unwrap(),
        common::sha256_hex(&bytes)
    );
    json!(true)
}

fn preview_id_read_succeeds(admin: &mut ApiClient, preview_id: &str) -> bool {
    let read: PreviewReadResult = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.to_string(),
            max_size: None,
        })
        .expect("read preview");
    let _ = read.mime;
    true
}

#[test]
fn list_facets_get_job_isolation_unknown_tools_and_validation() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "facets-tool", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let response = client.tools_call("list_facets", json!({}));
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    let admin_facets = fixture
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("admin facets");
    assert_eq!(
        structured["fields"],
        serde_json::to_value(&admin_facets.fields).unwrap()
    );
    let fields = structured["fields"].as_array().unwrap();
    let by_name = |name: &str| -> &Value {
        fields
            .iter()
            .find(|field| field["name"] == json!(name))
            .expect("field")
    };
    assert_eq!(
        by_name("asset_class")["values"][0]["value"],
        json!("frame_sequence")
    );
    assert_eq!(by_name("asset_class")["values"][0]["count"], json!(3));
    assert_eq!(by_name("transparent")["values"][0]["value"], json!("true"));
    assert_eq!(by_name("transparent")["values"][0]["count"], json!(3));
    assert_eq!(by_name("playback_frame_count")["unknown_count"], json!(1));
    assert_eq!(by_name("fps")["unknown_count"], json!(1));
    let tag_values = by_name("tags")["values"].as_array().unwrap();
    let tag_alias = tag_values
        .iter()
        .find(|value| value["value"] == json!("灰白"))
        .expect("灰白 facet");
    assert!(
        tag_alias["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|alias| alias == "gray")
    );
    let facets_text = result["content"][0]["text"].as_str().unwrap();
    assert!(facets_text.contains("asset_class"));
    assert!(facets_text.contains("frame_sequence"));
    assert!(facets_text.contains("aliases:"));
    assert!(facets_text.contains("unknown_count=1"));

    let filtered = client.tools_call(
        "list_facets",
        json!({
            "filters": { "transparent": true },
            "fields": ["playback_frame_count", "loop"]
        }),
    );
    let filtered_result = tool_ok(&filtered);
    let filtered_fields = filtered_result["structuredContent"]["fields"]
        .as_array()
        .unwrap();
    assert_eq!(filtered_fields.len(), 2);
    assert_eq!(filtered_fields[0]["name"], json!("playback_frame_count"));
    assert_eq!(filtered_fields[0]["unknown_count"], json!(0));
    let playback_values = filtered_fields[0]["values"].as_array().unwrap();
    let value_of = |value: &str| -> u64 {
        playback_values
            .iter()
            .find(|entry| entry["value"] == json!(value))
            .map(|entry| entry["count"].as_u64().unwrap())
            .unwrap_or(0)
    };
    assert_eq!(value_of("7"), 2);
    assert_eq!(value_of("8"), 1);

    let unknown_field = client.tools_call("list_facets", json!({ "fields": ["color_space"] }));
    let error = assert_tool_error(&unknown_field, ErrorCode::InvalidRequest);
    assert!(
        error["details"]["field"]
            .as_str()
            .unwrap()
            .contains("fields"),
        "unexpected field detail: {error}"
    );
    assert_eq!(error["details"]["reason"], json!("invalid_value"));
    let unknown_arg = client.tools_call("list_facets", json!({ "bogus": true }));
    let error = assert_tool_error(&unknown_arg, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("bogus"));

    // get_job sees admin library-visible import job.
    let response = client.tools_call("get_job", json!({ "job_id": fixture.import_job_id }));
    let result = tool_ok(&response);
    let job = &result["structuredContent"];
    assert_eq!(job["job_id"], json!(fixture.import_job_id));
    assert_eq!(job["kind"], json!("import_commit"));
    assert_eq!(job["status"], json!("succeeded"));
    assert_eq!(job["library_visible"], json!(true));
    assert_eq!(job["owner"]["kind"], json!("admin"));
    let job_content = result["content"][0]["text"].as_str().unwrap();
    assert!(job_content.contains(&fixture.import_job_id));
    assert!(job_content.contains("succeeded"));
    assert!(job_content.contains(&fixture.a.asset_id));

    // A job created by another session is invisible (generic not_found).
    let worker_session = issue_session(
        &mut fixture.admin,
        "job-owner",
        CapabilityTier::FullContentWrite,
    );
    let mut worker_client =
        ApiClient::connect_data(&fixture.runtime, &worker_session.token).expect("data");
    let manifest = ImportManifest {
        items: vec![ImportManifestItem {
            source: "d/upward_burst.png".to_string(),
            metadata: Some(MetadataFields {
                title: Some("隔离样本".to_string()),
                ..MetadataFields::default()
            }),
            frame_structure: Some(FrameStructureSpec {
                mode: FrameStructureMode::Single,
                grid: None,
                empty_keys: None,
                sequences: None,
                frames: None,
            }),
            files: None,
            placement: None,
        }],
    };
    let plan = worker_client
        .assets_import_plan(
            &shiori_api::ImportPlanParams {
                root_id: Some(fixture.root_id.clone()),
                upload_id: None,
                manifest,
                preview_options: None,
            },
            None,
        )
        .expect("worker plan");
    let commit = worker_client
        .assets_import_commit(
            &shiori_api::ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("worker commit");
    let worker_job = wait_job(&mut worker_client, &commit.job_id);
    assert_eq!(worker_job.status, shiori_api::JobStatus::Succeeded);
    let hidden_job_id = commit.job_id.clone();
    let hidden_response = client.tools_call("get_job", json!({ "job_id": hidden_job_id }));
    let hidden_error = assert_tool_error(&hidden_response, ErrorCode::NotFound);
    assert_eq!(hidden_error["message"], json!("resource not found"));
    assert_eq!(hidden_error["details"], json!({}));
    let nonexistent_job = client.tools_call(
        "get_job",
        json!({ "job_id": "018f4c2a-0000-7000-8000-000000000099" }),
    );
    let nonexistent_result = tool_err(&nonexistent_job);
    let nonexistent_error = &nonexistent_result["structuredContent"]["error"];
    assert_eq!(nonexistent_error, &hidden_error);
    let missing_job = client.tools_call("get_job", json!({}));
    let error = assert_tool_error(&missing_job, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("job_id"));
    let extra_job = client.tools_call(
        "get_job",
        json!({ "job_id": fixture.import_job_id, "extra": true }),
    );
    let error = assert_tool_error(&extra_job, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("extra"));

    // Unknown/unmapped tools never call Core.
    for tool in ["export_asset", "totally_unknown"] {
        let response = client.tools_call(tool, json!({}));
        let error = assert_tool_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["reason"], json!("unknown_tool"));
        assert_eq!(error["details"]["tool"], json!(tool));
    }

    // Argument schema validation errors point at the field and do not call Core.
    let extra = client.tools_call("search_assets", json!({ "bogus": true }));
    let error = assert_tool_error(&extra, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("bogus"));
    let limit = client.tools_call("search_assets", json!({ "limit": 51 }));
    let error = assert_tool_error(&limit, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("limit"));
    let null_query = client.tools_call("search_assets", json!({ "query": null }));
    let error = assert_tool_error(&null_query, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("query"));
    let filter_unknown = client.tools_call(
        "search_assets",
        json!({ "filters": { "transparency": true } }),
    );
    let error = assert_tool_error(&filter_unknown, ErrorCode::InvalidRequest);
    assert!(
        error["details"]["field"]
            .as_str()
            .unwrap()
            .contains("transparency")
    );
    let preview_kind =
        client.tools_call("search_assets", json!({ "preview": { "kind": "frame" } }));
    let error = assert_tool_error(&preview_kind, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("preview.kind"));
    let preview_columns = client.tools_call(
        "search_assets",
        json!({ "preview": { "kind": "filmstrip", "columns": 2 } }),
    );
    let error = assert_tool_error(&preview_columns, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("columns"));

    // Session created job is visible to its owner (through Core API), not others.
    let own_job = worker_client
        .jobs_get(&shiori_api::GetJobParams {
            job_id: hidden_job_id.clone(),
        })
        .expect("owner sees own job");
    assert_eq!(own_job.job_id, hidden_job_id);

    // Revoke: all mapped tools return unauthenticated tool errors.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    let revoked_search = client.tools_call("search_assets", target_search_args(None));
    let error = assert_tool_error(&revoked_search, ErrorCode::Unauthenticated);
    assert_eq!(error["details"]["reason"], json!("session_revoked"));
    let revoked_facets = client.tools_call("list_facets", json!({}));
    let error = assert_tool_error(&revoked_facets, ErrorCode::Unauthenticated);
    assert_eq!(error["details"]["reason"], json!("session_revoked"));
    let revoked_job = client.tools_call("get_job", json!({ "job_id": fixture.import_job_id }));
    let error = assert_tool_error(&revoked_job, ErrorCode::Unauthenticated);
    assert_eq!(error["details"]["reason"], json!("session_revoked"));

    drop(client);
    fixture.stop();
}

#[test]
fn revoked_session_precedence_and_schema_validation_without_business_call() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "precedence", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    // Adapter-side schema validation rejects before forwarding: Core would
    // report `batch_too_large`, while the adapter reports its field path.
    let items: Vec<Value> = (0..101)
        .map(|_| json!({ "asset_id": fixture.a.asset_id }))
        .collect();
    let too_many = client.tools_call("get_assets", json!({ "items": items }));
    let error = assert_tool_error(&too_many, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("items"));
    assert_eq!(error["details"]["reason"], json!("out_of_range"));

    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");

    // Known tools check the session before schema validation, so invalid
    // arguments on a revoked session still report session_revoked.
    for (tool, args) in [
        ("search_assets", json!({ "bogus": true })),
        ("get_job", json!({})),
        ("get_assets", json!({ "items": [] })),
    ] {
        let response = client.tools_call(tool, args);
        let error = assert_tool_error(&response, ErrorCode::Unauthenticated);
        assert_eq!(error["message"], json!("session revoked"));
        assert_eq!(error["details"]["reason"], json!("session_revoked"));
    }

    // Unknown tool names stay adapter-side even on a revoked session.
    for tool in ["export_asset", "totally_unknown"] {
        let response = client.tools_call(tool, json!({ "bogus": true }));
        let error = assert_tool_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["reason"], json!("unknown_tool"));
        assert_eq!(error["details"]["tool"], json!(tool));
    }

    // resources/list is a static empty list and does not consult Core.
    let listed = client.request("resources/list", json!({}));
    assert_eq!(listed["result"], json!({ "resources": [] }));

    drop(client);
    fixture.stop();
}

fn large_noise_png(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    let mut state: u32 = 0x9E37_79B9;
    for byte in &mut rgba {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = (state >> 24) as u8;
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&rgba).expect("png data");
    }
    output
}

#[test]
fn resource_read_rejects_content_larger_than_limit() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    let sample_dir = samples_root.join("large");
    fs::create_dir_all(&sample_dir).expect("sample dir");
    let png = large_noise_png(2304, 2304);
    assert!(
        png.len() > 16 * 1024 * 1024,
        "PNG must exceed 16 MiB: {}",
        png.len()
    );
    assert!(png.len() <= 64 * 1024 * 1024);
    fs::write(sample_dir.join("noise.png"), &png).expect("sample write");

    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![ImportManifestItem {
            source: "large/noise.png".to_string(),
            metadata: Some(MetadataFields::default()),
            frame_structure: Some(FrameStructureSpec {
                mode: FrameStructureMode::Single,
                grid: None,
                empty_keys: None,
                sequences: None,
                frames: None,
            }),
            files: None,
            placement: None,
        }],
    };
    let (_job_id, items) = commit_manifest(&mut admin, &root_id, manifest);
    let asset_id = items[0].asset_id.clone().expect("asset id");
    let version_id = items[0].version_id.clone().expect("version id");

    let session = issue_session(&mut admin, "large-content", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&runtime, &session.token);
    client.initialize_and_notify();
    let uri = format!("shiori://content/{asset_id}/{version_id}/primary");
    let response = client.resources_read(&uri);
    assert!(
        response.get("result").is_none() || response["result"].is_null(),
        "oversized resource must not return blob data: {response}"
    );
    assert_eq!(response["error"]["code"], json!(-32000));
    assert_eq!(response["error"]["message"], json!("resource read failed"));
    let data = &response["error"]["data"];
    assert_eq!(data["code"], json!("invalid_request"));
    assert_eq!(data["details"]["reason"], json!("content_too_large"));
    assert_eq!(data["details"]["max_bytes"], json!(16777216));
    assert_eq!(data["details"]["total_size"], json!(png.len() as u64));

    // Ranged read_content serves bytes past the 16 MiB boundary through
    // structuredContent.data_base64, and a final partial range stays non-image.
    let first = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "offset": 0, "max_bytes": 1024 }),
    );
    let first_result = tool_ok(&first);
    let first_structured = &first_result["structuredContent"];
    assert_eq!(first_structured["offset"], json!(0));
    assert_eq!(first_structured["bytes_returned"], json!(1024));
    assert_eq!(first_structured["truncated"], json!(true));
    assert_eq!(
        png_bytes(first_structured["data_base64"].as_str().unwrap()),
        png[..1024]
    );
    assert!(
        first_result["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] != json!("image"))
    );

    let boundary_offset: u64 = 16 * 1024 * 1024;
    let boundary = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "offset": boundary_offset, "max_bytes": 1024 }),
    );
    let boundary_result = tool_ok(&boundary);
    let boundary_structured = &boundary_result["structuredContent"];
    assert_eq!(boundary_structured["offset"], json!(boundary_offset));
    assert_eq!(boundary_structured["bytes_returned"], json!(1024));
    assert_eq!(boundary_structured["truncated"], json!(true));
    assert_eq!(
        png_bytes(boundary_structured["data_base64"].as_str().unwrap()),
        png[boundary_offset as usize..boundary_offset as usize + 1024]
    );
    assert!(
        boundary_result["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] != json!("image"))
    );

    let tail_offset = png.len() as u64 - 1024;
    let tail = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "offset": tail_offset, "max_bytes": 1024 }),
    );
    let tail_result = tool_ok(&tail);
    let tail_structured = &tail_result["structuredContent"];
    assert_eq!(tail_structured["offset"], json!(tail_offset));
    assert_eq!(tail_structured["bytes_returned"], json!(1024));
    assert_eq!(tail_structured["truncated"], json!(false));
    assert_eq!(
        png_bytes(tail_structured["data_base64"].as_str().unwrap()),
        png[png.len() - 1024..]
    );
    let tail_content = tail_result["content"].as_array().unwrap();
    assert!(
        tail_content
            .iter()
            .all(|block| block["type"] != json!("image"))
    );
    assert!(
        tail_content[0]["text"]
            .as_str()
            .unwrap()
            .contains("not the complete file")
    );

    drop(client);
    proc.stop();
}

#[test]
fn read_content_ordinal_and_content_resource_uri_variants() {
    let mut fixture = Fixture::setup();
    let frames = ["p0", "p1", "p2"]
        .iter()
        .enumerate()
        .map(|(index, key)| {
            let (role, ordinal) = match index {
                0 => (FileRole::Primary, None),
                1 => (FileRole::Attachment, None),
                _ => (FileRole::Attachment, Some(1u32)),
            };
            FrameSpec {
                key: (*key).to_string(),
                source_file: Some(role),
                source_file_ordinal: ordinal,
                rect: None,
                rotated: None,
                trim: None,
                source_size: None,
                pivot: None,
                empty: None,
            }
        })
        .collect();
    let item = ImportManifestItem {
        source: "a/upward_burst.png".to_string(),
        files: Some(vec![
            FileSpec {
                role: FileRole::Attachment,
                source: "d/upward_burst.png".to_string(),
                name: Some("d.png".to_string()),
            },
            FileSpec {
                role: FileRole::Attachment,
                source: "b/upward_burst.png".to_string(),
                name: Some("b.png".to_string()),
            },
        ]),
        metadata: Some(MetadataFields {
            title: Some("多文件序".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Files,
            grid: None,
            empty_keys: None,
            frames: Some(frames),
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec!["p0".to_string(), "p1".to_string(), "p2".to_string()],
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let (_job, items) = commit_manifest(
        &mut fixture.admin,
        &fixture.root_id,
        ImportManifest { items: vec![item] },
    );
    let asset_id = items[0].asset_id.clone().expect("asset id");
    let version_id = items[0].version_id.clone().expect("version id");

    let session = issue_session(&mut fixture.admin, "ordinal-ro", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let d_bytes = fs::read(fixture.samples.root.join("d/upward_burst.png")).unwrap();
    let b_bytes = fs::read(fixture.samples.root.join("b/upward_burst.png")).unwrap();

    // Tool: attachment ordinal 1 uses a 4th URI segment.
    let response = client.tools_call(
        "read_content",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "file_role": "attachment",
            "ordinal": 1
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["file_role"], json!("attachment"));
    assert_eq!(structured["ordinal"], json!(1));
    assert_eq!(structured["name"], json!("b.png"));
    assert_eq!(structured["sha256"], json!(fixture.samples.atlas_sha256));
    let uri_ordinal_one = format!("shiori://content/{asset_id}/{version_id}/attachment/1");
    assert_eq!(structured["resource_uri"], json!(uri_ordinal_one));
    let content = result["content"].as_array().unwrap();
    assert!(
        content
            .iter()
            .any(|block| block["type"] == json!("resource_link")
                && block["uri"] == json!(uri_ordinal_one))
    );
    let image = content
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    assert_eq!(png_bytes(image["data"].as_str().unwrap()), b_bytes);

    // Tool: attachment ordinal 0 (explicit) keeps the 3-segment URI.
    let response = client.tools_call(
        "read_content",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "file_role": "attachment",
            "ordinal": 0
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["ordinal"], json!(0));
    assert_eq!(structured["name"], json!("d.png"));
    assert_eq!(structured["sha256"], json!(fixture.samples.d_sha256));
    let uri_attachment = format!("shiori://content/{asset_id}/{version_id}/attachment");
    assert_eq!(structured["resource_uri"], json!(uri_attachment));
    let image = result["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    assert_eq!(png_bytes(image["data"].as_str().unwrap()), d_bytes);

    // Tool: default primary read keeps the existing 3-segment URI.
    let response = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "version_id": version_id }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["file_role"], json!("primary"));
    assert_eq!(structured["ordinal"], json!(0));
    let uri_primary = format!("shiori://content/{asset_id}/{version_id}/primary");
    assert_eq!(structured["resource_uri"], json!(uri_primary));

    // Resource URI: 3 segments default ordinal 0, 4 segments select ordinal.
    let read = client.resources_read(&uri_attachment);
    assert!(read["error"].is_null(), "3-segment read failed: {read}");
    let entry = &read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(uri_attachment));
    assert_eq!(png_bytes(entry["blob"].as_str().unwrap()), d_bytes);
    assert_eq!(entry["_meta"]["shiori"]["file_role"], json!("attachment"));
    assert_eq!(entry["_meta"]["shiori"]["ordinal"], json!(0));
    assert_eq!(
        entry["_meta"]["shiori"]["sha256"],
        json!(fixture.samples.d_sha256)
    );

    let read = client.resources_read(&uri_ordinal_one);
    assert!(read["error"].is_null(), "4-segment read failed: {read}");
    let entry = &read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(uri_ordinal_one));
    assert_eq!(png_bytes(entry["blob"].as_str().unwrap()), b_bytes);
    assert_eq!(entry["_meta"]["shiori"]["file_role"], json!("attachment"));
    assert_eq!(entry["_meta"]["shiori"]["ordinal"], json!(1));

    let uri_attachment_zero = format!("shiori://content/{asset_id}/{version_id}/attachment/0");
    let read = client.resources_read(&uri_attachment_zero);
    assert!(read["error"].is_null(), "explicit ordinal 0 failed: {read}");
    let entry = &read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(uri_attachment_zero));
    assert_eq!(png_bytes(entry["blob"].as_str().unwrap()), d_bytes);

    let uri_primary_zero = format!("shiori://content/{asset_id}/{version_id}/primary/0");
    let read = client.resources_read(&uri_primary_zero);
    assert!(read["error"].is_null(), "primary/0 failed: {read}");
    let entry = &read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(uri_primary_zero));
    assert_eq!(
        png_bytes(entry["blob"].as_str().unwrap()),
        fs::read(fixture.samples.root.join("a/upward_burst.png")).unwrap()
    );

    // Missing ordinal is generic not_found at both tool and resource levels.
    let missing = client.tools_call(
        "read_content",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "file_role": "attachment",
            "ordinal": 9
        }),
    );
    let error = assert_tool_error(&missing, ErrorCode::NotFound);
    assert_eq!(error["details"], json!({}));
    let missing_uri = format!("shiori://content/{asset_id}/{version_id}/attachment/9");
    let response = client.resources_read(&missing_uri);
    assert_eq!(response["error"]["code"], json!(-32000));
    assert_eq!(response["error"]["data"]["code"], json!("not_found"));
    assert_eq!(response["error"]["data"]["details"], json!({}));

    // Malformed ordinal segment is invalid params; negative/invalid tool
    // ordinal is rejected by the adapter schema before calling Core.
    for uri in [
        format!("shiori://content/{asset_id}/{version_id}/attachment/xyz"),
        format!("shiori://content/{asset_id}/{version_id}/attachment/-1"),
        format!("shiori://content/{asset_id}/{version_id}/attachment/4294967296"),
    ] {
        let response = client.resources_read(&uri);
        assert_eq!(
            response["error"]["code"],
            json!(-32602),
            "uri {uri}: {response}"
        );
    }
    let bad_schema = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "ordinal": -1 }),
    );
    let error = assert_tool_error(&bad_schema, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("ordinal"));
    let bad_type = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "ordinal": "1" }),
    );
    let error = assert_tool_error(&bad_type, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("ordinal"));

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
