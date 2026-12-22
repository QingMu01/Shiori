mod common;

use std::fs;
use std::path::Path;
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
    let out_str = fs::canonicalize(&out_dir)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let second_dir = fixture._tmp.path().join("mcp-out-2");
    fs::create_dir_all(&second_dir).unwrap();
    let second_str = second_dir.to_string_lossy().into_owned();
    // Export is a read-only delivery capability.
    let session = issue_session(&mut fixture.admin, "mcp-export", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    let init = client.initialize();
    assert!(init["error"].is_null(), "initialize: {init}");
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("export_assets"));
    assert!(instructions.contains("read-only delivery tool"));
    assert!(instructions.contains("absolute destination"));
    client.write_value(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));

    // Schema validation errors happen in the adapter without touching Core.
    let missing = client.tools_call("export_assets", json!({}));
    let error = assert_tool_error(&missing, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("target_dir"));
    assert_eq!(error["details"]["reason"], json!("missing_field"));
    let extra = client.tools_call(
        "export_assets",
        json!({
            "target_dir": out_str,
            "items": [{"asset_id": fixture.a.asset_id}],
            "extra": true
        }),
    );
    let error = assert_tool_error(&extra, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("extra"));
    assert_eq!(error["details"]["reason"], json!("unknown_field"));
    let empty = client.tools_call(
        "export_assets",
        json!({ "target_dir": out_str, "items": [] }),
    );
    let error = assert_tool_error(&empty, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("items"));
    let bad_format = client.tools_call(
        "export_assets",
        json!({
            "target_dir": out_str,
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
            "target_dir": out_str,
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
            "target_dir": out_str,
            "idempotency_key": "bad key!",
            "items": [{"asset_id": fixture.a.asset_id}]
        }),
    );
    let error = assert_tool_error(&bad_key, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("idempotency_key"));

    // A read-only session can export directly to a new subdirectory.
    let args = json!({
        "target_dir": out_str,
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
    let delivery_id = structured["delivery_id"].as_str().unwrap().to_string();
    let job_id = structured["job_id"].as_str().unwrap().to_string();
    let target_path = structured["target_path"].as_str().unwrap().to_string();
    assert!(Path::new(&target_path).starts_with(Path::new(&out_str)));
    let target_name = Path::new(&target_path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap();
    assert!(target_name.starts_with("shiori-export-"));
    assert_eq!(
        structured["processor"],
        json!({"id": "shiori-export-frames", "version": "1"})
    );
    assert_eq!(structured["items"][0]["output_count"], json!(7));
    assert!(structured.get("root_id").is_none());
    assert!(structured.get("target_relative_path").is_none());
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("phase=queued "), "{text}");
    assert!(text.contains(&format!("job_id={job_id}")), "{text}");
    assert!(
        text.contains(&format!("delivery_id={delivery_id}")),
        "{text}"
    );
    assert!(
        text.contains(&format!("target_path={target_path}")),
        "{text}"
    );
    assert!(text.contains("processor=shiori-export-frames@1"), "{text}");
    assert!(text.contains("use get_job"), "{text}");

    // Same idempotency key and params replays the same job/delivery.
    let replay = client.tools_call("export_assets", args);
    let replay_result = tool_ok(&replay).clone();
    assert_eq!(replay_result["structuredContent"]["job_id"], json!(job_id));
    assert_eq!(
        replay_result["structuredContent"]["delivery_id"],
        json!(delivery_id)
    );
    assert_eq!(
        replay_result["structuredContent"]["target_path"],
        json!(target_path)
    );

    let job_response = wait_mcp_job(&mut client, &job_id);
    let job_result = &job_response["structuredContent"];
    assert_eq!(job_result["kind"], json!("export_assets"));
    assert_eq!(job_result["status"], json!("succeeded"));
    let export_result = &job_result["result"]["export_assets"];
    assert_eq!(export_result["delivery_id"], json!(delivery_id));
    assert_eq!(export_result["target_path"], json!(target_path));
    assert_eq!(export_result["aborted"], json!(false));
    assert_eq!(export_result["success_count"], json!(1));
    assert_eq!(export_result["items"][0]["output_count"], json!(7));
    assert_eq!(export_result["manifest_sha256"].as_str().unwrap().len(), 64);
    let job_text = job_response["content"][0]["text"].as_str().unwrap();
    assert!(job_text.contains("result: export_assets"), "{job_text}");
    assert!(job_text.contains("aborted=false"), "{job_text}");
    assert!(job_text.contains("output_count=7"), "{job_text}");

    let target = Path::new(&target_path);
    assert!(target.join("manifest.json").is_file());

    // Source-files mode and target_exists Core error passthrough.
    let source_args = json!({
        "target_dir": out_str,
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

    // Direct target validation rejects protected/relative/non-directory targets.
    let protected = client.tools_call(
        "export_assets",
        json!({
            "target_dir": fixture.library.to_string_lossy(),
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
    );
    let error = assert_tool_error(&protected, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("target_dir"));
    assert_eq!(error["details"]["reason"], json!("path_not_allowed"));
    let relative = client.tools_call(
        "export_assets",
        json!({
            "target_dir": "relative/out",
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
    );
    let error = assert_tool_error(&relative, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("target_dir"));
    assert_eq!(error["details"]["reason"], json!("not_absolute_or_missing"));
    let not_dir = second_dir.join("a-file");
    fs::write(&not_dir, b"x").unwrap();
    let error_response = client.tools_call(
        "export_assets",
        json!({
            "target_dir": not_dir.to_string_lossy(),
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
    );
    let error = assert_tool_error(&error_response, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("target_dir"));
    assert_eq!(error["details"]["reason"], json!("not_directory"));

    // Another read-only session can export to a different target directory.
    let read_only = issue_session(
        &mut fixture.admin,
        "mcp-export-ro",
        CapabilityTier::ReadOnly,
    );
    let mut ro_client = McpClient::start(&fixture.runtime, &read_only.token);
    ro_client.initialize_and_notify();
    let ro_export = ro_client.tools_call(
        "export_assets",
        json!({
            "target_dir": second_str,
            "relative_dir": "readonly-export",
            "spec": {"mode": "source_files"},
            "items": [{"asset_id": fixture.a.asset_id}]
        }),
    );
    let ro_result = tool_ok(&ro_export).clone();
    assert_eq!(
        ro_result["structuredContent"]["items"][0]["output_count"],
        json!(1)
    );
    let ro_job = ro_result["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = wait_mcp_job(&mut ro_client, &ro_job);
    assert!(
        second_dir
            .join("readonly-export")
            .join("manifest.json")
            .is_file()
    );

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
