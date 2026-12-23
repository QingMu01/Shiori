mod common;

use std::fs;
use std::time::{Duration, Instant};

use base64::Engine as _;
use common::{Fixture, McpClient, issue_session, wait_index_ready};
use serde_json::{Value, json};
use shiori_api::{
    ApiClient, AssetGetRequest, AssetsGetParams, CapabilityTier, CreateUploadSessionParams,
    ErrorCode, ListUploadSessionsParams, Placement, PurgeRetentionItem, PurgeRetentionParams,
    RevokeSessionParams, UploadPutParams, UploadSealParams, UploadSessionStatus,
};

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

fn assert_tool_error(response: &Value, code: ErrorCode) -> Value {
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
    let error = result["structuredContent"]["error"].clone();
    assert_eq!(
        error["code"],
        json!(code.as_str()),
        "unexpected error: {error}"
    );
    assert!(error["retryable"].is_boolean());
    assert!(error["details"].is_object());
    let expected_text = format!(
        "{}: {}",
        error["code"].as_str().unwrap_or(""),
        error["message"].as_str().unwrap_or("")
    );
    assert_eq!(result["content"][0]["text"], json!(expected_text));
    error
}

fn upload_chunked(admin: &mut ApiClient, upload_id: &str, path: &str, bytes: &[u8]) {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    admin
        .admin_upload_session_put(
            &UploadPutParams {
                upload_id: upload_id.to_string(),
                path: path.to_string(),
                offset: 0,
                data_base64: encoded,
            },
            None,
        )
        .expect("upload put");
}

fn create_sealed_upload(
    admin: &mut ApiClient,
    session_id: &str,
    target_placement: Option<&str>,
    files: &[(&str, &[u8])],
) -> String {
    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session_id.to_string()),
                target_placement: target_placement.map(|path| Placement {
                    path: path.to_string(),
                }),
                ttl_seconds: None,
            },
            None,
        )
        .expect("create upload");
    for (path, bytes) in files {
        upload_chunked(admin, &upload.upload_id, path, bytes);
    }
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal upload");
    upload.upload_id
}

fn assert_upload_consumed_or_purged(admin: &mut ApiClient, upload_id: &str) {
    let listed = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list uploads");
    // Maintenance purges consumed sessions once the consuming job is terminal,
    // so the row can legitimately disappear before this check.
    if let Some(entry) = listed
        .sessions
        .iter()
        .find(|entry| entry.upload_id == upload_id)
    {
        assert_eq!(entry.status, UploadSessionStatus::Consumed);
    }
}

fn get_asset(admin: &mut ApiClient, asset_id: &str) -> shiori_api::AssetView {
    let mut result = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get");
    result.items.remove(0).asset.expect("asset")
}

