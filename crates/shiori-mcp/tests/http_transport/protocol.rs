use super::support::*;
use super::*;

#[test]
fn http_jsonrpc_batch_errors_and_core_rate_limit_stay_200() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "jsonrpc-http", CapabilityTier::ReadOnly);
    let ready = fixture._tmp.path().join("rpc-ready.json");
    let stdout = fixture._tmp.path().join("rpc.stdout");
    let stderr = fixture._tmp.path().join("rpc.stderr");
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

    // 10. Invalid JSON/UTF-8 -> HTTP 400 with JSON-RPC -32700.
    for body in [b"{not json".to_vec(), vec![0xff, 0xfe, 0xfd], Vec::new()] {
        let request = raw_post_at(addr, &token, body);
        let response = send_raw(addr, &request);
        assert_eq!(response.status, 400);
        assert_eq!(response.header("content-type"), Some("application/json"));
        let value = response.json();
        assert!(value["id"].is_null());
        assert_eq!(value["jsonrpc"], json!("2.0"));
        assert_eq!(value["error"]["code"], json!(-32700));
    }

    // 11. Top-level shape, empty batches, oversized batches.
    for body in [
        json!("string").to_string(),
        json!(123).to_string(),
        json!(null).to_string(),
        json!(true).to_string(),
    ] {
        let response = send_raw(addr, &raw_post_at(addr, &token, body.into_bytes()));
        assert_eq!(response.status, 400);
        let value = response.json();
        assert!(value["id"].is_null());
        assert_eq!(value["error"]["code"], json!(-32600));
        assert!(value["error"].get("data").is_none());
    }
    let response = send_raw(addr, &raw_post_at(addr, &token, b"[]".to_vec()));
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["error"]["code"], json!(-32600));
    assert!(response.json()["error"].get("data").is_none());

    let too_many: Vec<Value> = (0..33)
        .map(|index| rpc_request(json!(index), "ping", json!({})))
        .collect();
    let response = send_raw(
        addr,
        &raw_post_at(addr, &token, serde_json::to_vec(&too_many).expect("json")),
    );
    assert_eq!(response.status, 400);
    let value = response.json();
    assert!(value["id"].is_null());
    assert_eq!(value["error"]["code"], json!(-32600));
    assert_eq!(value["error"]["data"]["reason"], json!("batch_too_large"));
    assert_eq!(value["error"]["data"]["max_batch"], json!(32));

    let exactly_thirty_two: Vec<Value> = (0..32)
        .map(|index| rpc_request(json!(index), "ping", json!({})))
        .collect();
    let request = raw_post_at(
        addr,
        &token,
        serde_json::to_vec(&exactly_thirty_two).expect("json"),
    );
    let response = send_raw(addr, &request);
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    let values = response.json();
    let items = values.as_array().expect("batch response array");
    assert_eq!(items.len(), 32);
    for (index, item) in items.iter().enumerate() {
        assert_eq!(item["id"], json!(index));
        assert_eq!(item["result"], json!({}));
    }

    // Single request, notifications and 202.
    let response = server.post(&rpc_request(json!("p1"), "ping", json!({})));
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    assert_eq!(response.json()["id"], json!("p1"));
    let response = server.post(&rpc_notification("notifications/initialized"));
    assert_eq!(response.status, 202);
    assert_eq!(response.header("content-length"), Some("0"));
    assert!(response.body.is_empty());
    let response = server.post(&json!([
        rpc_notification("notifications/initialized"),
        rpc_notification("ping")
    ]));
    assert_eq!(response.status, 202);
    assert_eq!(response.header("content-length"), Some("0"));
    assert!(response.body.is_empty());

    // initialize/ping/unknown-method/error responses match stdio.
    let mut stdio = McpClient::start(&fixture.runtime, &token);
    let init_body = |id: Value| {
        rpc_request(
            id,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0.0" }
            }),
        )
    };
    for request in [
        init_body(json!(41)),
        rpc_request(json!(42), "no/such/method", json!({})),
        rpc_request(json!(43), "tools/call", json!("bad-params")),
        json!({"jsonrpc":"1.0","id":44,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":45,"method":42}),
    ] {
        let stdio_response = stdio.request_value(request.clone());
        let http_response = server.rpc(&request);
        assert_eq!(http_response, stdio_response, "request {request}");
    }
    for version in ["2025-03-26", "2024-11-05", "1999-01-01"] {
        let http_response = server.rpc(&rpc_request(
            json!(46),
            "initialize",
            json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": { "name": "c", "version": "1" }
            }),
        ));
        let stdio_response = stdio.request_value(rpc_request(
            json!(46),
            "initialize",
            json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": { "name": "c", "version": "1" }
            }),
        ));
        assert_eq!(http_response, stdio_response);
    }

    // Batch ordering: responses only for id-bearing messages, invalid members
    // and invalid jsonrpc produce -32600 with null id at their positions.
    let batch = json!([
        rpc_request(json!(1), "ping", json!({})),
        rpc_notification("notifications/initialized"),
        "not-an-object",
        {"jsonrpc":"1.0","id":2,"method":"ping"},
        rpc_request(json!(3), "no/such", json!({})),
        rpc_request(json!(4), "tools/call", json!({"name":"unknown_tool","arguments":{}})),
        rpc_notification("ping")
    ]);
    let response = server.post(&batch);
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("application/json"));
    let values = response.json();
    let items = values.as_array().expect("array");
    assert_eq!(items.len(), 5);
    assert_eq!(items[0]["id"], json!(1));
    assert_eq!(items[0]["result"], json!({}));
    assert!(items[1]["id"].is_null());
    assert_eq!(items[1]["error"]["code"], json!(-32600));
    assert!(items[2]["id"].is_null());
    assert_eq!(items[2]["error"]["code"], json!(-32600));
    assert_eq!(items[3]["id"], json!(3));
    assert_eq!(items[3]["error"]["code"], json!(-32601));
    assert_eq!(items[4]["id"], json!(4));
    assert_eq!(items[4]["result"]["isError"], json!(true));
    let unknown = &items[4]["result"]["structuredContent"]["error"];
    assert_eq!(unknown["code"], json!("invalid_request"));
    assert_eq!(unknown["details"]["reason"], json!("unknown_tool"));
    assert_eq!(unknown["details"]["tool"], json!("unknown_tool"));

    // Tool/Core errors stay HTTP 200 JSON; not_found must not leak.
    let missing_id = "018f4c2a-0000-7000-8000-000000000099";
    for (request, tool_error) in [
        (
            rpc_request(
                json!(51),
                "tools/call",
                json!({"name":"get_assets","arguments":{"items":[{"asset_id": missing_id}]}}),
            ),
            false,
        ),
        (
            rpc_request(
                json!(52),
                "tools/call",
                json!({"name":"get_job","arguments":{"job_id":"job-missing"}}),
            ),
            true,
        ),
        (
            rpc_request(
                json!(53),
                "tools/call",
                json!({"name":"get_previews","arguments":{"asset_id":missing_id,"kind":"filmstrip"}}),
            ),
            true,
        ),
    ] {
        let http_response = server.rpc(&request);
        let stdio_response = stdio.request_value(request.clone());
        assert_eq!(http_response, stdio_response, "request {request}");
        let result = http_response["result"].clone();
        assert_eq!(result["isError"], json!(tool_error));
        let error = if tool_error {
            result["structuredContent"]["error"].clone()
        } else {
            result["structuredContent"]["items"][0]["error"].clone()
        };
        assert_eq!(error["code"], json!("not_found"), "error: {error}");
        assert_eq!(error["message"], json!("resource not found"));
        assert_eq!(error["details"], json!({}));
    }

    drop(stdio);

    // Session RPM quota exhaustion maps to HTTP 200 JSON-RPC and tool errors.
    let rpm_session = issue_session_with_quota(
        &mut fixture.admin,
        "quota-rpm",
        CapabilityTier::ReadOnly,
        Some(SessionQuota {
            max_requests_per_minute: Some(1),
            ..SessionQuota::default()
        }),
    );
    let rpm_ready = fixture._tmp.path().join("rpm-ready.json");
    let rpm_stdout = fixture._tmp.path().join("rpm.stdout");
    let rpm_stderr = fixture._tmp.path().join("rpm.stderr");
    let rpm_server = HttpServer::start(
        &fixture.runtime,
        &rpm_session.token,
        &[],
        "127.0.0.1:0",
        &rpm_ready,
        &rpm_stdout,
        &rpm_stderr,
    );
    let init = rpm_server.rpc(&rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "quota", "version": "1" }
        }),
    ));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    let listed = rpm_server.post(&rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(listed.status, 200);
    assert_eq!(listed.header("content-type"), Some("application/json"));
    let listed_value = listed.json();
    assert_eq!(listed_value["error"]["code"], json!(-32000));
    assert_eq!(listed_value["error"]["data"]["code"], json!("rate_limited"));
    assert_eq!(listed_value["error"]["data"]["retryable"], json!(true));
    assert_eq!(
        listed_value["error"]["data"]["details"]["limit"],
        json!("max_requests_per_minute")
    );
    assert!(
        listed_value["error"]["data"]["details"]["retry_after_ms"].is_number(),
        "retry_after_ms must be numeric"
    );
    let called = rpm_server.tool("search_assets", json!({}));
    let error = assert_tool_error_response(&called);
    assert_eq!(error["code"], json!("rate_limited"));
    assert_eq!(error["retryable"], json!(true));
    assert_eq!(error["details"]["limit"], json!("max_requests_per_minute"));
    assert!(error["details"]["retry_after_ms"].is_number());
    let status = rpm_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    // max_batch_size is enforced by Core for batch write tools.
    let batch_session = issue_session_with_quota(
        &mut fixture.admin,
        "quota-batch",
        CapabilityTier::MetadataWrite,
        Some(SessionQuota {
            max_batch_size: Some(1),
            ..SessionQuota::default()
        }),
    );
    let rev_a = asset_revision(&mut fixture.admin, &fixture.a.asset_id);
    let rev_b = asset_revision(&mut fixture.admin, &fixture.b.asset_id);
    let batch_ready = fixture._tmp.path().join("batch-ready.json");
    let batch_stdout = fixture._tmp.path().join("batch.stdout");
    let batch_stderr = fixture._tmp.path().join("batch.stderr");
    let batch_server = HttpServer::start(
        &fixture.runtime,
        &batch_session.token,
        &[],
        "127.0.0.1:0",
        &batch_ready,
        &batch_stdout,
        &batch_stderr,
    );
    let init = batch_server.rpc(&rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "quota-batch", "version": "1" }
        }),
    ));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    let rejected = batch_server.tool(
        "update_metadata",
        json!({
            "dry_run": true,
            "idempotency_key": "quota-batch-1",
            "items": [
                {"asset_id": fixture.a.asset_id, "expected_metadata_revision": rev_a, "patch": {"notes": "a"}},
                {"asset_id": fixture.b.asset_id, "expected_metadata_revision": rev_b, "patch": {"notes": "b"}}
            ]
        }),
    );
    let error = assert_tool_error_response(&rejected);
    assert_eq!(error["code"], json!("rate_limited"));
    assert_eq!(error["retryable"], json!(true));
    assert_eq!(error["details"]["limit"], json!("max_batch_size"));
    assert_eq!(error["details"]["retry_after_ms"], json!(0));
    let status = batch_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}

