use super::support::*;
use super::*;

#[test]
fn http_and_stdio_21_tool_matrix_permissions_idempotency_revocation() {
    let mut fixture = Fixture::setup();
    let out_dir = fixture._tmp.path().join("matrix-out");
    fs::create_dir_all(&out_dir).expect("create output dir");
    let out_dir_text = out_dir.to_string_lossy().into_owned();
    let ro = issue_session(&mut fixture.admin, "matrix-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(
        &mut fixture.admin,
        "matrix-mw",
        CapabilityTier::MetadataWrite,
    );
    let fw = issue_session_with_quota(
        &mut fixture.admin,
        "matrix-fw",
        CapabilityTier::FullContentWrite,
        None,
    );
    let revision_a = asset_revision(&mut fixture.admin, &fixture.a.asset_id);
    let revision_d = asset_revision(&mut fixture.admin, &fixture.d.asset_id);
    let visual_stub = VisualStub::start();
    configure_visual_provider(&mut fixture.admin, &visual_stub.endpoint);
    let analyzed = analyze_visual(
        &mut fixture.admin,
        &[
            fixture.a.asset_id.clone(),
            fixture.b.asset_id.clone(),
            fixture.c.asset_id.clone(),
            fixture.d.asset_id.clone(),
        ],
    );
    assert_eq!(
        analyzed.status,
        shiori_api::JobStatus::Succeeded,
        "{analyzed:?}"
    );

    for (label, session, tier) in [
        ("ro", &ro, CapabilityTier::ReadOnly),
        ("mw", &mw, CapabilityTier::MetadataWrite),
        ("fw", &fw, CapabilityTier::FullContentWrite),
    ] {
        run_matrix_tier(
            &mut fixture,
            session,
            label,
            tier,
            &out_dir_text,
            revision_a,
            revision_d,
        );
    }

    fixture.stop();
}

#[test]
fn http_tools_call_and_resources_read_accept_meta() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "params-meta-http",
        CapabilityTier::ReadOnly,
    );
    let ready = fixture._tmp.path().join("params-meta-ready.json");
    let stdout = fixture._tmp.path().join("params-meta.stdout");
    let stderr = fixture._tmp.path().join("params-meta.stderr");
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
    let init = rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "params-meta-http", "version": "1" }
        }),
    );
    let init_response = http_rpc_at(addr, &token, &init);
    assert!(
        init_response.get("error").is_none() || init_response["error"].is_null(),
        "initialize failed: {init_response}"
    );

    // tools/call accepts RequestParams `_meta` with and without arguments.
    let with_arguments = rpc_request(
        json!(2),
        "tools/call",
        json!({
            "name": "search_assets",
            "arguments": { "query": "向上爆发" },
            "_meta": { "progressToken": "http-p1" }
        }),
    );
    let search = assert_success_tool(&http_rpc_at(addr, &token, &with_arguments));
    assert!(
        !search["structuredContent"]["items"]
            .as_array()
            .expect("items")
            .is_empty()
    );
    let without_arguments = rpc_request(
        json!(3),
        "tools/call",
        json!({
            "name": "get_capabilities",
            "_meta": { "progressToken": "http-p2" }
        }),
    );
    assert_success_tool(&http_rpc_at(addr, &token, &without_arguments));

    // resources/read accepts `_meta` and reads the resource.
    let content_uri = format!(
        "shiori://content/{}/{}/primary",
        fixture.a.asset_id, fixture.a.version_id
    );
    let read = rpc_request(
        json!(4),
        "resources/read",
        json!({
            "uri": content_uri,
            "_meta": { "progressToken": "http-p3" }
        }),
    );
    let read_response = http_rpc_at(addr, &token, &read);
    assert!(
        read_response.get("error").is_none() || read_response["error"].is_null(),
        "resources/read failed: {read_response}"
    );
    assert_eq!(
        read_response["result"]["contents"][0]["mimeType"],
        json!("image/png")
    );

    // Unknown params keys remain Invalid params; argument validation is unchanged.
    let unknown_call = rpc_request(
        json!(5),
        "tools/call",
        json!({ "name": "get_capabilities", "arguments": {}, "extra": true }),
    );
    assert_eq!(
        http_rpc_at(addr, &token, &unknown_call)["error"]["code"],
        json!(-32602)
    );
    let unknown_read = rpc_request(
        json!(6),
        "resources/read",
        json!({
            "uri": content_uri,
            "_meta": { "progressToken": "http-p4" },
            "extra": true
        }),
    );
    assert_eq!(
        http_rpc_at(addr, &token, &unknown_read)["error"]["code"],
        json!(-32602)
    );
    let invalid_arguments = rpc_request(
        json!(7),
        "tools/call",
        json!({
            "name": "get_capabilities",
            "arguments": { "bogus": true },
            "_meta": { "progressToken": "http-p5" }
        }),
    );
    let error = assert_tool_error_response(&http_rpc_at(addr, &token, &invalid_arguments));
    assert_eq!(error["code"], json!("invalid_request"));
    assert_eq!(error["details"]["reason"], json!("unknown_field"));

    let _ = server.shutdown();
    fixture.stop();
}