fn wait_mcp_job(client: &mut McpClient, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let response = client.tools_call("get_job", json!({ "job_id": job_id }));
        let result = tool_ok(&response);
        let job = result["structuredContent"].clone();
        let status = job["status"].as_str().unwrap_or("");
        if matches!(status, "succeeded" | "partial" | "failed" | "cancelled") {
            return job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn grid_frame_structure(fps: f64) -> Value {
    json!({
        "mode": "grid",
        "grid": {
            "columns": 4,
            "rows": 2,
            "origin": [0, 0],
            "cell": [64, 64],
            "gap": [0, 0],
            "order": "row_major"
        },
        "empty_keys": ["f07"],
        "sequences": [{
            "name": "default",
            "frames": ["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
            "fps": fps,
            "loop": false
        }]
    })
}

const CONTENT_TOOL_NAMES: [&str; 6] = [
    "import_assets",
    "replace_asset_content",
    "set_frame_structure",
    "move_assets",
    "delete_assets",
    "restore_assets",
];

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
    let job = wait_mcp_job(&mut client, &job_id);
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
    let job = wait_mcp_job(&mut client, &draft_job_id);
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
    let job = wait_mcp_job(&mut client, &upload_job_id);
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

#[test]
fn move_assets_dry_run_conflicts_partial_batch_and_idempotency() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-mover",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let missing_asset = "018f4c2a-0000-7000-8000-000000000099";

    // dry_run move reports would_move with the target placement.
    let dry_response = client.tools_call(
        "move_assets",
        json!({
            "dry_run": true,
            "items": [{
                "asset_id": fixture.a.asset_id,
                "expected_version": fixture.a.version_id,
                "expected_placement": { "path": "/" },
                "placement": { "path": "/heroes/a" }
            }]
        }),
    );
    let dry_result = tool_ok(&dry_response);
    let structured = &dry_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["status"], json!("succeeded"));
    assert_eq!(structured["success_count"], json!(1));
    assert_eq!(structured["failure_count"], json!(0));
    let item = &structured["items"][0];
    assert_eq!(item["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(item["ok"], json!(true));
    assert_eq!(item["applied"], json!(false));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["status"], json!("would_move"));
    assert_eq!(item["placement"]["path"], json!("/heroes/a"));
    let dry_text = dry_result["content"][0]["text"].as_str().unwrap();
    assert!(dry_text.starts_with("dry_run=true status=succeeded success=1 failure=0"));
    assert!(dry_text.contains(&format!(
        "[0] {} would_move placement=/heroes/a",
        fixture.a.asset_id
    )));
    assert_eq!(
        get_asset(&mut fixture.admin, &fixture.a.asset_id)
            .placement
            .path,
        "/"
    );

    // Formal move updates placement; replaying the same key returns the result.
    let formal_request = json!({
        "idempotency_key": "move-1",
        "items": [{
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "expected_placement": { "path": "/" },
            "placement": { "path": "/heroes/a" }
        }]
    });
    let formal_response = client.tools_call("move_assets", formal_request.clone());
    let formal_result = tool_ok(&formal_response);
    let structured = &formal_result["structuredContent"];
    assert_eq!(structured["status"], json!("succeeded"));
    let item = &structured["items"][0];
    assert_eq!(item["status"], json!("moved"));
    assert_eq!(item["applied"], json!(true));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["placement"]["path"], json!("/heroes/a"));
    let formal_text = formal_result["content"][0]["text"].as_str().unwrap();
    assert!(formal_text.contains(&format!(
        "[0] {} moved placement=/heroes/a",
        fixture.a.asset_id
    )));
    assert_eq!(
        get_asset(&mut fixture.admin, &fixture.a.asset_id)
            .placement
            .path,
        "/heroes/a"
    );
    let replay_response = client.tools_call("move_assets", formal_request);
    let replay_result = tool_ok(&replay_response);
    assert_eq!(
        replay_result["structuredContent"],
        formal_result["structuredContent"]
    );

    // Occupied non-root path conflicts and reports the current owner.
    let conflict_response = client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.b.asset_id,
                "placement": { "path": "/heroes/a" }
            }]
        }),
    );
    let conflict_result = tool_ok(&conflict_response);
    let structured = &conflict_result["structuredContent"];
    assert_eq!(structured["status"], json!("failed"));
    assert_eq!(structured["success_count"], json!(0));
    assert_eq!(structured["failure_count"], json!(1));
    let error = &structured["items"][0]["error"];
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["details"]["reason"], json!("placement_conflict"));
    assert_eq!(
        error["details"]["current_asset_id"],
        json!(fixture.a.asset_id)
    );
    let conflict_text = conflict_result["content"][0]["text"].as_str().unwrap();
    assert!(conflict_text.contains(&format!(
        "[0] {} failed error: conflict: placement_conflict current_asset_id={}",
        fixture.b.asset_id, fixture.a.asset_id
    )));

    // expected_placement mismatch reports the current path.
    let changed_response = client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.a.asset_id,
                "expected_placement": { "path": "/" },
                "placement": { "path": "/heroes/a2" }
            }]
        }),
    );
    let changed_result = tool_ok(&changed_response);
    let error = &changed_result["structuredContent"]["items"][0]["error"];
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["details"]["reason"], json!("placement_changed"));
    assert_eq!(
        error["details"]["current"]["placement"]["path"],
        json!("/heroes/a")
    );
    let changed_text = changed_result["content"][0]["text"].as_str().unwrap();
    assert!(changed_text.contains(&format!(
        "[0] {} failed error: conflict: placement_changed current_placement=/heroes/a",
        fixture.a.asset_id
    )));

    // stale_version carries the current version id.
    let stale_response = client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.b.asset_id,
                "expected_version": fixture.a.version_id,
                "placement": { "path": "/stale/b" }
            }]
        }),
    );
    let stale_result = tool_ok(&stale_response);
    let error = &stale_result["structuredContent"]["items"][0]["error"];
    assert_eq!(error["code"], json!("stale_version"));
    assert_eq!(
        error["details"]["current"]["current_version_id"],
        json!(fixture.b.version_id)
    );
    let stale_text = stale_result["content"][0]["text"].as_str().unwrap();
    assert!(stale_text.contains(&format!(
        "[0] {} failed error: stale_version: asset version changed current_version={}",
        fixture.b.asset_id, fixture.b.version_id
    )));

    // Partial batch: one success, one placement conflict, one not_found.
    let batch_request = json!({
        "idempotency_key": "move-batch-1",
        "items": [
            { "asset_id": fixture.c.asset_id, "placement": { "path": "/batch/c" } },
            { "asset_id": fixture.b.asset_id, "placement": { "path": "/heroes/a" } },
            { "asset_id": missing_asset, "placement": { "path": "/batch/missing" } }
        ]
    });
    let batch_response = client.tools_call("move_assets", batch_request.clone());
    let batch_result = tool_ok(&batch_response);
    let structured = &batch_result["structuredContent"];
    assert_eq!(structured["status"], json!("partial"));
    assert_eq!(structured["success_count"], json!(1));
    assert_eq!(structured["failure_count"], json!(2));
    assert_eq!(structured["items"][0]["status"], json!("moved"));
    assert_eq!(
        structured["items"][1]["error"]["details"]["reason"],
        json!("placement_conflict")
    );
    assert_eq!(structured["items"][2]["error"]["code"], json!("not_found"));
    assert_eq!(
        structured["items"][2]["error"]["message"],
        json!("resource not found")
    );
    let batch_text = batch_result["content"][0]["text"].as_str().unwrap();
    assert!(batch_text.starts_with("dry_run=false status=partial success=1 failure=2"));
    assert!(batch_text.contains(&format!(
        "[0] {} moved placement=/batch/c",
        fixture.c.asset_id
    )));
    assert!(batch_text.contains(&format!(
        "[1] {} failed error: conflict: placement_conflict current_asset_id={}",
        fixture.b.asset_id, fixture.a.asset_id
    )));
    assert!(batch_text.contains(&format!(
        "[2] {missing_asset} failed error: not_found: resource not found"
    )));
    let batch_replay_response = client.tools_call("move_assets", batch_request);
    let batch_replay_result = tool_ok(&batch_replay_response);
    assert_eq!(
        batch_replay_result["structuredContent"],
        batch_result["structuredContent"]
    );

    drop(client);
    fixture.stop();
}

