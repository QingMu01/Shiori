use super::support::*;
use super::*;

#[test]
fn content_tool_visibility_hidden_calls_and_unknown_tool() {
    let mut fixture = Fixture::setup();
    let ro = issue_session(&mut fixture.admin, "content-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(
        &mut fixture.admin,
        "content-mw",
        CapabilityTier::MetadataWrite,
    );
    let fw = issue_session(
        &mut fixture.admin,
        "content-fw",
        CapabilityTier::FullContentWrite,
    );

    for (session, expected_count) in [(&ro, 13usize), (&mw, 15), (&fw, 21)] {
        let mut client = McpClient::start(&fixture.runtime, &session.token);
        client.initialize_and_notify();
        let response = client.request("tools/list", json!({}));
        assert!(response["error"].is_null(), "tools/list failed: {response}");
        let tools = response["result"]["tools"].as_array().expect("tools");
        assert_eq!(tools.len(), expected_count);
        for name in CONTENT_TOOL_NAMES {
            let present = tools.iter().any(|tool| tool["name"] == json!(name));
            assert_eq!(
                present,
                expected_count == 21,
                "tool {name} presence for {expected_count} tools"
            );
        }
    }

    // Hidden content tools are still mapped and forwarded to Core, which
    // rejects the caller's tier instead of the adapter reporting unknown_tool.
    let mut mw_client = McpClient::start(&fixture.runtime, &mw.token);
    mw_client.initialize_and_notify();
    let hidden_move = mw_client.tools_call(
        "move_assets",
        json!({ "items": [{ "asset_id": fixture.a.asset_id, "placement": { "path": "/hidden" } }] }),
    );
    let error = assert_tool_error(&hidden_move, ErrorCode::CapabilityRequired);
    assert_eq!(
        error["details"]["required_tier"],
        json!("full_content_write")
    );
    assert_eq!(error["details"]["present_tier"], json!("metadata_write"));
    assert_eq!(error["details"]["method"], json!("assets.move"));
    assert_eq!(
        hidden_move["result"]["content"][0]["text"],
        json!("capability_required: full_content_write capability required")
    );

    let mut ro_client = McpClient::start(&fixture.runtime, &ro.token);
    ro_client.initialize_and_notify();
    let hidden_delete = ro_client.tools_call(
        "delete_assets",
        json!({ "items": [{ "asset_id": fixture.a.asset_id }] }),
    );
    let error = assert_tool_error(&hidden_delete, ErrorCode::CapabilityRequired);
    assert_eq!(
        error["details"]["required_tier"],
        json!("full_content_write")
    );
    assert_eq!(error["details"]["present_tier"], json!("read_only"));
    assert_eq!(error["details"]["method"], json!("assets.trash"));

    // Adapter-unknown tool names stay adapter-side.
    let unknown = mw_client.tools_call("totally_unknown", json!({}));
    let error = assert_tool_error(&unknown, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["reason"], json!("unknown_tool"));
    assert_eq!(error["details"]["tool"], json!("totally_unknown"));

    // Revoked sessions: mapped tools report the session error before schema
    // validation; unknown tool names remain unknown_tool without touching Core.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: mw.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    let revoked_mapped = mw_client.tools_call("move_assets", json!({ "bogus": true }));
    let error = assert_tool_error(&revoked_mapped, ErrorCode::Unauthenticated);
    assert_eq!(error["message"], json!("session revoked"));
    assert_eq!(error["details"]["reason"], json!("session_revoked"));
    let revoked_unknown = mw_client.tools_call("totally_unknown", json!({ "bogus": true }));
    let error = assert_tool_error(&revoked_unknown, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["reason"], json!("unknown_tool"));
    assert_eq!(error["details"]["tool"], json!("totally_unknown"));

    drop(ro_client);
    drop(mw_client);
    fixture.stop();
}

