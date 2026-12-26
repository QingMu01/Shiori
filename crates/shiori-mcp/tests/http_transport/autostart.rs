use super::support::*;
use super::*;

#[test]
fn http_library_directory_autostarts_core_and_serves_library() {
    let temp = tempfile::tempdir().expect("tempdir");
    let library = temp.path().join("library");
    let seed_runtime = temp.path().join("seed-runtime");
    let seed_log = temp.path().join("seed-core.log");
    let (mut seed, mut seed_admin) = common::start_core(&library, &seed_runtime, &seed_log, &[]);
    let library_id = seed_admin
        .admin_server_info()
        .expect("seed admin server info")
        .server
        .library_id;
    drop(seed_admin);
    seed.stop();

    let runtime_root = temp.path().join("run-root");
    fs::create_dir_all(&runtime_root).expect("runtime root");
    let state_root = temp.path().join("state-root");
    let runtime_root_text = runtime_root.to_string_lossy().into_owned();
    let state_root_text = state_root.to_string_lossy().into_owned();
    let runtime_key = if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "XDG_RUNTIME_DIR"
    };
    let runtime = if cfg!(windows) {
        runtime_root.join("Shiori").join("runtime")
    } else {
        runtime_root.join("shiori")
    };
    let _guard = AutoCoreGuard {
        runtime: runtime.clone(),
    };
    let ready_path = temp.path().join("ready.json");
    let stdout_path = temp.path().join("http.stdout");
    let stderr_path = temp.path().join("http.stderr");
    let envs = [
        (runtime_key, runtime_root_text.as_str()),
        ("SHIORI_STATE_DIR", state_root_text.as_str()),
        ("SHIORI_PRINCIPAL_ID", "gateway-http"),
        ("SHIORI_ADAPTER", "mcp"),
    ];
    let server = HttpServer::start_with_library(
        &library,
        None,
        &envs,
        "127.0.0.1:0",
        &ready_path,
        &stdout_path,
        &stderr_path,
    );
    let init = server.rpc(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "http-library-test", "version": "1.0" }
        }
    }));
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    let listed = server.rpc(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    }));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);

    let mut admin =
        ApiClient::connect_admin(&runtime).expect("auto-started Core at default runtime");
    let info = admin.admin_server_info().expect("admin server info");
    assert_eq!(info.server.library_id, library_id);
    let first_pid = info.server.pid;

    // A second HTTP adapter reuses the same library Core.
    let ready2 = temp.path().join("ready2.json");
    let stdout2 = temp.path().join("http2.stdout");
    let stderr2 = temp.path().join("http2.stderr");
    let server2 = HttpServer::start_with_library(
        &library,
        None,
        &envs,
        "127.0.0.1:0",
        &ready2,
        &stdout2,
        &stderr2,
    );
    let init2 = server2.rpc(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "http-library-test-2", "version": "1.0" }
        }
    }));
    assert!(
        init2.get("error").is_none(),
        "second initialize failed: {init2}"
    );
    let info_again = admin
        .admin_server_info()
        .expect("admin server info after reuse");
    if let (Some(first), Some(second)) = (first_pid, info_again.server.pid) {
        assert_eq!(first, second, "second HTTP adapter must reuse the Core");
    }
    let stdout_text = server.stdout();
    let stderr_text = server.stderr();
    let token_text = server.token.clone();
    assert!(
        stdout_text.is_empty(),
        "HTTP adapter stdout must stay empty"
    );
    for secret in [
        library.to_string_lossy().into_owned(),
        runtime.to_string_lossy().into_owned(),
        runtime_root.to_string_lossy().into_owned(),
        token_text,
    ] {
        assert!(
            !stderr_text.contains(&secret),
            "HTTP adapter stderr leaked sensitive text: {stderr_text}"
        );
    }
    let status2 = server2.shutdown();
    let status = server.shutdown();
    #[cfg(unix)]
    {
        assert!(
            status2.success(),
            "second server exit status: {status2}; stderr: {stderr2:?}"
        );
        assert!(
            status.success(),
            "server exit status: {status}; stderr: {stderr_path:?}"
        );
        assert!(!ready_path.exists(), "ready file must be removed on exit");
        assert!(
            !ready2.exists(),
            "second ready file must be removed on exit"
        );
    }
    #[cfg(not(unix))]
    {
        let _ = (status2, status, ready_path, ready2, stderr2, stderr_path);
    }

    // Core stays alive after the HTTP adapter exits.
    let mut admin_again =
        ApiClient::connect_admin(&runtime).expect("Core remains running after HTTP exit");
    assert_eq!(
        admin_again
            .admin_server_info()
            .expect("admin server info after exit")
            .server
            .library_id,
        library_id
    );
    let _ = admin_again.admin_shutdown();
    let deadline = Instant::now() + Duration::from_secs(5);
    while ApiClient::connect_admin(&runtime).is_ok() {
        assert!(Instant::now() < deadline, "auto-started Core did not stop");
        thread::sleep(Duration::from_millis(20));
    }
}
