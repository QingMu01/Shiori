mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::{Fixture, McpClient, issue_session, wait_job};
use serde_json::{Value, json};
use shiori_api::*;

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

fn issue_session_with_roots(
    admin: &mut ApiClient,
    subject: &str,
    tier: CapabilityTier,
    roots: Option<Vec<String>>,
) -> IssueSessionResult {
    let library_id = admin.server_info().expect("server info").library_id;
    admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: subject.to_string(),
                display_name: Some(format!("{subject}-display")),
            },
            adapter: "mcp".to_string(),
            client_name: Some(format!("{subject}-client")),
            tier: Some(tier),
            scope: roots.map(|ids| SessionScope {
                library_id,
                output_root_ids: Some(ids),
            }),
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session")
}

fn wait_mcp_job(client: &mut McpClient, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let response = client.tools_call("get_job", json!({ "job_id": job_id }));
        let result = tool_ok(&response);
        let job = result["structuredContent"].clone();
        let status = job["status"].as_str().unwrap_or("");
        if matches!(status, "succeeded" | "partial" | "failed" | "cancelled") {
            return response["result"].clone();
        }
        assert!(Instant::now() < deadline, "job did not finish: {job}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn export_assets_tool_validation_submit_get_job_and_errors() {
    let mut fixture = Fixture::setup();
    let out_dir = fixture._tmp.path().join("mcp-out");
    fs::create_dir_all(&out_dir).unwrap();
    let out_str = out_dir.to_string_lossy().into_owned();
    let root = fixture
        .admin
        .admin_output_root_add(
            &AddOutputRootParams {
                path: out_str.clone(),
                label: Some("mcp".to_string()),
            },
            None,
        )
        .expect("add output root")
        .root;
    let second_dir = fixture._tmp.path().join("mcp-out-2");
    fs::create_dir_all(&second_dir).unwrap();
    let second_root = fixture
        .admin
        .admin_output_root_add(
            &AddOutputRootParams {
                path: second_dir.to_string_lossy().into_owned(),
                label: None,
            },
            None,
        )
        .unwrap()
        .root;
    let session = issue_session_with_roots(
        &mut fixture.admin,
        "mcp-export",
        CapabilityTier::FullContentWrite,
        Some(vec![root.root_id.clone()]),
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    let init = client.initialize();
    assert!(init["error"].is_null(), "initialize: {init}");
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("export_assets"));
    assert!(instructions.contains("session-authorized output roots"));
    client.write_value(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));

    // Schema validation errors happen in the adapter without touching Core.
    let missing = client.tools_call("export_assets", json!({}));
    let error = assert_tool_error(&missing, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("items"));
    assert_eq!(error["details"]["reason"], json!("missing_field"));
    let extra = client.tools_call(
        "export_assets",
        json!({ "items": [{"asset_id": fixture.a.asset_id}], "extra": true }),
    );
    let error = assert_tool_error(&extra, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("extra"));
    assert_eq!(error["details"]["reason"], json!("unknown_field"));
    let empty = client.tools_call("export_assets", json!({ "items": [] }));
    let error = assert_tool_error(&empty, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("items"));
    let bad_format = client.tools_call(
        "export_assets",
        json!({
            "spec": {"format": "jpeg"},
            "items": [{"asset_id": fixture.a.asset_id}]
        }),
    );
    let error = assert_tool_error(&bad_format, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("spec.format"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));
    let duplicate = client.tools_call(
        "export_assets",
        json!({
            "spec": {"selection": {"scope": "frames", "frame_keys": ["f00", "f00"]}},
            "items": [{"asset_id": fixture.a.asset_id}]
        }),
    );
    let error = assert_tool_error(&duplicate, ErrorCode::InvalidRequest);
    assert_eq!(
        error["details"]["field"],
        json!("spec.selection.frame_keys")
    );
    assert_eq!(error["details"]["reason"], json!("invalid_value"));
    let bad_key = client.tools_call(
        "export_assets",
        json!({
            "idempotency_key": "bad key!",
            "items": [{"asset_id": fixture.a.asset_id}]
        }),
    );
    let error = assert_tool_error(&bad_key, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("idempotency_key"));

    // Successful submit auto-selects the single authorized root.
    let args = json!({
        "spec": {
            "mode": "frames",
            "selection": {"scope": "sequence", "sequence": "default"}
        },
        "items": [{ "asset_id": fixture.a.asset_id }],
        "idempotency_key": "mcp-export-1"
    });
    let response = client.tools_call("export_assets", args.clone());
    let result = tool_ok(&response).clone();
    let structured = &result["structuredContent"];
    assert_eq!(structured["status"], json!("queued"));
    assert_eq!(structured["root_id"], json!(root.root_id));
    let delivery_id = structured["delivery_id"].as_str().unwrap().to_string();
    let job_id = structured["job_id"].as_str().unwrap().to_string();
    let target_relative_path = structured["target_relative_path"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(target_relative_path.starts_with("shiori-export-"));
    assert_eq!(
        structured["processor"],
        json!({"id": "shiori-export-frames", "version": "1"})
    );
    assert_eq!(structured["items"][0]["output_count"], json!(7));
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("phase=queued "), "{text}");
    assert!(text.contains(&format!("job_id={job_id}")), "{text}");
    assert!(
        text.contains(&format!("delivery_id={delivery_id}")),
        "{text}"
    );
    assert!(text.contains("processor=shiori-export-frames@1"), "{text}");
    assert!(text.contains("use get_job"), "{text}");
    assert!(!text.contains(&out_str), "{text}");
    assert!(!result.to_string().contains(&out_str));

    // Same idempotency key and params replays the same job/delivery.
    let replay = client.tools_call("export_assets", args);
    let replay_result = tool_ok(&replay).clone();
    assert_eq!(replay_result["structuredContent"]["job_id"], json!(job_id));
    assert_eq!(
        replay_result["structuredContent"]["delivery_id"],
        json!(delivery_id)
    );

    let job_response = wait_mcp_job(&mut client, &job_id);
    let job_result = &job_response["structuredContent"];
    assert_eq!(job_result["kind"], json!("export_assets"));
    assert_eq!(job_result["status"], json!("succeeded"));
    let export_result = &job_result["result"]["export_assets"];
    assert_eq!(export_result["delivery_id"], json!(delivery_id));
    assert_eq!(export_result["aborted"], json!(false));
    assert_eq!(export_result["success_count"], json!(1));
    assert_eq!(export_result["items"][0]["output_count"], json!(7));
    assert_eq!(export_result["manifest_sha256"].as_str().unwrap().len(), 64);
    let job_text = job_response["content"][0]["text"].as_str().unwrap();
    assert!(job_text.contains("result: export_assets"), "{job_text}");
    assert!(job_text.contains("aborted=false"), "{job_text}");
    assert!(job_text.contains("output_count=7"), "{job_text}");
    assert!(!job_text.contains(&out_str), "{job_text}");

    let target = out_dir.join(&target_relative_path);
    assert!(target.join("manifest.json").is_file());

    // Source-files mode and target_exists Core error passthrough.
    let source_args = json!({
        "relative_dir": "mcp-source",
        "spec": { "mode": "source_files" },
        "items": [{ "asset_id": fixture.a.asset_id }]
    });
    let source_response = client.tools_call("export_assets", source_args.clone());
    let source_result = tool_ok(&source_response).clone();
    let source_job = source_result["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        source_result["structuredContent"]["items"][0]["output_count"],
        json!(1)
    );
    let _ = wait_mcp_job(&mut client, &source_job);
    let conflict = client.tools_call("export_assets", source_args);
    let error = assert_tool_error(&conflict, ErrorCode::Conflict);
    assert_eq!(error["details"]["reason"], json!("target_exists"));

    // Unregistered root, ungranted root and multi-root selection errors.
    let unknown = client.tools_call(
        "export_assets",
        json!({
            "root_id": "018f4c2a-0000-7000-8000-00000000dead".to_string(),
            "items": [{"asset_id": fixture.a.asset_id}]
        }),
    );
    let error = assert_tool_error(&unknown, ErrorCode::OutOfScope);
    assert_eq!(
        error["details"]["reason"],
        json!("output_root_not_authorized")
    );
    let ungranted = client.tools_call(
        "export_assets",
        json!({
            "root_id": second_root.root_id,
            "items": [{"asset_id": fixture.a.asset_id}]
        }),
    );
    let error = assert_tool_error(&ungranted, ErrorCode::OutOfScope);
    assert_eq!(error["details"]["reason"], json!("output_root_not_granted"));

    let read_only = issue_session(
        &mut fixture.admin,
        "mcp-export-ro",
        CapabilityTier::ReadOnly,
    );
    let mut ro_client = McpClient::start(&fixture.runtime, &read_only.token);
    ro_client.initialize_and_notify();
    let hidden = ro_client.tools_call(
        "export_assets",
        json!({"items": [{"asset_id": fixture.a.asset_id}]}),
    );
    let error = assert_tool_error(&hidden, ErrorCode::CapabilityRequired);
    assert_eq!(
        error["details"]["required_tier"],
        json!("full_content_write")
    );
    assert_eq!(error["details"]["present_tier"], json!("read_only"));
    assert_eq!(error["details"]["method"], json!("assets.export"));

    // Revoked sessions fail before schema validation for mapped tools.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .unwrap();
    let revoked = client.tools_call("export_assets", json!({ "bogus": true }));
    let error = assert_tool_error(&revoked, ErrorCode::Unauthenticated);
    assert_eq!(error["message"], json!("session revoked"));
    assert_eq!(error["details"]["reason"], json!("session_revoked"));

    // get_job renders save_as results too.
    let save_as = fixture
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: fixture.a.asset_id.clone(),
                version_id: None,
                selection: None,
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .unwrap();
    let save_job = wait_job(&mut fixture.admin, &save_as.job_id);
    assert_eq!(save_job.status, JobStatus::Succeeded);
    let save_response = ro_client.tools_call("get_job", json!({ "job_id": save_as.job_id }));
    let save_result = tool_ok(&save_response);
    assert_eq!(save_result["structuredContent"]["kind"], json!("save_as"));
    let save_text = save_result["content"][0]["text"].as_str().unwrap();
    assert!(
        save_text.contains("result: save_as asset_id="),
        "{save_text}"
    );
    assert!(save_text.contains("frame_count=7"), "{save_text}");

    drop(ro_client);
    drop(client);
    fixture.stop();
}