struct MatrixCall<'a> {
    fixture: &'a Fixture,
    stdio: &'a mut McpClient,
    addr: SocketAddr,
    token: &'a str,
    label: &'a str,
    expected_tools: &'a [&'static str],
    revision_a: u64,
    out_dir_text: &'a str,
    cancel_job_id: &'a str,
}

fn run_matrix_tier(
    fixture: &mut Fixture,
    session: &IssueSessionResult,
    label: &str,
    tier: CapabilityTier,
    out_dir_text: &str,
    revision_a: u64,
    revision_d: u64,
) {
    let expected_tools = visible_tools_for(tier);
    let cancel_job_id = match label {
        "ro" => "018f4c2a-0000-7000-8000-0000000000b1",
        "mw" => "018f4c2a-0000-7000-8000-0000000000b2",
        _ => "018f4c2a-0000-7000-8000-0000000000b3",
    };
    insert_job_row(
        &fixture.library,
        cancel_job_id,
        "export_assets",
        "succeeded",
        "session",
        Some(&session.session.session_id),
        false,
        json!({}),
        None,
        &[],
    );
    let ready = fixture
        ._tmp
        .path()
        .join(format!("matrix-{label}-ready.json"));
    let stdout = fixture._tmp.path().join(format!("matrix-{label}.stdout"));
    let stderr = fixture._tmp.path().join(format!("matrix-{label}.stderr"));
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

    assert_matrix_init_and_list(&mut stdio, addr, &token, label, tier, &expected_tools);

    let export_job_id = {
        let mut ctx = MatrixCall {
            fixture,
            stdio: &mut stdio,
            addr,
            token: &token,
            label,
            expected_tools: &expected_tools,
            revision_a,
            out_dir_text,
            cancel_job_id,
        };
        run_matrix_tool_calls(&mut ctx)
    };
    assert_matrix_unknown_tool(&mut stdio, addr, &token);

    if label == "fw" {
        assert_matrix_fw_followups(fixture, &mut stdio, addr, &token, export_job_id, revision_d);
        assert_matrix_revoked_session(
            fixture,
            &mut stdio,
            addr,
            &token,
            &session.session.session_id,
        );
    }

    drop(stdio);
    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
}

