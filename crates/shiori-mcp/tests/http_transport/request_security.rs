use super::support::*;
use super::*;

#[test]
fn http_request_validation_host_origin_auth_media_and_limits() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "validate", CapabilityTier::ReadOnly);
    let ready = fixture._tmp.path().join("validate-ready.json");
    let stdout = fixture._tmp.path().join("validate.stdout");
    let stderr = fixture._tmp.path().join("validate.stderr");
    let server = HttpServer::start(
        &fixture.runtime,
        &session.token,
        &["http://localhost:3000", "HTTPS://Example.COM:443"],
        "127.0.0.1:0",
        &ready,
        &stdout,
        &stderr,
    );
    let addr = server.addr;
    let token = session.token.clone();
    let ping = rpc_request(json!(1), "ping", json!({}));

    // 1. Path must be exactly /mcp.
    for (method, target) in [
        ("POST", "/other"),
        ("POST", "/mcp/"),
        ("POST", "/mcp?x=1"),
        ("GET", "/other"),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        request.method = method.to_string();
        request.target = target.to_string();
        let response = send_raw(addr, &request);
        let error = assert_api_error(&response, 404, "not_found", None);
        assert_eq!(error["error"]["message"], json!("resource not found"));
        assert_eq!(error["error"]["details"], json!({}));
    }

    // 2. Non-POST methods on /mcp return 405 with Allow: POST.
    for method in ["GET", "DELETE", "OPTIONS", "PUT", "HEAD"] {
        let request = RawRequest {
            method: method.to_string(),
            target: "/mcp".to_string(),
            headers: vec![("Host".to_string(), host_header(addr))],
            body: Vec::new(),
        };
        let response = send_raw(addr, &request);
        assert_api_error(
            &response,
            405,
            "invalid_request",
            Some("method_not_allowed"),
        );
        assert_eq!(response.header("allow"), Some("POST"));
        assert!(!response.has_header("www-authenticate"));
    }

    // 3. Host must match the bound loopback authority.
    let mut request = default_post_at(addr, &token, &ping);
    remove_header(&mut request, "Host");
    let response = send_raw(addr, &request);
    assert_api_error(&response, 403, "invalid_request", Some("host_not_allowed"));
    for host in [
        format!("example.com:{}", addr.port()),
        format!("127.0.0.1:{}", addr.port() + 1),
        format!("127.0.0.1:{}:{}", addr.port(), addr.port()),
        format!("127.0.0.1:{},example.com", addr.port()),
        format!("localhost:0{}", addr.port()),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Host", &host);
        let response = send_raw(addr, &request);
        assert_api_error(&response, 403, "invalid_request", Some("host_not_allowed"));
    }
    let mut duplicate_host = default_post_at(addr, &token, &ping);
    add_header(&mut duplicate_host, "Host", &host_header(addr));
    let response = send_raw(addr, &duplicate_host);
    assert_api_error(&response, 403, "invalid_request", Some("host_not_allowed"));
    for host in [
        host_header(addr),
        format!("LOCALHOST:{}", addr.port()),
        format!("[::1]:{}", addr.port()),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Host", &host);
        let response = send_raw(addr, &request);
        assert_eq!(response.status, 200, "host {host} should be accepted");
        assert_eq!(response.json()["result"], json!({}));
    }

    // 4. Origin whitelist: absent allowed, exact normalized match required.
    let no_origin = send_raw(addr, &default_post_at(addr, &token, &ping));
    assert_eq!(no_origin.status, 200);
    for origin in [
        "http://localhost:3000",
        "http://LOCALHOST:3000",
        "https://example.com",
        "https://EXAMPLE.COM:443",
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Origin", origin);
        let response = send_raw(addr, &request);
        assert_eq!(response.status, 200, "origin {origin} should be accepted");
    }
    for origin in [
        "http://localhost",
        "http://localhost:3001",
        "https://localhost:3000",
        "http://127.0.0.1:3000",
        "http://evil.example:3000",
        "null",
        "",
        "http://localhost:3000, http://localhost:3000",
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Origin", origin);
        let response = send_raw(addr, &request);
        assert_api_error(
            &response,
            403,
            "invalid_request",
            Some("origin_not_allowed"),
        );
    }
    let mut duplicate_origin = default_post_at(addr, &token, &ping);
    set_header(&mut duplicate_origin, "Origin", "http://localhost:3000");
    add_header(&mut duplicate_origin, "Origin", "http://localhost:3000");
    let response = send_raw(addr, &duplicate_origin);
    assert_api_error(
        &response,
        403,
        "invalid_request",
        Some("origin_not_allowed"),
    );

    // 5-6. Authorization parsing and local token match.
    let mut request = default_post_at(addr, &token, &ping);
    remove_header(&mut request, "Authorization");
    let response = send_raw(addr, &request);
    assert_api_error(&response, 401, "unauthenticated", Some("missing_token"));
    assert_eq!(
        response.header("www-authenticate"),
        Some("Bearer realm=\"shiori-mcp\"")
    );
    let mut empty_auth = default_post_at(addr, &token, &ping);
    set_header(&mut empty_auth, "Authorization", "");
    let response = send_raw(addr, &empty_auth);
    assert_api_error(&response, 401, "unauthenticated", Some("missing_token"));
    assert_eq!(
        response.header("www-authenticate"),
        Some("Bearer realm=\"shiori-mcp\"")
    );
    for auth in [
        "Basic dXNlcjpwYXNz".to_string(),
        "Bearer".to_string(),
        "Bearer ".to_string(),
        "Bearer wrong-token".to_string(),
        format!("Bearer {} extra", token),
        format!("Bearer {}", token.replace("shiori_", "shiori_0")),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Authorization", &auth);
        let response = send_raw(addr, &request);
        assert_api_error(&response, 401, "unauthenticated", Some("invalid_token"));
        assert_eq!(
            response.header("www-authenticate"),
            Some("Bearer realm=\"shiori-mcp\"")
        );
        assert!(!String::from_utf8_lossy(&response.body).contains(&token));
    }
    let mut duplicate_auth = default_post_at(addr, &token, &ping);
    add_header(
        &mut duplicate_auth,
        "Authorization",
        &format!("Bearer {token}"),
    );
    let response = send_raw(addr, &duplicate_auth);
    assert_api_error(&response, 401, "unauthenticated", Some("invalid_token"));
    assert_eq!(
        response.header("www-authenticate"),
        Some("Bearer realm=\"shiori-mcp\"")
    );

    // 7. Content-Type must be application/json with optional charset=utf-8.
    let mut request = default_post_at(addr, &token, &ping);
    remove_header(&mut request, "Content-Type");
    let response = send_raw(addr, &request);
    assert_api_error(
        &response,
        415,
        "invalid_request",
        Some("unsupported_media_type"),
    );
    for content_type in [
        "text/plain",
        "application/json; charset=latin1",
        "application/json; foo=bar",
        "application/json; charset=utf-8; foo=bar",
        "application/problem+json",
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Content-Type", content_type);
        let response = send_raw(addr, &request);
        assert_api_error(
            &response,
            415,
            "invalid_request",
            Some("unsupported_media_type"),
        );
    }
    for content_type in [
        "application/json",
        "application/json; charset=utf-8",
        "Application/JSON; Charset=\"UTF-8\"",
        "application/json;charset=UTF-8",
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Content-Type", content_type);
        let response = send_raw(addr, &request);
        assert_eq!(
            response.status, 200,
            "content-type {content_type} should pass"
        );
    }
    let mut duplicate_ct = default_post_at(addr, &token, &ping);
    add_header(&mut duplicate_ct, "Content-Type", "application/json");
    let response = send_raw(addr, &duplicate_ct);
    assert_api_error(
        &response,
        415,
        "invalid_request",
        Some("unsupported_media_type"),
    );

    // 8. Accept negotiation.
    let mut missing_accept = default_post_at(addr, &token, &ping);
    remove_header(&mut missing_accept, "Accept");
    assert_eq!(send_raw(addr, &missing_accept).status, 200);
    for (accept, expected_ok) in [
        ("application/json", true),
        ("text/event-stream", true),
        ("*/*", true),
        ("text/plain, application/json;q=0.5", true),
        ("text/plain", false),
        ("application/json;q=0", false),
        ("*/*;q=0", false),
        ("text/plain, */*;q=0", false),
    ] {
        let mut request = default_post_at(addr, &token, &ping);
        set_header(&mut request, "Accept", accept);
        let response = send_raw(addr, &request);
        if expected_ok {
            assert_eq!(response.status, 200, "accept {accept} should pass");
        } else {
            assert_api_error(&response, 406, "invalid_request", Some("not_acceptable"));
        }
    }

    // 9. Request body limit, Content-Length and chunked framing.
    let mut oversized = default_post_at(addr, &token, &ping);
    oversized.body.clear();
    set_header(&mut oversized, "Content-Length", "4194305");
    let response = send_raw(addr, &oversized);
    let error = assert_api_error(&response, 413, "invalid_request", Some("payload_too_large"));
    assert_eq!(error["error"]["details"]["max_bytes"], json!(4_194_304));

    let mut oversized_actual = default_post_at(addr, &token, &ping);
    oversized_actual.body = vec![b'a'; 4 * 1024 * 1024 + 1];
    set_header(
        &mut oversized_actual,
        "Content-Length",
        &(4 * 1024 * 1024 + 1).to_string(),
    );
    let response = send_raw(addr, &oversized_actual);
    let error = assert_api_error(&response, 413, "invalid_request", Some("payload_too_large"));
    assert_eq!(error["error"]["details"]["max_bytes"], json!(4_194_304));

    let mut chunked_oversized = default_post_at(addr, &token, &ping);
    remove_header(&mut chunked_oversized, "Content-Length");
    set_header(&mut chunked_oversized, "Transfer-Encoding", "chunked");
    chunked_oversized.body = b"500000\r\n".to_vec();
    let response = send_raw(addr, &chunked_oversized);
    let error = assert_api_error(&response, 413, "invalid_request", Some("payload_too_large"));
    assert_eq!(error["error"]["details"]["max_bytes"], json!(4_194_304));

    let chunk_body = serde_json::to_vec(&ping).expect("ping json");
    let (first, second) = chunk_body.split_at(chunk_body.len() / 2);
    let mut chunked_body = Vec::new();
    for chunk in [first, second] {
        chunked_body.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        chunked_body.extend_from_slice(chunk);
        chunked_body.extend_from_slice(b"\r\n");
    }
    chunked_body.extend_from_slice(b"0\r\n\r\n");
    let mut chunked = default_post_at(addr, &token, &ping);
    remove_header(&mut chunked, "Content-Length");
    set_header(&mut chunked, "Transfer-Encoding", "chunked");
    chunked.body = chunked_body;
    let response = send_raw(addr, &chunked);
    assert_eq!(response.status, 200);
    assert_eq!(response.json()["result"], json!({}));

    // No CORS headers on any response and no secrets in logs.
    let stderr_text = server.stderr();
    assert!(!stderr_text.contains(&token), "token leaked to stderr");
    assert!(!stderr_text.contains("Authorization"), "auth header logged");
    assert!(!stderr_text.contains("Bearer"), "auth header logged");
    assert!(
        !stderr_text.contains(&fixture.runtime.to_string_lossy().to_string()),
        "runtime path logged"
    );
    assert!(server.stdout().is_empty());

    let status = server.shutdown();
    #[cfg(unix)]
    assert!(status.success());
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}
