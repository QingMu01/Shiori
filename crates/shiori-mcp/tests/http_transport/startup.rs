use super::support::*;
use super::*;

#[test]
fn http_startup_config_ready_file_shutdown_and_ipv6() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "startup", CapabilityTier::ReadOnly);
    let runtime = fixture.runtime.clone();
    let runtime_str = runtime.to_string_lossy().into_owned();

    // Missing required configuration fails with exit code 2; auto mode with
    // an unreachable Core fails with exit code 1 before binding.
    let output = run_http_without_env(&["--listen", "127.0.0.1:0"], None, None);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("SHIORI_RUNTIME_DIR"), "stderr: {stderr}");

    let missing_runtime = fixture._tmp.path().join("missing-runtime");
    let output = run_http_without_env(
        &[
            "--runtime-dir",
            &missing_runtime.to_string_lossy(),
            "--listen",
            "127.0.0.1:0",
        ],
        None,
        None,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to open session with Core"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains(&session.token));

    let output = run_http_with_envs(
        &["--runtime-dir", &runtime_str, "--listen", "127.0.0.1:0"],
        None,
        None,
        &[("SHIORI_PRINCIPAL_KIND", "robot")],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("SHIORI_PRINCIPAL_KIND"), "stderr: {stderr}");
    assert!(!stderr.contains(&session.token));

    let output = run_http_without_env(&["--listen", "127.0.0.1:0"], None, Some(&session.token));
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("SHIORI_RUNTIME_DIR"), "stderr: {stderr}");
    assert!(!stderr.contains(&session.token));

    // Invalid listen values, origins and token CLI arguments fail with code 2.
    let valid_runtime = runtime_str.clone();
    for listen in [
        "localhost:0",
        "0.0.0.0:0",
        "[::]:0",
        "192.0.2.1:0",
        "127.0.0.1",
        "127.0.0.1:99999",
    ] {
        let output = run_http_without_env(
            &["--runtime-dir", &valid_runtime, "--listen", listen],
            None,
            Some(&session.token),
        );
        assert_eq!(
            output.status.code(),
            Some(2),
            "listen {listen} should be rejected"
        );
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(&session.token));
    }
    for origin in [
        "*",
        "http://localhost:3000/path",
        "https://",
        "ftp://localhost:21",
        "http://user@localhost:3000",
        "http://*:3000",
        "null",
    ] {
        let output = run_http_without_env(
            &[
                "--runtime-dir",
                &valid_runtime,
                "--listen",
                "127.0.0.1:0",
                "--allow-origin",
                origin,
            ],
            None,
            Some(&session.token),
        );
        assert_eq!(
            output.status.code(),
            Some(2),
            "origin {origin} should be rejected"
        );
        assert!(output.stdout.is_empty());
    }
    for secret_arg in [format!("--token={}", session.token), session.token.clone()] {
        let output = run_http_without_env(
            &[
                "--runtime-dir",
                &valid_runtime,
                "--listen",
                "127.0.0.1:0",
                &secret_arg,
            ],
            None,
            Some(&session.token),
        );
        assert_eq!(output.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains(&session.token), "token leaked: {stderr}");
        assert!(!stderr.contains("token="), "token leaked: {stderr}");
    }

    // Binding failure exits 1 without leaking configuration.
    let occupied = TcpListener::bind("127.0.0.1:0").expect("bind occupied port");
    let occupied_addr = occupied.local_addr().expect("occupied addr");
    let output = run_http_without_env(
        &[
            "--runtime-dir",
            &valid_runtime,
            "--listen",
            &occupied_addr.to_string(),
        ],
        None,
        Some(&session.token),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(&session.token));
    assert!(!stderr.contains(&valid_runtime));
    drop(occupied);

    // Ready-file write failure exits 1.
    let tmp = tempfile::tempdir().expect("tmp");
    let missing_parent = tmp.path().join("missing-dir").join("ready.json");
    let output = run_http_without_env(
        &[
            "--runtime-dir",
            &valid_runtime,
            "--listen",
            "127.0.0.1:0",
            "--ready-file",
            &missing_parent.to_string_lossy(),
        ],
        None,
        Some(&session.token),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());

    // Successful startup with normalized ready-file, stderr address and cleanup.
    let ready_path = fixture._tmp.path().join("ready-http.json");
    let stdout_path = fixture._tmp.path().join("mcp-http.stdout");
    let stderr_path = fixture._tmp.path().join("mcp-http.stderr");
    fs::write(&ready_path, b"stale").expect("write stale ready file");
    let server = HttpServer::start(
        &runtime,
        &session.token,
        &["http://localhost:3000", "HTTPS://Example.COM:443"],
        "127.0.0.1:0",
        &ready_path,
        &stdout_path,
        &stderr_path,
    );
    let raw_ready = fs::read(ready_path.clone()).expect("read ready");
    let ready_value: Value = serde_json::from_slice(&raw_ready).expect("ready json");
    assert!(!raw_ready.ends_with(b"\n"), "no trailing newline");
    assert!(!raw_ready.contains(&b'\n'));
    assert!(!raw_ready.contains(&b' '));
    assert_eq!(
        raw_ready,
        serde_json::to_vec(&ready_value).expect("canonical json")
    );
    assert_eq!(ready_value["transport"], json!("http"));
    assert_eq!(ready_value["host"], json!("127.0.0.1"));
    assert_eq!(ready_value["port"], json!(server.addr.port()));
    assert_eq!(
        ready_value["listen"],
        json!(format!("127.0.0.1:{}", server.addr.port()))
    );
    assert_eq!(
        ready_value["allowed_origins"],
        json!(["http://localhost:3000", "https://example.com"])
    );
    assert_eq!(ready_value["pid"], json!(server.child.id()));
    let listening = format!(
        "shiori-mcp: listening on http://127.0.0.1:{}/mcp",
        server.addr.port()
    );
    wait_stderr_contains(&server, &listening);

    let ping = server.rpc(&rpc_request(json!(1), "ping", json!({})));
    assert_eq!(ping["result"], json!({}));
    assert!(
        server.stdout().is_empty(),
        "HTTP mode stdout must stay empty"
    );
    let stderr = server.stderr();
    assert!(!stderr.contains(&session.token), "token in stderr");
    assert!(!stderr.contains(&runtime_str), "runtime path in stderr");
    assert!(!stderr.contains("Authorization"), "auth header in stderr");
    assert!(!stderr.contains("Bearer"), "auth header in stderr");

    let status = server.shutdown();
    #[cfg(unix)]
    {
        assert!(status.success(), "SIGTERM should exit 0: {status}");
        assert!(!ready_path.exists(), "ready file must be removed on exit");
    }
    #[cfg(not(unix))]
    {
        let _ = (status, ready_path);
    }

    // IPv6 literal loopback binds and reports `[::1]:port`.
    if TcpListener::bind("[::1]:0").is_ok() {
        let ready6 = fixture._tmp.path().join("ready6.json");
        let stdout6 = fixture._tmp.path().join("mcp6.stdout");
        let stderr6 = fixture._tmp.path().join("mcp6.stderr");
        let server6 = HttpServer::start(
            &runtime,
            &session.token,
            &[],
            "[::1]:0",
            &ready6,
            &stdout6,
            &stderr6,
        );
        let ready6: Value =
            serde_json::from_slice(&fs::read(&ready6).expect("ready6")).expect("ready6 json");
        assert_eq!(ready6["host"], json!("::1"));
        assert_eq!(
            ready6["listen"],
            json!(format!("[::1]:{}", server6.addr.port()))
        );
        let mut request = default_post_at(
            server6.addr,
            &session.token,
            &rpc_request(json!(2), "ping", json!({})),
        );
        set_header(
            &mut request,
            "Host",
            &format!("[::1]:{}", server6.addr.port()),
        );
        let response = send_raw(server6.addr, &request);
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("application/json"));
        assert_eq!(response.json()["result"], json!({}));
        let mut origin_request = default_post_at(
            server6.addr,
            &session.token,
            &rpc_request(json!(3), "ping", json!({})),
        );
        set_header(
            &mut origin_request,
            "Host",
            &format!("[::1]:{}", server6.addr.port()),
        );
        set_header(&mut origin_request, "Origin", "http://localhost:3000");
        let origin_response = send_raw(server6.addr, &origin_request);
        assert_api_error(
            &origin_response,
            403,
            "invalid_request",
            Some("origin_not_allowed"),
        );
        let status = server6.shutdown();
        #[cfg(unix)]
        {
            assert!(status.success());
            assert!(!fixture._tmp.path().join("ready6.json").exists());
        }
        #[cfg(not(unix))]
        let _ = status;
    }

    fixture.stop();
}