#[test]
fn http_sse_notifications_batch_order_and_accept_negotiation() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "sse-http", CapabilityTier::ReadOnly);
    let ready = fixture._tmp.path().join("sse-ready.json");
    let stdout = fixture._tmp.path().join("sse.stdout");
    let stderr = fixture._tmp.path().join("sse.stderr");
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
    let init_request = |id: u64| {
        rpc_request(
            json!(id),
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": { "listChanged": true } },
                "clientInfo": { "name": "sse-client", "version": "1.0.0" }
            }),
        )
    };

    let http_init = http_rpc_at(addr, &token, &init_request(1));
    assert_eq!(http_init["result"]["protocolVersion"], json!("2025-06-18"));
    assert_eq!(
        http_init["result"]["capabilities"]["tools"]["listChanged"],
        json!(true)
    );
    let response = http_raw_rpc_at(addr, &token, &rpc_notification("notifications/initialized"));
    assert_eq!(response.status, 202);

    // First list has no previous visible set, so no notification -> JSON.
    let first_list_response = http_raw_rpc_at(
        addr,
        &token,
        &rpc_request(json!(2), "tools/list", json!({})),
    );
    assert_eq!(first_list_response.status, 200);
    assert_eq!(
        first_list_response.header("content-type"),
        Some("application/json")
    );
    let first_list = first_list_response.json();
    assert_eq!(first_list["result"]["tools"].as_array().unwrap().len(), 13);

    // Tier change between tools/list calls -> notification before response, SSE.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set tier metadata");
    let mut changed_list_request = default_post_at(
        addr,
        &token,
        &rpc_request(json!(3), "tools/list", json!({})),
    );
    set_header(&mut changed_list_request, "Accept", "text/event-stream");
    let changed_list_response = send_raw(addr, &changed_list_request);
    let events = parse_sse(&changed_list_response);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["jsonrpc"], json!("2.0"));
    assert_eq!(
        events[0]["method"],
        json!("notifications/tools/list_changed")
    );
    assert_eq!(events[1]["id"], json!(3));
    assert_eq!(events[1]["result"]["tools"].as_array().unwrap().len(), 15);

    // Tier change observed during tools/call -> response before notification, SSE.
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session.session.session_id.clone(),
                tier: CapabilityTier::FullContentWrite,
            },
            None,
        )
        .expect("set tier full");
    let mut call_request = default_post_at(
        addr,
        &token,
        &rpc_request(
            json!(4),
            "tools/call",
            json!({ "name": "search_assets", "arguments": {} }),
        ),
    );
    set_header(&mut call_request, "Accept", "*/*");
    let call_response = send_raw(addr, &call_request);
    let events = parse_sse(&call_response);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["id"], json!(4));
    assert_eq!(events[0]["result"]["isError"], json!(false));
    assert_eq!(
        events[1]["method"],
        json!("notifications/tools/list_changed")
    );

    // No tier change now -> JSON response even with Accept: */*.
    let json_call = http_raw_rpc_at(
        addr,
        &token,
        &rpc_request(
            json!(5),
            "tools/call",
            json!({"name":"get_assets","arguments":{"items":[{"asset_id": fixture.a.asset_id}]}}),
        ),
    );
    assert_eq!(json_call.status, 200);
    assert_eq!(json_call.header("content-type"), Some("application/json"));
    assert_eq!(json_call.json()["result"]["isError"], json!(false));

    // The same notification sequence over stdio.
    let stdio_session = issue_session(&mut fixture.admin, "sse-stdio", CapabilityTier::ReadOnly);
    let mut stdio = McpClient::start(&fixture.runtime, &stdio_session.token);
    let stdio_init = stdio.request_value(init_request(1));
    assert_eq!(http_init, stdio_init);
    stdio.write_value(&rpc_notification("notifications/initialized"));
    let stdio_first = stdio.request_value(rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(first_list, stdio_first);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: stdio_session.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set stdio tier metadata");
    stdio.write_value(&rpc_request(json!(3), "tools/list", json!({})));
    let stdio_notification = stdio.read_message();
    let stdio_list = stdio.read_message();
    assert_eq!(
        stdio_notification["method"],
        json!("notifications/tools/list_changed")
    );
    assert_eq!(stdio_list["result"]["tools"].as_array().unwrap().len(), 15);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: stdio_session.session.session_id.clone(),
                tier: CapabilityTier::FullContentWrite,
            },
            None,
        )
        .expect("set stdio tier full");
    stdio.write_value(&rpc_request(
        json!(4),
        "tools/call",
        json!({"name":"search_assets","arguments":{}}),
    ));
    let stdio_call = stdio.read_message();
    let stdio_after = stdio.read_message();
    assert_eq!(stdio_call["id"], json!(4));
    assert_eq!(stdio_call["result"]["isError"], json!(false));
    assert_eq!(
        stdio_after["method"],
        json!("notifications/tools/list_changed")
    );
    drop(stdio);

    // Batch with a server notification streams every message in processing
    // order: response, notification, response, response.
    let batch_session = issue_session(&mut fixture.admin, "sse-batch", CapabilityTier::ReadOnly);
    let batch_ready = fixture._tmp.path().join("sse-batch-ready.json");
    let batch_stdout = fixture._tmp.path().join("sse-batch.stdout");
    let batch_stderr = fixture._tmp.path().join("sse-batch.stderr");
    let batch_server = HttpServer::start(
        &fixture.runtime,
        &batch_session.token,
        &[],
        "127.0.0.1:0",
        &batch_ready,
        &batch_stdout,
        &batch_stderr,
    );
    let batch_init = batch_server.rpc(&init_request(1));
    assert_eq!(batch_init["result"]["protocolVersion"], json!("2025-06-18"));
    let initial = batch_server.rpc(&rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(initial["result"]["tools"].as_array().unwrap().len(), 13);
    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: batch_session.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set batch tier");
    let mut batch_request = default_post_at(
        batch_server.addr,
        &batch_session.token,
        &json!([
            rpc_request(json!(10), "ping", json!({})),
            rpc_notification("notifications/initialized"),
            rpc_request(json!(11), "tools/list", json!({})),
            rpc_request(json!(12), "ping", json!({}))
        ]),
    );
    set_header(&mut batch_request, "Accept", "text/event-stream");
    let batch_response = send_raw(batch_server.addr, &batch_request);
    let events = parse_sse(&batch_response);
    assert_eq!(events.len(), 4, "events: {events:?}");
    assert_eq!(events[0]["id"], json!(10));
    assert_eq!(events[0]["result"], json!({}));
    assert!(events[1].get("id").is_none());
    assert_eq!(
        events[1]["method"],
        json!("notifications/tools/list_changed")
    );
    assert_eq!(events[2]["id"], json!(11));
    assert_eq!(events[2]["result"]["tools"].as_array().unwrap().len(), 15);
    assert_eq!(events[3]["id"], json!(12));
    assert_eq!(events[3]["result"], json!({}));
    let notifications_only = batch_server.post(&json!([
        rpc_notification("notifications/initialized"),
        rpc_notification("ping")
    ]));
    assert_eq!(notifications_only.status, 202);
    assert_eq!(notifications_only.header("content-length"), Some("0"));
    assert!(notifications_only.body.is_empty());
    let get_response = send_raw(
        batch_server.addr,
        &RawRequest {
            method: "GET".to_string(),
            target: "/mcp".to_string(),
            headers: vec![("Host".to_string(), host_header(batch_server.addr))],
            body: Vec::new(),
        },
    );
    assert_eq!(get_response.status, 405);
    assert_eq!(get_response.header("allow"), Some("POST"));
    let status = batch_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    // tools/list and tools/call with Accept: application/json are rejected
    // with 406 before any Core call, proven by exhausting the session quota.
    let quota_session = issue_session_with_quota(
        &mut fixture.admin,
        "accept-json-only",
        CapabilityTier::ReadOnly,
        Some(SessionQuota {
            max_requests_per_minute: Some(1),
            ..SessionQuota::default()
        }),
    );
    let quota_ready = fixture._tmp.path().join("accept-ready.json");
    let quota_stdout = fixture._tmp.path().join("accept.stdout");
    let quota_stderr = fixture._tmp.path().join("accept.stderr");
    let quota_server = HttpServer::start(
        &fixture.runtime,
        &quota_session.token,
        &[],
        "127.0.0.1:0",
        &quota_ready,
        &quota_stdout,
        &quota_stderr,
    );
    let init = quota_server.rpc(&rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "accept", "version": "1" }
        }),
    ));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    for accept in [
        "application/json",
        "application/json, text/event-stream;q=0",
        "application/json;q=1, */*;q=0",
    ] {
        for body in [
            rpc_request(json!(2), "tools/list", json!({})),
            rpc_request(
                json!(3),
                "tools/call",
                json!({"name":"search_assets","arguments":{}}),
            ),
            rpc_request(
                json!(4),
                "tools/call",
                json!({"name":"not_an_existing_tool","arguments":{}}),
            ),
        ] {
            let mut request = default_post_at(quota_server.addr, &quota_session.token, &body);
            set_header(&mut request, "Accept", accept);
            let response = send_raw(quota_server.addr, &request);
            let error = assert_api_error(&response, 406, "invalid_request", Some("not_acceptable"));
            assert_eq!(
                error["error"]["details"]["required_media_type"],
                json!("text/event-stream")
            );
        }
    }
    let status = quota_server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;

    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}
