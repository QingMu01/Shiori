use super::support::*;
use super::*;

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