#[test]
fn import_assets_plan_commit_draft_and_upload_flows() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-importer",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    // dry_run plan with a grid manifest: previews, placement and warnings.
    let planned_response = client.tools_call(
        "import_assets",
        json!({
            "dry_run": true,
            "root_id": fixture.root_id,
            "manifest": {
                "items": [{
                    "source": "a/upward_burst.png",
                    "frame_structure": grid_frame_structure(12.0)
                }]
            },
            "idempotency_key": "import-plan-grid-1"
        }),
    );
    let planned_result = tool_ok(&planned_response);
    let structured = &planned_result["structuredContent"];
    assert_eq!(structured["phase"], json!("planned"));
    let plan = &structured["plan"];
    let draft_id = plan["draft_id"].as_str().expect("draft id").to_string();
    assert!(!draft_id.is_empty());
    assert!(plan["expires_at"].as_str().is_some());
    assert_eq!(plan["status"], json!("succeeded"));
    assert_eq!(plan["success_count"], json!(1));
    assert_eq!(plan["failure_count"], json!(0));
    let item = &plan["items"][0];
    assert_eq!(item["index"], json!(0));
    assert_eq!(item["source"], json!("a/upward_burst.png"));
    assert_eq!(item["ok"], json!(true));
    assert_eq!(
        item["warnings"][0]["code"],
        json!("empty_slot_not_in_sequence")
    );
    let draft = &item["draft"];
    assert_eq!(draft["asset_class"], json!("frame_sequence"));
    assert_eq!(draft["frame_structure_summary"]["slot_count"], json!(8));
    assert_eq!(
        draft["frame_structure_summary"]["playback_frame_count"],
        json!(7)
    );
    assert_eq!(draft["placement"]["path"], json!("/"));
    let previews = draft["draft_previews"].as_array().expect("previews");
    assert_eq!(previews.len(), 2);
    assert!(previews.iter().all(|preview| {
        preview["preview_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("dpv_"))
    }));
    let planned_text = planned_result["content"][0]["text"]
        .as_str()
        .expect("planned text");
    assert!(planned_text.starts_with(&format!(
        "phase=planned status=succeeded success=1 failure=0 draft_id={draft_id} expires_at={}",
        plan["expires_at"].as_str().unwrap()
    )));
    assert!(
        planned_text.contains(
            "[0] a/upward_burst.png ok class=frame_sequence slots=8 playback=7 placement=/"
        ),
        "{planned_text}"
    );
    for preview in previews {
        assert!(
            planned_text.contains(preview["preview_id"].as_str().unwrap()),
            "{planned_text}"
        );
        assert!(planned_text.contains(&format!("kind={}", preview["kind"].as_str().unwrap())));
        assert!(
            planned_text.contains(&format!(
                "background={}",
                preview["background"].as_str().unwrap()
            )),
            "{planned_text}"
        );
    }
    assert!(planned_text.contains("warnings=[empty_slot_not_in_sequence]"));

    // dry_run false: plan then queue a commit job with the same idempotency key.
    let queued_request = json!({
        "root_id": fixture.root_id,
        "manifest": { "items": [{ "source": "d/upward_burst.png" }] },
        "idempotency_key": "import-commit-single-1"
    });
    let queued_response = client.tools_call("import_assets", queued_request.clone());
    let queued_result = tool_ok(&queued_response);
    let structured = &queued_result["structuredContent"];
    assert_eq!(structured["phase"], json!("queued"));
    let commit = &structured["commit"];
    assert_eq!(commit["status"], json!("queued"));
    let job_id = commit["job_id"].as_str().expect("job id").to_string();
    let commit_draft_id = commit["draft_id"].as_str().expect("draft id").to_string();
    let queued_text = queued_result["content"][0]["text"].as_str().unwrap();
    assert!(queued_text.starts_with(&format!(
        "phase=queued job_id={job_id} draft_id={commit_draft_id} status=queued"
    )));
    assert!(queued_text.contains("get_job"));
    let replay_response = client.tools_call("import_assets", queued_request);
    let replay_result = tool_ok(&replay_response);
    assert_eq!(
        replay_result["structuredContent"],
        queued_result["structuredContent"]
    );
    let job_response = wait_mcp_job(&mut client, &job_id);
    let job = &job_response["structuredContent"];
    assert_eq!(job["status"], json!("succeeded"));
    let job_items = job["result"]["import_commit"]["items"]
        .as_array()
        .expect("job items");
    assert_eq!(job_items[0]["ok"], json!(true));
    assert!(job_items[0]["asset_id"].as_str().is_some());

    // draft_id flow: plan dry_run then commit only the draft.
    let draft_plan_response = client.tools_call(
        "import_assets",
        json!({
            "dry_run": true,
            "root_id": fixture.root_id,
            "manifest": { "items": [{ "source": "d/upward_burst.png" }] },
            "idempotency_key": "import-draft-plan-1"
        }),
    );
    let draft_plan_result = tool_ok(&draft_plan_response);
    let draft_id = draft_plan_result["structuredContent"]["plan"]["draft_id"]
        .as_str()
        .expect("draft id")
        .to_string();
    let draft_commit_response = client.tools_call(
        "import_assets",
        json!({ "draft_id": draft_id, "idempotency_key": "import-draft-commit-1" }),
    );
    let draft_commit_result = tool_ok(&draft_commit_response);
    let structured = &draft_commit_result["structuredContent"];
    assert_eq!(structured["phase"], json!("queued"));
    let commit = &structured["commit"];
    assert_eq!(commit["draft_id"], json!(draft_id));
    let draft_job_id = commit["job_id"].as_str().unwrap().to_string();
    let draft_text = draft_commit_result["content"][0]["text"].as_str().unwrap();
    assert!(draft_text.starts_with(&format!(
        "phase=queued job_id={draft_job_id} draft_id={draft_id} status=queued"
    )));
    // Check the committed-draft conflict before the terminal job can be
    // reclaimed by periodic maintenance (which may remove committed drafts
    // after their job reaches a terminal state).
    let conflict_response = client.tools_call(
        "import_assets",
        json!({ "draft_id": draft_id, "idempotency_key": "import-draft-commit-2" }),
    );
    let error = assert_tool_error(&conflict_response, ErrorCode::Conflict);
    assert_eq!(error["details"]["reason"], json!("draft_already_committed"));
    assert_eq!(error["details"]["job_id"], json!(draft_job_id));
    let job_response = wait_mcp_job(&mut client, &draft_job_id);
    let job = &job_response["structuredContent"];
    assert_eq!(job["status"], json!("succeeded"));
    let retry_response = client.tools_call(
        "import_assets",
        json!({ "draft_id": draft_id, "idempotency_key": "import-draft-commit-1" }),
    );
    let retry_result = tool_ok(&retry_response);
    assert_eq!(
        retry_result["structuredContent"]["commit"]["job_id"],
        json!(draft_job_id)
    );

    // upload_id flow: admin creates and seals a session bound to this session.
    let sample_d = fs::read(fixture.samples.root.join("d/upward_burst.png")).expect("sample d");
    let upload_id = create_sealed_upload(
        &mut fixture.admin,
        &session.session.session_id,
        Some("/uploads/mcp"),
        &[("uploaded.png", &sample_d)],
    );
    let upload_plan_response = client.tools_call(
        "import_assets",
        json!({
            "dry_run": true,
            "upload_id": upload_id,
            "manifest": { "items": [{ "source": "uploaded.png" }] },
            "preview_options": { "background": "dark", "columns": 2 },
            "idempotency_key": "import-upload-plan-1"
        }),
    );
    let upload_plan_result = tool_ok(&upload_plan_response);
    let structured = &upload_plan_result["structuredContent"];
    assert_eq!(structured["phase"], json!("planned"));
    let plan = &structured["plan"];
    assert_eq!(plan["items"][0]["ok"], json!(true));
    assert_eq!(
        plan["items"][0]["draft"]["placement"]["path"],
        json!("/uploads/mcp")
    );
    assert_eq!(
        plan["items"][0]["draft"]["draft_previews"][0]["background"],
        json!("dark")
    );
    let upload_plan_text = upload_plan_result["content"][0]["text"].as_str().unwrap();
    assert!(upload_plan_text.contains("placement=/uploads/mcp"));
    assert!(upload_plan_text.contains("background=dark"));
    let listed = fixture
        .admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list uploads");
    assert_eq!(
        listed
            .sessions
            .iter()
            .find(|entry| entry.upload_id == upload_id)
            .expect("upload")
            .status,
        UploadSessionStatus::Sealed
    );

    let upload_commit_response = client.tools_call(
        "import_assets",
        json!({
            "upload_id": upload_id,
            "manifest": { "items": [{ "source": "uploaded.png" }] },
            "idempotency_key": "import-upload-commit-1"
        }),
    );
    let upload_commit_result = tool_ok(&upload_commit_response);
    assert_eq!(
        upload_commit_result["structuredContent"]["phase"],
        json!("queued")
    );
    let upload_job_id = upload_commit_result["structuredContent"]["commit"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    let job_response = wait_mcp_job(&mut client, &upload_job_id);
    let job = &job_response["structuredContent"];
    assert_eq!(job["status"], json!("succeeded"));
    let uploaded_asset_id = job["result"]["import_commit"]["items"][0]["asset_id"]
        .as_str()
        .expect("uploaded asset id");
    assert_eq!(
        get_asset(&mut fixture.admin, uploaded_asset_id)
            .placement
            .path,
        "/uploads/mcp"
    );
    assert_upload_consumed_or_purged(&mut fixture.admin, &upload_id);

    // Invalid argument combinations fail adapter-side with field/reason details.
    for (args, field, reason) in [
        (
            json!({
                "root_id": fixture.root_id,
                "upload_id": "upload-x",
                "manifest": { "items": [{ "source": "d/upward_burst.png" }] }
            }),
            "upload_id",
            "invalid_value",
        ),
        (
            json!({ "root_id": fixture.root_id }),
            "manifest",
            "missing_field",
        ),
        (
            json!({
                "draft_id": "draft-x",
                "manifest": { "items": [{ "source": "d/upward_burst.png" }] }
            }),
            "manifest",
            "invalid_value",
        ),
        (
            json!({ "draft_id": "draft-x", "root_id": fixture.root_id }),
            "root_id",
            "invalid_value",
        ),
        (
            json!({ "manifest": { "items": [{ "source": "d/upward_burst.png" }] } }),
            "root_id",
            "missing_field",
        ),
        (
            json!({ "root_id": fixture.root_id, "manifest": { "items": [] } }),
            "manifest.items",
            "out_of_range",
        ),
        (
            json!({
                "root_id": fixture.root_id,
                "manifest": { "items": [{ "source": "d/upward_burst.png" }] },
                "bogus": true
            }),
            "bogus",
            "unknown_field",
        ),
    ] {
        let response = client.tools_call("import_assets", args);
        let error = assert_tool_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["field"], json!(field));
        assert_eq!(error["details"]["reason"], json!(reason));
    }

    drop(client);
    fixture.stop();
}

