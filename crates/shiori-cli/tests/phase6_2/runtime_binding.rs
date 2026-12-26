use super::support::*;
use super::*;

#[test]
fn core_restart_preserves_tcp_listeners_and_remote_bind_opt_in() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("restart-library");
    let runtime = tmp.path().join("restart-runtime");
    let runtime_str = runtime.to_string_lossy().into_owned();
    let library_str = library.to_string_lossy().into_owned();
    let start_args = [
        "--runtime-dir",
        &runtime_str,
        "core",
        "start",
        "--library",
        &library_str,
        "--data-listen",
        "127.0.0.1:0",
        "--admin-listen",
        "127.0.0.1:0",
        "--json",
    ];
    let started = parse_json(&run_raw(&start_args));
    let data_addr = started["data_listen"]
        .as_str()
        .expect("data listen")
        .to_string();
    let admin_addr = started["admin_listen"]
        .as_str()
        .expect("admin listen")
        .to_string();
    let restarted = parse_json(&run_raw(&[
        "--runtime-dir",
        &runtime_str,
        "core",
        "restart",
        "--json",
    ]));
    assert_eq!(restarted["data_listen"], json!(data_addr));
    assert_eq!(restarted["admin_listen"], json!(admin_addr));
    let token = fs::read_to_string(runtime.join("admin.token"))
        .expect("admin token")
        .trim()
        .to_string();
    let mut admin = ApiClient::connect_admin_tcp(&admin_addr, token.clone())
        .expect("reconnect admin tcp after restart");
    assert!(admin.admin_server_info().is_ok());
    let _ = run_raw(&["--runtime-dir", &runtime_str, "core", "stop", "--json"]);

    // Non-loopback listeners were explicitly opted into before restart; the
    // restart request itself carries no env var but must preserve the opt-in.
    let remote_runtime = tmp.path().join("remote-runtime");
    let remote_library = tmp.path().join("remote-library");
    let remote_runtime_str = remote_runtime.to_string_lossy().into_owned();
    let remote_library_str = remote_library.to_string_lossy().into_owned();
    let remote_start_args = [
        "--runtime-dir",
        &remote_runtime_str,
        "core",
        "start",
        "--library",
        &remote_library_str,
        "--data-listen",
        "0.0.0.0:0",
        "--admin-listen",
        "0.0.0.0:0",
        "--json",
    ];
    let remote_started = parse_json(&run_raw_env(
        &remote_start_args,
        &[("SHIORI_ALLOW_REMOTE_BIND", "1")],
    ));
    let remote_data = remote_started["data_listen"]
        .as_str()
        .expect("remote data listen")
        .to_string();
    let remote_admin = remote_started["admin_listen"]
        .as_str()
        .expect("remote admin listen")
        .to_string();
    assert!(remote_data.starts_with("0.0.0.0:"), "{remote_data}");
    assert!(remote_admin.starts_with("0.0.0.0:"), "{remote_admin}");
    let remote_restarted = parse_json(&run_raw(&[
        "--runtime-dir",
        &remote_runtime_str,
        "core",
        "restart",
        "--json",
    ]));
    assert_eq!(remote_restarted["data_listen"], json!(remote_data));
    assert_eq!(remote_restarted["admin_listen"], json!(remote_admin));
    let _ = run_raw(&[
        "--runtime-dir",
        &remote_runtime_str,
        "core",
        "stop",
        "--json",
    ]);
}
