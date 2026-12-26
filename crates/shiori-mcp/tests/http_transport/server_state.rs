use super::support::*;
use super::*;

#[test]
fn http_shared_server_state_restart_and_concurrent_requests() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "state-http", CapabilityTier::ReadOnly);
    let token = session.token.clone();

    let init_request = |id: u64| {
        rpc_request(
            json!(id),
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": { "listChanged": true } },
                "clientInfo": { "name": "state", "version": "1" }
            }),
        )
    };

    // One initialize establishes shared state for subsequent HTTP requests.
    let ready1 = fixture._tmp.path().join("state1-ready.json");
    let stdout1 = fixture._tmp.path().join("state1.stdout");
    let stderr1 = fixture._tmp.path().join("state1.stderr");
    let server1 = HttpServer::start(
        &fixture.runtime,
        &token,
        &[],
        "127.0.0.1:0",
        &ready1,
        &stdout1,
        &stderr1,
    );
    let addr1 = server1.addr;
    assert_eq!(
        http_rpc_at(addr1, &token, &init_request(1))["result"]["protocolVersion"],
        json!("2025-06-18")
    );
    let first_list = http_rpc_at(
        addr1,
        &token,
        &rpc_request(json!(2), "tools/list", json!({})),
    );
    assert_eq!(first_list["result"]["tools"].as_array().unwrap().len(), 13);
    let called = http_tool_at(addr1, &token, "list_facets", json!({}));
    assert_eq!(assert_success_tool(&called)["isError"], json!(false));

    // Concurrent requests are serialized through the single Server instance.
    let mut threads = Vec::new();
    for index in 0..8u64 {
        let addr = addr1;
        let token = token.clone();
        let asset_id = fixture.a.asset_id.clone();
        threads.push(thread::spawn(move || {
            let body = if index % 2 == 0 {
                rpc_request(json!(1000 + index), "ping", json!({}))
            } else {
                rpc_request(
                    json!(1000 + index),
                    "tools/call",
                    json!({
                        "name": "get_assets",
                        "arguments": { "items": [{ "asset_id": asset_id }] }
                    }),
                )
            };
            let response = http_rpc_at(addr, &token, &body);
            (index, response)
        }));
    }
    for handle in threads {
        let (index, response) = handle.join().expect("join concurrent request");
        assert_eq!(response["id"], json!(1000 + index));
        if index % 2 == 0 {
            assert_eq!(response["result"], json!({}));
        } else {
            assert_eq!(response["result"]["isError"], json!(false));
            assert_eq!(
                response["result"]["structuredContent"]["items"][0]["asset_id"],
                json!(fixture.a.asset_id)
            );
        }
    }
    let status = server1.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    // A restarted server resets in-process state and works after initialize.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set tier before restart");
    let ready2 = fixture._tmp.path().join("state2-ready.json");
    let stdout2 = fixture._tmp.path().join("state2.stdout");
    let stderr2 = fixture._tmp.path().join("state2.stderr");
    let server2 = HttpServer::start(
        &fixture.runtime,
        &token,
        &[],
        "127.0.0.1:0",
        &ready2,
        &stdout2,
        &stderr2,
    );
    let addr2 = server2.addr;
    assert_eq!(
        http_rpc_at(addr2, &token, &init_request(1))["result"]["protocolVersion"],
        json!("2025-06-18")
    );
    let restarted = http_raw_rpc_at(
        addr2,
        &token,
        &rpc_request(json!(2), "tools/list", json!({})),
    );
    assert_eq!(restarted.status, 200);
    assert_eq!(restarted.header("content-type"), Some("application/json"));
    let restarted_value = restarted.json();
    assert_eq!(
        restarted_value["result"]["tools"].as_array().unwrap().len(),
        15
    );
    let status = server2.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}