#[test]
fn import_assets_direct_mixed_upload_preserves_precheck_failures_and_replay() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-mixed-importer",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let sample_d = fs::read(fixture.samples.root.join("d/upward_burst.png")).expect("sample d");
    let upload_id = create_sealed_upload(
        &mut fixture.admin,
        &session.session.session_id,
        Some("/uploads/mixed"),
        &[("info.txt", b"fixture"), ("anim.png", &sample_d)],
    );
    let arguments = json!({
        "upload_id": upload_id,
        "manifest": {
            "items": [
                { "source": "info.txt", "frame_structure": { "mode": "single" } },
                { "source": "anim.png", "frame_structure": { "mode": "single" } }
            ]
        },
        "idempotency_key": "mcp-mixed-direct-1"
    });

    let dry_response = client.tools_call(
        "import_assets",
        json!({
            "dry_run": true,
            "upload_id": upload_id,
            "manifest": {
                "items": [
                    { "source": "info.txt", "frame_structure": { "mode": "single" } },
                    { "source": "anim.png", "frame_structure": { "mode": "single" } }
                ]
            },
            "idempotency_key": "mcp-mixed-dry-1"
        }),
    );
    let dry_result = tool_ok(&dry_response);
    let plan = &dry_result["structuredContent"]["plan"];
    assert_eq!(plan["status"], json!("partial"));
    assert_eq!(plan["success_count"], json!(1));
    assert_eq!(plan["failure_count"], json!(1));
    assert_eq!(plan["items"][0]["index"], json!(0));
    assert_eq!(plan["items"][0]["ok"], json!(false));
    assert_eq!(plan["items"][0]["error"]["code"], json!("invalid_request"));
    assert_eq!(
        plan["items"][0]["error"]["details"]["reason"],
        json!("frame_structure_not_applicable")
    );
    assert_eq!(plan["items"][1]["index"], json!(1));
    assert_eq!(plan["items"][1]["ok"], json!(true));

    let queued_response = client.tools_call("import_assets", arguments.clone());
    let queued_result = tool_ok(&queued_response);
    let structured = &queued_result["structuredContent"];
    assert_eq!(structured["phase"], json!("queued"));
    let job_id = structured["commit"]["job_id"]
        .as_str()
        .expect("job id")
        .to_string();
    let draft_id = structured["commit"]["draft_id"]
        .as_str()
        .expect("draft id")
        .to_string();
    let replay_response = client.tools_call("import_assets", arguments);
    let replay_result = tool_ok(&replay_response);
    assert_eq!(
        replay_result["structuredContent"],
        queued_result["structuredContent"]
    );
    let job_response = wait_mcp_job(&mut client, &job_id);
    let job = &job_response["structuredContent"];
    assert_eq!(job["status"], json!("partial"), "job: {job}");
    assert_eq!(job["progress"]["completed"], json!(2));
    assert_eq!(job["progress"]["total"], json!(2));
    let result = &job["result"]["import_commit"];
    assert_eq!(result["draft_id"], json!(draft_id));
    assert_eq!(result["success_count"], json!(1));
    assert_eq!(result["failure_count"], json!(1));
    let items = result["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["index"], json!(0));
    assert_eq!(items[0]["source"], json!("info.txt"));
    assert_eq!(items[0]["ok"], json!(false));
    assert_eq!(items[0]["error"]["code"], json!("invalid_request"));
    assert_eq!(items[1]["index"], json!(1));
    assert_eq!(items[1]["source"], json!("anim.png"));
    assert_eq!(items[1]["ok"], json!(true));
    let asset_id = items[1]["asset_id"].as_str().expect("asset id");
    let asset = get_asset(&mut fixture.admin, asset_id);
    assert_eq!(asset.placement.path, "/uploads/mixed");
    drop(client);
    fixture.stop();
}