#[test]
fn delete_assets_and_restore_assets_lifecycle_and_conflicts() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-lifecycle",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    // dry_run trash shows the planned purge_after.
    let dry_response = client.tools_call(
        "delete_assets",
        json!({
            "dry_run": true,
            "items": [{
                "asset_id": fixture.a.asset_id,
                "expected_version": fixture.a.version_id
            }]
        }),
    );
    let dry_result = tool_ok(&dry_response);
    let structured = &dry_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["status"], json!("succeeded"));
    assert_eq!(structured["success_count"], json!(1));
    assert_eq!(structured["failure_count"], json!(0));
    let item = &structured["items"][0];
    assert_eq!(item["ok"], json!(true));
    assert_eq!(item["applied"], json!(false));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["status"], json!("would_trash"));
    assert_eq!(item["lifecycle"]["status"], json!("active"));
    let planned_purge_after = item["purge_after"]
        .as_str()
        .expect("purge after")
        .to_string();
    let dry_text = dry_result["content"][0]["text"].as_str().unwrap();
    assert!(dry_text.starts_with("dry_run=true status=succeeded success=1 failure=0"));
    assert!(dry_text.contains(&format!(
        "[0] {} would_trash purge_after={planned_purge_after}",
        fixture.a.asset_id
    )));

    // Formal trash records lifecycle and purge_after, and removes from search.
    let trash_request = json!({
        "idempotency_key": "trash-1",
        "items": [{
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id
        }]
    });
    let trash_response = client.tools_call("delete_assets", trash_request.clone());
    let trash_result = tool_ok(&trash_response);
    let structured = &trash_result["structuredContent"];
    let item = &structured["items"][0];
    assert_eq!(item["applied"], json!(true));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["status"], json!("trashed"));
    assert_eq!(item["lifecycle"]["status"], json!("trashed"));
    let purge_after = item["purge_after"]
        .as_str()
        .expect("purge after")
        .to_string();
    assert!(item["lifecycle"]["trashed_at"].as_str().is_some());
    assert_eq!(item["lifecycle"]["purge_after"], json!(purge_after));
    let trash_text = trash_result["content"][0]["text"].as_str().unwrap();
    assert!(trash_text.contains(&format!(
        "[0] {} trashed purge_after={purge_after}",
        fixture.a.asset_id
    )));
    let search_response = client.tools_call("search_assets", json!({ "query": "向上爆发" }));
    let search_result = tool_ok(&search_response);
    let items = search_result["structuredContent"]["items"]
        .as_array()
        .expect("search items");
    assert!(
        items
            .iter()
            .all(|card| card["asset_id"] != json!(fixture.a.asset_id)),
        "trashed asset must not be searchable: {items:?}"
    );
    let get_response = client.tools_call(
        "get_assets",
        json!({ "items": [{ "asset_id": fixture.a.asset_id }] }),
    );
    let get_result = tool_ok(&get_response);
    assert_eq!(
        get_result["structuredContent"]["items"][0]["asset"]["lifecycle"]["status"],
        json!("trashed")
    );
    let replay_response = client.tools_call("delete_assets", trash_request);
    let replay_result = tool_ok(&replay_response);
    assert_eq!(
        replay_result["structuredContent"],
        trash_result["structuredContent"]
    );

    // Trashing an already-trashed asset is unchanged and has no purge_after.
    let unchanged_response = client.tools_call(
        "delete_assets",
        json!({
            "idempotency_key": "trash-2",
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
    );
    let unchanged_result = tool_ok(&unchanged_response);
    let item = &unchanged_result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("unchanged"));
    assert_eq!(item["applied"], json!(false));
    assert_eq!(item["changed"], json!(false));
    let unchanged_text = unchanged_result["content"][0]["text"].as_str().unwrap();
    assert!(unchanged_text.contains(&format!("[0] {} unchanged", fixture.a.asset_id)));
    assert!(!unchanged_text.contains("purge_after"));

    // Restore dry_run and formal restore bring the asset back.
    let restore_dry_response = client.tools_call(
        "restore_assets",
        json!({ "dry_run": true, "items": [{ "asset_id": fixture.a.asset_id }] }),
    );
    let restore_dry_result = tool_ok(&restore_dry_response);
    let structured = &restore_dry_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["items"][0]["status"], json!("would_restore"));
    assert_eq!(structured["items"][0]["applied"], json!(false));
    assert_eq!(structured["items"][0]["changed"], json!(true));
    let restore_dry_text = restore_dry_result["content"][0]["text"].as_str().unwrap();
    assert!(restore_dry_text.contains(&format!(
        "[0] {} would_restore placement=/",
        fixture.a.asset_id
    )));

    let restore_response = client.tools_call(
        "restore_assets",
        json!({
            "idempotency_key": "restore-1",
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
    );
    let restore_result = tool_ok(&restore_response);
    let structured = &restore_result["structuredContent"];
    let item = &structured["items"][0];
    assert_eq!(item["status"], json!("restored"));
    assert_eq!(item["applied"], json!(true));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["lifecycle"]["status"], json!("active"));
    assert_eq!(item["placement"]["path"], json!("/"));
    let restore_text = restore_result["content"][0]["text"].as_str().unwrap();
    assert!(restore_text.starts_with("dry_run=false status=succeeded success=1 failure=0"));
    assert!(restore_text.contains(&format!("[0] {} restored placement=/", fixture.a.asset_id)));
    assert_eq!(
        get_asset(&mut fixture.admin, &fixture.a.asset_id)
            .placement
            .path,
        "/"
    );
    wait_index_ready(&mut fixture.admin, 4);
    let search_response = client.tools_call("search_assets", json!({ "query": "向上爆发" }));
    let search_result = tool_ok(&search_response);
    assert!(
        search_result["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["asset_id"] == json!(fixture.a.asset_id)),
        "restored asset must be searchable again"
    );
    let restore_again_response = client.tools_call(
        "restore_assets",
        json!({ "items": [{ "asset_id": fixture.a.asset_id }] }),
    );
    let restore_again_result = tool_ok(&restore_again_response);
    let item = &restore_again_result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("unchanged"));
    assert_eq!(item["applied"], json!(false));
    assert!(item["placement"].is_object());
    let restore_again_text = restore_again_result["content"][0]["text"].as_str().unwrap();
    assert!(
        restore_again_text.contains(&format!("[0] {} unchanged placement=/", fixture.a.asset_id))
    );

    // Restore placement conflict and placement override.
    tool_ok(&client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.b.asset_id,
                "placement": { "path": "/spot/b" }
            }]
        }),
    ));
    tool_ok(&client.tools_call(
        "delete_assets",
        json!({ "items": [{ "asset_id": fixture.b.asset_id }] }),
    ));
    tool_ok(&client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.c.asset_id,
                "placement": { "path": "/spot/b" }
            }]
        }),
    ));
    let restore_conflict_response = client.tools_call(
        "restore_assets",
        json!({ "items": [{ "asset_id": fixture.b.asset_id }] }),
    );
    let restore_conflict_result = tool_ok(&restore_conflict_response);
    let structured = &restore_conflict_result["structuredContent"];
    assert_eq!(structured["status"], json!("failed"));
    let error = &structured["items"][0]["error"];
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["details"]["reason"], json!("placement_conflict"));
    assert_eq!(
        error["details"]["current_asset_id"],
        json!(fixture.c.asset_id)
    );
    let conflict_text = restore_conflict_result["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(conflict_text.contains(&format!(
        "[0] {} failed error: conflict: placement_conflict",
        fixture.b.asset_id
    )));
    let override_response = client.tools_call(
        "restore_assets",
        json!({
            "items": [{
                "asset_id": fixture.b.asset_id,
                "placement": { "path": "/spot/b2" }
            }]
        }),
    );
    let override_result = tool_ok(&override_response);
    let item = &override_result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("restored"));
    assert_eq!(item["placement"]["path"], json!("/spot/b2"));
    let override_text = override_result["content"][0]["text"].as_str().unwrap();
    assert!(override_text.contains(&format!(
        "[0] {} restored placement=/spot/b2",
        fixture.b.asset_id
    )));
    assert_eq!(
        get_asset(&mut fixture.admin, &fixture.b.asset_id)
            .placement
            .path,
        "/spot/b2"
    );

    // Purged assets report not_found with reason asset_purged.
    fixture
        .admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: fixture.d.asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("admin purge");
    let purged_response = client.tools_call(
        "restore_assets",
        json!({ "items": [{ "asset_id": fixture.d.asset_id }] }),
    );
    let purged_result = tool_ok(&purged_response);
    let item = &purged_result["structuredContent"]["items"][0];
    assert_eq!(item["ok"], json!(false));
    assert_eq!(item["error"]["code"], json!("not_found"));
    assert_eq!(item["error"]["details"]["reason"], json!("asset_purged"));
    let purged_text = purged_result["content"][0]["text"].as_str().unwrap();
    assert!(purged_text.contains(&format!(
        "[0] {} failed error: not_found: asset_purged",
        fixture.d.asset_id
    )));

    drop(client);
    fixture.stop();
}