fn assert_matrix_init_and_list(
    stdio: &mut McpClient,
    addr: SocketAddr,
    token: &str,
    label: &str,
    tier: CapabilityTier,
    expected_tools: &[&str],
) {
    let init_params = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": { "name": "matrix", "version": "1.0.0" }
    });
    let stdio_init = stdio.request_value(rpc_request(json!(1), "initialize", init_params.clone()));
    let http_init = http_rpc_at(
        addr,
        token,
        &rpc_request(json!(1), "initialize", init_params),
    );
    assert_eq!(stdio_init, http_init, "initialize mismatch for {label}");
    assert!(
        http_init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("export_assets")
    );
    stdio.write_value(&rpc_notification("notifications/initialized"));
    let notify = http_raw_rpc_at(addr, token, &rpc_notification("notifications/initialized"));
    assert_eq!(notify.status, 202);

    let stdio_list = stdio.request_value(rpc_request(json!(2), "tools/list", json!({})));
    let http_list = http_rpc_at(addr, token, &rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(stdio_list, http_list, "tools/list mismatch for {label}");
    let tools = http_list["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert_eq!(names, expected_tools, "tool visibility for {label}");
    assert_eq!(
        names.len(),
        match tier {
            CapabilityTier::ReadOnly => 13,
            CapabilityTier::MetadataWrite => 15,
            CapabilityTier::FullContentWrite => 21,
        }
    );
}

fn run_matrix_tool_calls(ctx: &mut MatrixCall<'_>) -> Option<String> {
    let mut export_job_id: Option<String> = None;
    let matrix_relative = format!("matrix-{}", ctx.label);
    for tool in ALL_TOOLS {
        let arguments = matrix_tool_args(
            tool,
            ctx.fixture,
            ctx.revision_a,
            ctx.out_dir_text,
            &matrix_relative,
            ctx.cancel_job_id,
        );
        let body = rpc_request(
            json!(100),
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        let stdio_response = ctx.stdio.request_value(body.clone());
        let http_response = http_rpc_at(ctx.addr, ctx.token, &body);
        let visible = ctx.expected_tools.contains(&tool);
        if visible {
            let stdio_result = assert_success_tool(&stdio_response);
            let http_result = assert_success_tool(&http_response);
            if tool == "search_assets" {
                assert_eq!(
                    normalize_search_result(stdio_result.clone()),
                    normalize_search_result(http_result.clone()),
                    "visible tool {tool} mismatch for {}",
                    ctx.label
                );
            } else if tool == "delete_assets" {
                assert_eq!(stdio_result["structuredContent"]["dry_run"], json!(true));
                assert_eq!(http_result["structuredContent"]["dry_run"], json!(true));
                assert_eq!(
                    stdio_result["structuredContent"]["status"],
                    http_result["structuredContent"]["status"]
                );
                assert_eq!(
                    stdio_result["structuredContent"]["items"][0]["status"],
                    json!("would_trash")
                );
                assert_eq!(
                    http_result["structuredContent"]["items"][0]["status"],
                    json!("would_trash")
                );
                assert_eq!(
                    stdio_result["structuredContent"]["success_count"],
                    http_result["structuredContent"]["success_count"]
                );
                let stdio_text = stdio_result["content"][0]["text"].as_str().unwrap();
                let http_text = http_result["content"][0]["text"].as_str().unwrap();
                assert!(stdio_text.starts_with("dry_run=true status=succeeded"));
                assert!(http_text.starts_with("dry_run=true status=succeeded"));
            } else {
                assert_eq!(
                    stdio_result, http_result,
                    "visible tool {tool} mismatch for {}",
                    ctx.label
                );
            }
            if tool == "export_assets" {
                export_job_id = http_result["structuredContent"]["job_id"]
                    .as_str()
                    .map(str::to_string);
            }
        } else {
            let stdio_error = assert_tool_error_response(&stdio_response);
            let http_error = assert_tool_error_response(&http_response);
            assert_eq!(
                stdio_error["code"],
                json!("capability_required"),
                "hidden tool {tool} on {}: {stdio_error}",
                ctx.label
            );
            assert_eq!(http_error["code"], json!("capability_required"));
            for key in ["required_tier", "present_tier", "method"] {
                assert_eq!(
                    stdio_error["details"][key], http_error["details"][key],
                    "hidden tool {tool} details {key} mismatch"
                );
            }
            assert_eq!(
                stdio_result_text(&stdio_response),
                stdio_result_text(&http_response)
            );
        }
    }
    export_job_id
}

fn assert_matrix_unknown_tool(stdio: &mut McpClient, addr: SocketAddr, token: &str) {
    // Unknown tool name is adapter-side and never reaches Core.
    let unknown_body = rpc_request(
        json!(101),
        "tools/call",
        json!({ "name": "not_a_tool", "arguments": { "bogus": true } }),
    );
    let stdio_unknown = stdio.request_value(unknown_body.clone());
    let http_unknown = http_rpc_at(addr, token, &unknown_body);
    let stdio_error = assert_tool_error_response(&stdio_unknown);
    let http_error = assert_tool_error_response(&http_unknown);
    assert_eq!(stdio_error, http_error);
    assert_eq!(stdio_error["code"], json!("invalid_request"));
    assert_eq!(stdio_error["details"]["reason"], json!("unknown_tool"));
    assert_eq!(stdio_error["details"]["tool"], json!("not_a_tool"));
}

fn assert_matrix_fw_followups(
    fixture: &mut Fixture,
    stdio: &mut McpClient,
    addr: SocketAddr,
    token: &str,
    export_job_id: Option<String>,
    revision_d: u64,
) {
    // Export completes and get_job summarizes it identically.
    let job_id = export_job_id.expect("export job id");
    let http_job = wait_http_job(addr, token, &job_id);
    assert_eq!(
        http_job["structuredContent"]["kind"],
        json!("export_assets")
    );
    assert_eq!(http_job["structuredContent"]["status"], json!("succeeded"));
    assert_eq!(
        http_job["structuredContent"]["result"]["export_assets"]["success_count"],
        json!(1)
    );
    let stdio_job = stdio.request_value(rpc_request(
        json!(102),
        "tools/call",
        json!({"name":"get_job","arguments":{"job_id":job_id}}),
    ));
    let stdio_job = assert_success_tool(&stdio_job);
    assert_eq!(stdio_job, http_job);

    // Per-item failure shapes are identical across transports.
    let missing_id = "018f4c2a-0000-7000-8000-000000000077";
    let get_body = rpc_request(
        json!(103),
        "tools/call",
        json!({"name":"get_assets","arguments":{"items":[
            {"asset_id": fixture.a.asset_id},
            {"asset_id": missing_id}
        ]}}),
    );
    let stdio_get = assert_success_tool(&stdio.request_value(get_body.clone()));
    let http_get = assert_success_tool(&http_rpc_at(addr, token, &get_body));
    assert_eq!(stdio_get, http_get);
    let missing_item = &http_get["structuredContent"]["items"][1];
    assert_eq!(missing_item["ok"], json!(false));
    assert_eq!(missing_item["error"]["code"], json!("not_found"));
    assert_eq!(
        missing_item["error"]["message"],
        json!("resource not found")
    );
    assert_eq!(missing_item["error"]["details"], json!({}));

    let move_body = rpc_request(
        json!(104),
        "tools/call",
        json!({"name":"move_assets","arguments":{"dry_run":true,"items":[
            {"asset_id": fixture.a.asset_id, "placement":{"path":"/per-item/a"}},
            {"asset_id": missing_id, "placement":{"path":"/per-item/missing"}}
        ]}}),
    );
    let stdio_move = assert_success_tool(&stdio.request_value(move_body.clone()));
    let http_move = assert_success_tool(&http_rpc_at(addr, token, &move_body));
    assert_eq!(stdio_move, http_move);
    assert_eq!(
        http_move["structuredContent"]["items"][1]["ok"],
        json!(false)
    );
    assert_eq!(
        http_move["structuredContent"]["items"][1]["error"]["code"],
        json!("not_found")
    );

    // Idempotent retry across transports returns the original result.
    let idem_body = rpc_request(
        json!(105),
        "tools/call",
        json!({
            "name": "update_metadata",
            "arguments": {
                "idempotency_key": "matrix-idem-1",
                "items": [{
                    "asset_id": fixture.d.asset_id,
                    "expected_metadata_revision": revision_d,
                    "mode": "merge",
                    "patch": { "notes": "跨传输幂等" }
                }]
            }
        }),
    );
    let stdio_write = assert_success_tool(&stdio.request_value(idem_body.clone()));
    let http_write = assert_success_tool(&http_rpc_at(addr, token, &idem_body));
    assert_eq!(stdio_write, http_write);
    assert_eq!(
        http_write["structuredContent"]["status"],
        json!("succeeded")
    );
    assert_eq!(
        asset_revision(&mut fixture.admin, &fixture.d.asset_id),
        revision_d + 1
    );

    // Idempotency key reuse with different parameters is a conflict.
    let conflict_body = rpc_request(
        json!(106),
        "tools/call",
        json!({
            "name": "update_metadata",
            "arguments": {
                "idempotency_key": "matrix-idem-1",
                "items": [{
                    "asset_id": fixture.d.asset_id,
                    "expected_metadata_revision": revision_d,
                    "mode": "merge",
                    "patch": { "notes": "不同参数" }
                }]
            }
        }),
    );
    let stdio_conflict = stdio.request_value(conflict_body.clone());
    let http_conflict = http_rpc_at(addr, token, &conflict_body);
    assert_eq!(stdio_conflict, http_conflict);
    let conflict_error = assert_tool_error_response(&http_conflict);
    assert_eq!(conflict_error["code"], json!("conflict"));
    assert_eq!(
        conflict_error["details"]["reason"],
        json!("idempotency_key_reused_with_different_params")
    );

    // Protected target paths fail identically across transports.
    let protected_body = rpc_request(
        json!(107),
        "tools/call",
        json!({
            "name": "export_assets",
            "arguments": {
                "target_dir": fixture.library.to_string_lossy(),
                "items": [{ "asset_id": fixture.a.asset_id }]
            }
        }),
    );
    let stdio_scope = stdio.request_value(protected_body.clone());
    let http_scope = http_rpc_at(addr, token, &protected_body);
    assert_eq!(stdio_scope, http_scope);
    let scope_error = assert_tool_error_response(&http_scope);
    assert_eq!(scope_error["code"], json!("invalid_request"));
    assert_eq!(scope_error["details"]["field"], json!("target_dir"));
    assert_eq!(scope_error["details"]["reason"], json!("path_not_allowed"));
}

fn assert_matrix_revoked_session(
    fixture: &mut Fixture,
    stdio: &mut McpClient,
    addr: SocketAddr,
    token: &str,
    session_id: &str,
) {
    // Revoked session: all mapped tools fail before schema validation,
    // unknown names remain unknown_tool, and RPC errors stay HTTP 200.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session_id.to_string(),
            },
            None,
        )
        .expect("revoke full session");
    for tool in ALL_TOOLS {
        let body = rpc_request(
            json!(201),
            "tools/call",
            json!({ "name": tool, "arguments": {} }),
        );
        let stdio_revoked = stdio.request_value(body.clone());
        let http_raw = http_raw_rpc_at(addr, token, &body);
        assert_eq!(http_raw.status, 200);
        assert_eq!(http_raw.header("content-type"), Some("application/json"));
        let http_revoked = http_raw.json();
        assert_eq!(stdio_revoked, http_revoked, "revoked tool {tool}");
        let error = assert_tool_error_response(&http_revoked);
        assert_eq!(error["code"], json!("unauthenticated"), "tool {tool}");
        assert_eq!(error["message"], json!("session revoked"));
        assert_eq!(error["details"]["reason"], json!("session_revoked"));
    }
    let unknown_revoked = rpc_request(
        json!(202),
        "tools/call",
        json!({ "name": "not_a_tool", "arguments": { "bogus": true } }),
    );
    let stdio_unknown = stdio.request_value(unknown_revoked.clone());
    let http_unknown = http_rpc_at(addr, token, &unknown_revoked);
    assert_eq!(stdio_unknown, http_unknown);
    let unknown_error = assert_tool_error_response(&http_unknown);
    assert_eq!(unknown_error["code"], json!("invalid_request"));
    assert_eq!(unknown_error["details"]["reason"], json!("unknown_tool"));

    let list_body = rpc_request(json!(203), "tools/list", json!({}));
    let stdio_list_revoked = stdio.request_value(list_body.clone());
    let http_list_raw = http_raw_rpc_at(addr, token, &list_body);
    assert_eq!(http_list_raw.status, 200);
    assert_eq!(
        http_list_raw.header("content-type"),
        Some("application/json")
    );
    let http_list_revoked = http_list_raw.json();
    assert_eq!(stdio_list_revoked, http_list_revoked);
    assert_eq!(http_list_revoked["error"]["code"], json!(-32000));
    assert_eq!(
        http_list_revoked["error"]["data"]["code"],
        json!("unauthenticated")
    );
    assert_eq!(
        http_list_revoked["error"]["data"]["details"]["reason"],
        json!("session_revoked")
    );
}
