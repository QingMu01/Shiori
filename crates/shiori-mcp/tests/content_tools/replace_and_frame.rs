use super::support::*;
use super::*;

#[test]
fn replace_asset_content_dry_run_reuse_version_and_errors() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-replacer",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let initial = get_asset(&mut fixture.admin, &fixture.a.asset_id);
    let blob_sha = initial.version.file_refs[0].blob_sha256.clone();

    // dry_run with reuse_frame_structure validates the current FrameMap.
    let dry_response = client.tools_call(
        "replace_asset_content",
        json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "root_id": fixture.root_id,
            "source": "a/upward_burst.png",
            "reuse_frame_structure": true,
            "dry_run": true
        }),
    );
    let dry_result = tool_ok(&dry_response);
    let structured = &dry_result["structuredContent"];
    assert_eq!(structured["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["applied"], json!(false));
    assert_eq!(
        structured["previous_version_id"],
        json!(fixture.a.version_id)
    );
    assert_eq!(
        structured["current_version_id"],
        json!(fixture.a.version_id)
    );
    assert!(structured.get("new_version_id").is_none());
    let plan = &structured["plan"];
    assert_eq!(plan["asset_class"], json!("frame_sequence"));
    assert_eq!(plan["frame_structure_summary"]["slot_count"], json!(8));
    assert_eq!(
        plan["frame_structure_summary"]["playback_frame_count"],
        json!(7)
    );
    assert_eq!(plan["frame_structure_summary"]["fps"], json!(12.0));
    assert_eq!(plan["frame_structure_summary"]["loop"], json!(false));
    let dry_text = dry_result["content"][0]["text"].as_str().unwrap();
    assert!(dry_text.contains(&format!(
        "asset_id={} dry_run=true applied=false previous_version_id={} current_version_id={} reused_frame_structure=true",
        fixture.a.asset_id, fixture.a.version_id, fixture.a.version_id
    )));
    assert!(dry_text.contains("plan: class=frame_sequence slots=8 playback=7 fps=12 loop=false"));
    assert!(dry_text.contains("warnings=[empty_slot_not_in_sequence]"));

    // Stale expected_version reports the current version.
    let stale_response = client.tools_call(
        "replace_asset_content",
        json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.b.version_id,
            "root_id": fixture.root_id,
            "source": "a/upward_burst.png",
            "reuse_frame_structure": true,
            "dry_run": true
        }),
    );
    let error = assert_tool_error(&stale_response, ErrorCode::StaleVersion);
    assert_eq!(error["message"], json!("asset version changed"));
    assert_eq!(
        error["details"]["current"]["current_version_id"],
        json!(fixture.a.version_id)
    );

    // Formal replace creates a new version with the same blob and frame map.
    let formal_request = json!({
        "asset_id": fixture.a.asset_id,
        "expected_version": fixture.a.version_id,
        "root_id": fixture.root_id,
        "source": "a/upward_burst.png",
        "reuse_frame_structure": true,
        "idempotency_key": "replace-formal-1"
    });
    let formal_response = client.tools_call("replace_asset_content", formal_request.clone());
    let formal_result = tool_ok(&formal_response);
    let structured = &formal_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(false));
    assert_eq!(structured["applied"], json!(true));
    let new_version_id = structured["new_version_id"]
        .as_str()
        .expect("new version")
        .to_string();
    assert_ne!(new_version_id, fixture.a.version_id);
    assert_eq!(structured["current_version_id"], json!(new_version_id));
    assert_eq!(
        structured["previous_version_id"],
        json!(fixture.a.version_id)
    );
    let version = &structured["version"];
    assert_eq!(version["version_id"], json!(new_version_id));
    assert_eq!(version["origin"], json!("replace_content"));
    assert_eq!(version["version_number"], json!(2));
    assert_eq!(version["file_refs"][0]["blob_sha256"], json!(blob_sha));
    assert_eq!(
        version["frame_map"],
        serde_json::to_value(&initial.version.frame_map).expect("frame map json")
    );
    let formal_text = formal_result["content"][0]["text"].as_str().unwrap();
    assert!(formal_text.contains(&format!(
        "asset_id={} dry_run=false applied=true previous_version_id={} current_version_id={new_version_id} new_version_id={new_version_id} reused_frame_structure=true",
        fixture.a.asset_id, fixture.a.version_id
    )));
    assert!(formal_text.contains(&format!(
        "version: version_id={new_version_id} version_number=2 origin=replace_content class=frame_sequence slots=8 playback=7 fps=12 loop=false"
    )));
    assert!(formal_text.contains("warnings=[empty_slot_not_in_sequence]"));
    let replay_response = client.tools_call("replace_asset_content", formal_request);
    let replay_result = tool_ok(&replay_response);
    assert_eq!(
        &replay_result["structuredContent"], structured,
        "idempotency replay must return the original result"
    );

    // Incompatible reuse (smaller replacement) surfaces the frame error.
    let incompatible_response = client.tools_call(
        "replace_asset_content",
        json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": new_version_id,
            "root_id": fixture.root_id,
            "source": "d/upward_burst.png",
            "reuse_frame_structure": true,
            "dry_run": true
        }),
    );
    let error = assert_tool_error(&incompatible_response, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["reason"], json!("grid_out_of_bounds"));
    assert!(error["details"].get("slot_index").is_some());
    assert!(error["details"].get("frame_key").is_some());
    assert!(error["details"].get("source_file_ordinal").is_some());

    // upload_id variant: dry_run does not consume the upload, formal does.
    let atlas_bytes = fs::read(fixture.samples.root.join("a/upward_burst.png")).expect("atlas");
    let upload_id = create_sealed_upload(
        &mut fixture.admin,
        &session.session.session_id,
        None,
        &[("replacement.png", &atlas_bytes)],
    );
    let upload_dry_response = client.tools_call(
        "replace_asset_content",
        json!({
            "asset_id": fixture.b.asset_id,
            "expected_version": fixture.b.version_id,
            "upload_id": upload_id,
            "source": "replacement.png",
            "frame_structure": { "mode": "single" },
            "dry_run": true
        }),
    );
    let upload_dry_result = tool_ok(&upload_dry_response);
    let structured = &upload_dry_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["plan"]["asset_class"], json!("static_image"));
    assert_eq!(
        structured["plan"]["frame_structure_summary"]["slot_count"],
        json!(1)
    );
    let upload_dry_text = upload_dry_result["content"][0]["text"].as_str().unwrap();
    assert!(upload_dry_text.contains("plan: class=static_image slots=1 playback=0 fps=- loop=-"));
    assert!(!upload_dry_text.contains("reused_frame_structure"));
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
    let upload_formal_response = client.tools_call(
        "replace_asset_content",
        json!({
            "asset_id": fixture.b.asset_id,
            "expected_version": fixture.b.version_id,
            "upload_id": upload_id,
            "source": "replacement.png",
            "frame_structure": { "mode": "single" },
            "idempotency_key": "replace-upload-1"
        }),
    );
    let upload_formal_result = tool_ok(&upload_formal_response);
    let structured = &upload_formal_result["structuredContent"];
    assert_eq!(structured["applied"], json!(true));
    assert_eq!(
        structured["version"]["frame_structure_summary"]["mode"],
        json!("single")
    );
    assert_eq!(structured["version"]["origin"], json!("replace_content"));
    assert_upload_consumed_or_purged(&mut fixture.admin, &upload_id);

    // Conflicting frame structure options are adapter-side errors.
    let conflict_response = client.tools_call(
        "replace_asset_content",
        json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": new_version_id,
            "root_id": fixture.root_id,
            "source": "a/upward_burst.png",
            "frame_structure": { "mode": "single" },
            "reuse_frame_structure": true
        }),
    );
    let error = assert_tool_error(&conflict_response, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("reuse_frame_structure"));
    assert_eq!(
        error["details"]["reason"],
        json!("conflicting_frame_structure_options")
    );

    drop(client);
    fixture.stop();
}