#[test]
fn malformed_content_tool_arguments_return_invalid_request() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-malformed",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let a = fixture.a.asset_id.clone();
    let v1 = fixture.a.version_id.clone();
    let root = fixture.root_id.clone();

    let cases: Vec<(&str, Value, &str, &str)> = vec![
        (
            "import_assets",
            json!({ "draft_id": "d", "idempotency_key": "bad key!" }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "import_assets",
            json!({ "bogus": true }),
            "bogus",
            "unknown_field",
        ),
        (
            "import_assets",
            json!({ "root_id": root, "manifest": "x" }),
            "manifest",
            "invalid_type",
        ),
        (
            "import_assets",
            json!({ "root_id": root, "manifest": {} }),
            "manifest.items",
            "missing_field",
        ),
        (
            "import_assets",
            json!({ "root_id": root, "manifest": { "items": [] } }),
            "manifest.items",
            "out_of_range",
        ),
        (
            "import_assets",
            json!({
                "root_id": root,
                "manifest": { "items": [{}] },
                "preview_options": { "columns": 17 }
            }),
            "preview_options.columns",
            "out_of_range",
        ),
        (
            "import_assets",
            json!({ "draft_id": "d", "dry_run": true }),
            "dry_run",
            "invalid_value",
        ),
        (
            "import_assets",
            json!({
                "root_id": root,
                "upload_id": "u",
                "manifest": { "items": [{}] }
            }),
            "upload_id",
            "invalid_value",
        ),
        (
            "import_assets",
            json!({ "manifest": { "items": [{}] } }),
            "root_id",
            "missing_field",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "source": "a/upward_burst.png",
                "frame_structure": "bad"
            }),
            "frame_structure",
            "invalid_type",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "source": "a/upward_burst.png",
                "frame_structure": { "mode": "single" },
                "reuse_frame_structure": true
            }),
            "reuse_frame_structure",
            "conflicting_frame_structure_options",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "source": "a/upward_burst.png"
            }),
            "root_id",
            "missing_field",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "upload_id": "u",
                "source": "a/upward_burst.png"
            }),
            "upload_id",
            "invalid_value",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "source": "a/upward_burst.png",
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "replace_asset_content",
            json!({ "asset_id": a, "root_id": root, "source": "a/upward_burst.png" }),
            "expected_version",
            "missing_field",
        ),
        (
            "replace_asset_content",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "root_id": root,
                "source": "a/upward_burst.png",
                "files": [{ "role": "primary", "source": "x" }]
            }),
            "files[0].role",
            "invalid_value",
        ),
        (
            "set_frame_structure",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "frame_structure": "bad"
            }),
            "frame_structure",
            "invalid_type",
        ),
        (
            "set_frame_structure",
            json!({ "asset_id": a, "expected_version": v1 }),
            "frame_structure",
            "missing_field",
        ),
        (
            "set_frame_structure",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "frame_structure": {},
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "set_frame_structure",
            json!({
                "asset_id": a,
                "expected_version": v1,
                "frame_structure": {},
                "bogus": true
            }),
            "bogus",
            "unknown_field",
        ),
        (
            "move_assets",
            json!({ "items": [{ "asset_id": a }] }),
            "items[0].placement",
            "missing_field",
        ),
        (
            "move_assets",
            json!({
                "items": [{ "asset_id": a, "placement": { "path": "/x" } }],
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "move_assets",
            json!({ "items": [{ "asset_id": a, "placement": "bad" }] }),
            "items[0].placement",
            "invalid_type",
        ),
        (
            "move_assets",
            json!({ "items": [{ "asset_id": a, "placement": {} }] }),
            "items[0].placement.path",
            "missing_field",
        ),
        (
            "move_assets",
            json!({ "items": [] }),
            "items",
            "out_of_range",
        ),
        (
            "move_assets",
            json!({
                "items": [{
                    "asset_id": a,
                    "placement": { "path": "/x" },
                    "bogus": true
                }]
            }),
            "items[0].bogus",
            "unknown_field",
        ),
        (
            "delete_assets",
            json!({ "items": [{}] }),
            "items[0].asset_id",
            "missing_field",
        ),
        (
            "delete_assets",
            json!({ "items": [{ "asset_id": a, "expected_version": 1 }] }),
            "items[0].expected_version",
            "invalid_type",
        ),
        (
            "delete_assets",
            json!({ "items": [] }),
            "items",
            "out_of_range",
        ),
        (
            "delete_assets",
            json!({
                "items": [{ "asset_id": a }],
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
        (
            "restore_assets",
            json!({ "items": [{}] }),
            "items[0].asset_id",
            "missing_field",
        ),
        (
            "restore_assets",
            json!({
                "items": [{
                    "asset_id": a,
                    "placement": { "path": "/x" },
                    "bogus": true
                }]
            }),
            "items[0].bogus",
            "unknown_field",
        ),
        (
            "restore_assets",
            json!({
                "items": [{
                    "asset_id": a,
                    "placement": { "path": 1 }
                }]
            }),
            "items[0].placement.path",
            "invalid_type",
        ),
        (
            "restore_assets",
            json!({
                "items": [{ "asset_id": a }],
                "idempotency_key": "bad key!"
            }),
            "idempotency_key",
            "invalid_value",
        ),
    ];
    for (tool, arguments, field, reason) in cases {
        let response = client.tools_call(tool, arguments);
        let error = assert_tool_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["field"], json!(field), "{tool} {error}");
        assert_eq!(error["details"]["reason"], json!(reason), "{tool} {error}");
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
    let job = wait_mcp_job(&mut client, &job_id);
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
