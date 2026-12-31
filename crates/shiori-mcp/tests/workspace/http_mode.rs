use std::fs;

use serde_json::{Value, json};
use shiori_api::CapabilityTier;

use super::support::*;
use crate::common;

fn rpc_request(id: i64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn initialize_request() -> Value {
    rpc_request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "workspace-http", "version": "1.0.0" }
        }),
    )
}

#[test]
fn workspace_http_process_bearer_ready_file_and_stdio_parity() {
    let fixture = WorkspaceFixture::setup();
    let server = WorkspaceHttpServer::start(&fixture.hub_dir, WORKSPACE_ID, &[], &[]);
    let ready = &server.ready;
    assert_eq!(ready["transport"], json!("http"));
    assert_eq!(ready["host"], json!("127.0.0.1"));
    let token = ready["token"]
        .as_str()
        .expect("generated ready token")
        .to_string();
    assert!(!token.is_empty());
    assert_eq!(ready["port"], json!(server.addr.port()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&server.ready_path)
            .expect("ready metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "ready-file must be private");
    }

    // Missing/wrong bearer and a real Core session token are rejected.
    let missing = server.rpc(None, &rpc_request(1, "ping", json!({})));
    assert_eq!(missing.0, 401);
    assert_eq!(missing.1["error"]["code"], json!("unauthenticated"));
    assert_eq!(
        missing.1["error"]["details"]["reason"],
        json!("missing_token")
    );
    let wrong = server.rpc(Some("wrong-token"), &rpc_request(1, "ping", json!({})));
    assert_eq!(wrong.0, 401);
    assert_eq!(
        wrong.1["error"]["details"]["reason"],
        json!("invalid_token")
    );
    let mut admin =
        shiori_api::ApiClient::connect_admin(&fixture.a.ws.runtime).expect("admin connect");
    let core_session =
        common::issue_session(&mut admin, "http-core-token", CapabilityTier::ReadOnly);
    let rejected_core = server.rpc(
        Some(&core_session.token),
        &rpc_request(1, "ping", json!({})),
    );
    assert_eq!(
        rejected_core.0, 401,
        "Core session token must not authenticate HTTP"
    );
    assert_eq!(
        rejected_core.1["error"]["details"]["reason"],
        json!("invalid_token")
    );

    let (status, init) = server.rpc(Some(&token), &initialize_request());
    assert_eq!(status, 200, "{init}");
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    let instructions = init["result"]["instructions"]
        .as_str()
        .expect("instructions");
    assert!(instructions.contains("workspace") && instructions.contains("read-only"));
    let (status, listed) = server.rpc(Some(&token), &rpc_request(2, "tools/list", json!({})));
    assert_eq!(status, 200);
    assert!(listed.get("error").is_none(), "tools/list failed: {listed}");
    let http_names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        http_names,
        vec![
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
        ]
    );
    let (status, call) = server.rpc(
        Some(&token),
        &rpc_request(
            3,
            "tools/call",
            json!({ "name": "search_assets", "arguments": { "query": "Hero", "library": "core-b" } }),
        ),
    );
    assert_eq!(status, 200);
    assert_eq!(call["result"]["isError"], json!(false), "{call}");
    assert_eq!(
        call["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );
    let (status, write_rejected) = server.rpc(
        Some(&token),
        &rpc_request(
            4,
            "tools/call",
            json!({ "name": "update_metadata", "arguments": {} }),
        ),
    );
    assert_eq!(status, 200);
    assert_eq!(write_rejected["result"]["isError"], json!(true));
    assert_eq!(
        write_rejected["result"]["structuredContent"]["error"]["details"]["reason"],
        json!("workspace_read_only")
    );

    // Same tools/list and tool result over stdio.
    let mut stdio = fixture.start_mcp();
    let stdio_init = stdio.initialize_and_notify();
    assert!(stdio_init.get("error").is_none());
    let stdio_listed = stdio.request("tools/list", json!({}));
    assert_eq!(stdio_listed["result"]["tools"], listed["result"]["tools"]);
    let stdio_call = stdio.tools_call(
        "search_assets",
        json!({ "query": "Hero", "library": "core-b" }),
    );
    assert_eq!(
        stdio_call["result"]["structuredContent"],
        call["result"]["structuredContent"]
    );
    assert_eq!(tool_text(&stdio_call), tool_text(&call));
    stdio.close_and_wait();

    let stderr = server.stderr();
    assert!(!stderr.contains(&token), "ready token leaked to stderr");
    assert!(
        !stderr.contains(&core_session.token),
        "core token leaked to stderr"
    );
    for secret in [
        fixture.a.runtime_dir(),
        fixture.b.runtime_dir(),
        fixture.a.library_dir(),
        fixture.b.library_dir(),
        fixture.hub_dir.to_string_lossy().into_owned(),
    ] {
        assert!(!stderr.contains(&secret), "path leaked to stderr: {secret}");
    }
    let ready_bytes = fs::read(&server.ready_path).expect("ready bytes");
    let ready_text = String::from_utf8(ready_bytes).expect("utf8");
    for secret in [
        fixture.a.runtime_dir(),
        fixture.b.runtime_dir(),
        fixture.a.library_dir(),
        fixture.b.library_dir(),
        fixture.hub_dir.to_string_lossy().into_owned(),
        core_session.token.clone(),
    ] {
        assert!(
            !ready_text.contains(&secret),
            "secret leaked to ready-file: {secret}"
        );
    }
    drop(server);
    drop(fixture);
}

#[test]
fn workspace_http_explicit_token_is_not_written_to_ready_file() {
    let fixture = WorkspaceFixture::setup();
    let explicit = "explicit-workspace-http-token";
    let server = WorkspaceHttpServer::start(
        &fixture.hub_dir,
        WORKSPACE_ID,
        &[],
        &[("SHIORI_MCP_HTTP_TOKEN", explicit)],
    );
    assert!(
        server.ready.get("token").is_none(),
        "explicit mode ready-file must omit token: {}",
        server.ready
    );
    let ready_text = fs::read_to_string(&server.ready_path).expect("ready text");
    assert!(!ready_text.contains(explicit));
    let (status, ping) = server.rpc(Some(explicit), &rpc_request(1, "ping", json!({})));
    assert_eq!(status, 200);
    assert_eq!(ping["result"], json!({}));
    let (status, init) = server.rpc(Some(explicit), &initialize_request());
    assert_eq!(status, 200);
    assert!(init.get("error").is_none());
    let (status, call) = server.rpc(
        Some(explicit),
        &rpc_request(
            2,
            "tools/call",
            json!({ "name": "get_capabilities", "arguments": {} }),
        ),
    );
    assert_eq!(status, 200);
    assert_eq!(call["result"]["isError"], json!(false), "{call}");
    assert_eq!(
        call["result"]["structuredContent"]["mode"],
        json!("workspace")
    );
    let stderr = server.stderr();
    assert!(
        !stderr.contains(explicit),
        "explicit token leaked to stderr"
    );
    assert!(!stderr.contains(&fixture.hub_dir.to_string_lossy().into_owned()));
    drop(server);
    drop(fixture);
}