#[test]
fn set_frame_structure_dry_run_diff_version_and_stale_conflict() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-structure",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let initial = get_asset(&mut fixture.admin, &fixture.a.asset_id);
    let blob_sha = initial.version.file_refs[0].blob_sha256.clone();

    // Same structure: would_unchanged with no plan.
    let unchanged_response = client.tools_call(
        "set_frame_structure",
        json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "frame_structure": grid_frame_structure(12.0),
            "dry_run": true
        }),
    );
    let unchanged_result = tool_ok(&unchanged_response);
    let structured = &unchanged_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["applied"], json!(false));
    assert_eq!(structured["changed"], json!(false));
    assert_eq!(structured["status"], json!("would_unchanged"));
    assert!(structured.get("plan").is_none());
    let unchanged_text = unchanged_result["content"][0]["text"].as_str().unwrap();
    assert!(unchanged_text.contains("status=would_unchanged"));
    assert!(unchanged_text.contains("diff: changed=false"));

    // FPS-only dry run produces a diff and plan without changing the asset.
    let dry_response = client.tools_call(
        "set_frame_structure",
        json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "frame_structure": grid_frame_structure(24.0),
            "dry_run": true
        }),
    );
    let dry_result = tool_ok(&dry_response);
    let structured = &dry_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["applied"], json!(false));
    assert_eq!(structured["changed"], json!(true));
    assert_eq!(structured["status"], json!("would_update"));
    assert_eq!(
        structured["previous_version_id"],
        json!(fixture.a.version_id)
    );
    assert_eq!(
        structured["current_version_id"],
        json!(fixture.a.version_id)
    );
    assert!(structured.get("new_version_id").is_none());
    assert_eq!(
        structured["plan"]["frame_structure_summary"]["slot_count"],
        json!(8)
    );
    assert_eq!(
        structured["plan"]["frame_structure_summary"]["fps"],
        json!(24.0)
    );
    assert_eq!(
        structured["diff"]["sequences_changed"],
        json!([{ "name": "default", "fields": ["fps"] }])
    );
    assert_eq!(structured["diff"]["changed"], json!(true));
    let dry_text = dry_result["content"][0]["text"].as_str().unwrap();
    assert!(dry_text.contains(&format!(
        "asset_id={} dry_run=true applied=false changed=true status=would_update previous_version_id={} current_version_id={}",
        fixture.a.asset_id, fixture.a.version_id, fixture.a.version_id
    )));
    assert!(dry_text.contains(
        "diff: changed=true mode_changed=false grid_changed=false frame_keys_added=[] frame_keys_removed=[] frames_reordered=false frames_changed=[] sequences_added=[] sequences_removed=[] sequences_changed=[default:fps]"
    ));
    assert!(dry_text.contains("plan: class=frame_sequence slots=8 playback=7 fps=24 loop=false"));
    assert!(dry_text.contains("warnings=[empty_slot_not_in_sequence]"));

    // Formal FPS change creates a new structure_update version with the same blob.
    let formal_response = client.tools_call(
        "set_frame_structure",
        json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "frame_structure": grid_frame_structure(24.0),
            "idempotency_key": "set-structure-1"
        }),
    );
    let formal_result = tool_ok(&formal_response);
    let structured = &formal_result["structuredContent"];
    assert_eq!(structured["applied"], json!(true));
    assert_eq!(structured["changed"], json!(true));
    assert_eq!(structured["status"], json!("updated"));
    let new_version_id = structured["new_version_id"]
        .as_str()
        .expect("new version")
        .to_string();
    assert_ne!(new_version_id, fixture.a.version_id);
    assert_eq!(structured["current_version_id"], json!(new_version_id));
    let version = &structured["version"];
    assert_eq!(version["version_id"], json!(new_version_id));
    assert_eq!(version["version_number"], json!(2));
    assert_eq!(version["origin"], json!("structure_update"));
    assert_eq!(version["file_refs"][0]["blob_sha256"], json!(blob_sha));
    assert_eq!(version["sequences"][0]["fps"], json!(24.0));
    let formal_text = formal_result["content"][0]["text"].as_str().unwrap();
    assert!(formal_text.contains(&format!(
        "asset_id={} dry_run=false applied=true changed=true status=updated previous_version_id={} current_version_id={new_version_id} new_version_id={new_version_id}",
        fixture.a.asset_id, fixture.a.version_id
    )));
    assert!(formal_text.contains(&format!(
        "version: version_id={new_version_id} version_number=2 origin=structure_update class=frame_sequence slots=8 playback=7 fps=24 loop=false"
    )));
    assert!(formal_text.contains("sequences_changed=[default:fps]"));

    // A second writer holding the old version gets stale_version with current.
    let stale_response = client.tools_call(
        "set_frame_structure",
        json!({
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "frame_structure": grid_frame_structure(30.0),
            "dry_run": true
        }),
    );
    let error = assert_tool_error(&stale_response, ErrorCode::StaleVersion);
    assert_eq!(
        error["details"]["current"]["current_version_id"],
        json!(new_version_id)
    );

    drop(client);
    fixture.stop();
}
