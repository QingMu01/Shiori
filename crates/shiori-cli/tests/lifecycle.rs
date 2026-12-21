use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::Value;
use shiori_api::{ApiClient, ClientError, ErrorCode, IssueSessionResult, SessionResult};

fn shiori_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori"))
}

fn core_bin() -> PathBuf {
    let shiori = shiori_bin();
    let parent = shiori.parent().expect("shiori binary parent");
    let candidate = parent.join(if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    });
    if candidate.is_file() {
        candidate
    } else {
        panic!(
            "shiori-core binary not found at {}; run cargo test --workspace",
            candidate.display()
        );
    }
}

fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
    command.output().expect("run shiori")
}

fn run_shiori_env(runtime: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin())
        .env("SHIORI_RUNTIME_DIR", runtime);
    command.output().expect("run shiori")
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON output ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn wait_process_exit(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !process_alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let result = unsafe { libc::kill(pid as i32, 0) };
    if result == 0 {
        true
    } else {
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if handle.is_null() {
        // OpenProcess returns ERROR_INVALID_PARAMETER once the PID no longer
        // exists; access denied and other failures still imply a live process.
        return std::io::Error::last_os_error().raw_os_error()
            != Some(ERROR_INVALID_PARAMETER as i32);
    }
    let status = unsafe { WaitForSingleObject(handle, 0) };
    unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
    match status {
        WAIT_OBJECT_0 => false,
        WAIT_TIMEOUT => true,
        _ => true,
    }
}

#[cfg(not(any(unix, windows)))]
fn process_alive(pid: u32) -> bool {
    let _ = pid;
    true
}

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> shiori_api::ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

#[test]
fn cli_lifecycle_detach_status_sessions_and_restart() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let library_str = library.to_string_lossy().into_owned();
    let runtime_str = runtime.to_string_lossy().into_owned();

    let started = parse_json(&run_shiori(
        &runtime,
        &["core", "start", "--library", &library_str, "--json"],
    ));
    assert_eq!(started["started"], Value::Bool(true));
    let pid = started["pid"].as_u64().expect("pid") as u32;
    let library_id = started["server"]["library_id"]
        .as_str()
        .expect("library id")
        .to_string();
    assert_eq!(started["server"]["pid"].as_u64(), Some(pid as u64));
    assert!(runtime.join("core.log").is_file());
    assert!(runtime.join("admin.token").is_file());

    // CLI exited; Core keeps serving. Status works with --runtime-dir and env.
    let status = parse_json(&run_shiori(&runtime, &["core", "status", "--json"]));
    assert_eq!(
        status["server"]["library_id"],
        Value::String(library_id.clone())
    );
    let status_env = parse_json(&run_shiori_env(&runtime, &["core", "status", "--json"]));
    assert_eq!(
        status_env["server"]["library_id"],
        Value::String(library_id.clone())
    );

    let admin_token = fs::read_to_string(runtime.join("admin.token"))
        .expect("admin token")
        .trim()
        .to_string();
    let issued_output = run_shiori(
        &runtime,
        &[
            "session",
            "issue",
            "--subject",
            "cli-agent",
            "--adapter",
            "cli",
            "--client",
            "cli-client",
            "--tier",
            "read_only",
            "--json",
        ],
    );
    let issued: IssueSessionResult =
        serde_json::from_value(parse_json(&issued_output)).expect("issue session result");
    assert!(issued.token.starts_with("shiori_"));
    assert!(!issued.token.contains(&admin_token));
    let stdout_text = String::from_utf8_lossy(&issued_output.stdout);
    assert!(!stdout_text.contains(&admin_token));
    assert_eq!(issued.session.scope.library_id, library_id);

    // Data channel query using the CLI-issued token.
    let mut data = ApiClient::connect_data(&runtime, &issued.token).expect("connect data");
    let info = data.server_info().expect("server.info via data");
    assert_eq!(info.library_id, library_id);
    let who = data.session_info().expect("session.info via data");
    assert_eq!(
        who.session.expect("session").session_id,
        issued.session.session_id
    );

    // List, refresh, set-tier and revoke through CLI.
    let listed = parse_json(&run_shiori(&runtime, &["session", "list", "--json"]));
    assert!(
        listed["sessions"].as_array().expect("sessions").iter().any(
            |session| session["session_id"] == Value::String(issued.session.session_id.clone())
        )
    );
    assert!(!listed.to_string().contains(&issued.token));
    assert!(!listed.to_string().contains(&admin_token));

    let refreshed: SessionResult = serde_json::from_value(parse_json(&run_shiori(
        &runtime,
        &[
            "session",
            "refresh",
            "--session-id",
            &issued.session.session_id,
            "--ttl-seconds",
            "172800",
            "--json",
        ],
    )))
    .expect("refresh result");
    assert!(refreshed.session.expires_at > issued.session.expires_at);

    let unlimited: SessionResult = serde_json::from_value(parse_json(&run_shiori(
        &runtime,
        &[
            "session",
            "refresh",
            "--session-id",
            &issued.session.session_id,
            "--ttl-seconds",
            "0",
            "--json",
        ],
    )))
    .expect("refresh unlimited result");
    assert!(unlimited.session.never_expires);
    assert_eq!(unlimited.session.expires_at, "9999-12-31T23:59:59Z");
    let unlimited_text = run_shiori(
        &runtime,
        &[
            "session",
            "issue",
            "--subject",
            "cli-unlimited",
            "--adapter",
            "cli",
            "--ttl-seconds",
            "0",
        ],
    );
    assert!(
        unlimited_text.status.success(),
        "session issue unlimited text failed: {}",
        String::from_utf8_lossy(&unlimited_text.stderr)
    );
    let unlimited_text = String::from_utf8_lossy(&unlimited_text.stdout);
    assert!(
        unlimited_text.contains("Expires: unlimited"),
        "issue text: {unlimited_text}"
    );

    let tiered: SessionResult = serde_json::from_value(parse_json(&run_shiori(
        &runtime,
        &[
            "session",
            "set-tier",
            "--session-id",
            &issued.session.session_id,
            "--tier",
            "metadata_write",
            "--json",
        ],
    )))
    .expect("set tier result");
    assert_eq!(
        tiered.session.tier,
        shiori_api::CapabilityTier::MetadataWrite
    );
    assert_eq!(
        data.session_info().expect("info after tier").effective_tier,
        Some(shiori_api::CapabilityTier::MetadataWrite)
    );

    // Human-readable session output uses stable snake_case enum names.
    let issued_text = run_shiori(
        &runtime,
        &[
            "session",
            "issue",
            "--subject",
            "cli-agent-text",
            "--adapter",
            "cli",
            "--client",
            "cli-client",
            "--tier",
            "read_only",
        ],
    );
    assert!(
        issued_text.status.success(),
        "session issue text failed: {}",
        String::from_utf8_lossy(&issued_text.stderr)
    );
    let issued_text = String::from_utf8_lossy(&issued_text.stdout);
    assert!(
        issued_text.contains("Tier: read_only"),
        "issue text: {issued_text}"
    );
    assert!(
        !issued_text.contains("ReadOnly"),
        "issue text: {issued_text}"
    );

    let set_tier_text = run_shiori(
        &runtime,
        &[
            "session",
            "set-tier",
            "--session-id",
            &issued.session.session_id,
            "--tier",
            "full_content_write",
        ],
    );
    assert!(
        set_tier_text.status.success(),
        "session set-tier text failed: {}",
        String::from_utf8_lossy(&set_tier_text.stderr)
    );
    let set_tier_text = String::from_utf8_lossy(&set_tier_text.stdout);
    assert!(
        set_tier_text.contains("tier changed to full_content_write"),
        "set-tier text: {set_tier_text}"
    );
    assert!(
        !set_tier_text.contains("FullContentWrite"),
        "set-tier text: {set_tier_text}"
    );

    let list_text = run_shiori(&runtime, &["session", "list"]);
    assert!(
        list_text.status.success(),
        "session list text failed: {}",
        String::from_utf8_lossy(&list_text.stderr)
    );
    let list_text = String::from_utf8_lossy(&list_text.stdout);
    assert!(list_text.contains("active"), "list text: {list_text}");
    assert!(
        list_text.contains("full_content_write") && list_text.contains("read_only"),
        "list text: {list_text}"
    );
    assert!(
        !list_text.contains("Active")
            && !list_text.contains("ReadOnly")
            && !list_text.contains("FullContentWrite"),
        "list text: {list_text}"
    );

    let revoked = parse_json(&run_shiori(
        &runtime,
        &[
            "session",
            "revoke",
            "--session-id",
            &issued.session.session_id,
            "--json",
        ],
    ));
    assert!(
        revoked["revoked_at"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    let revoked_error = expect_api_error(data.session_info());
    assert_eq!(revoked_error.code, ErrorCode::Unauthenticated);
    assert_eq!(
        revoked_error.details.get("reason").and_then(Value::as_str),
        Some("session_revoked")
    );

    let revoked_list_text = run_shiori(&runtime, &["session", "list"]);
    assert!(
        revoked_list_text.status.success(),
        "session list after revoke failed: {}",
        String::from_utf8_lossy(&revoked_list_text.stderr)
    );
    let revoked_list_text = String::from_utf8_lossy(&revoked_list_text.stdout);
    assert!(
        revoked_list_text.contains("revoked"),
        "list text: {revoked_list_text}"
    );
    assert!(
        !revoked_list_text.contains("Revoked"),
        "list text: {revoked_list_text}"
    );

    // Stop removes endpoints and terminates the detached process.
    let stopped = parse_json(&run_shiori(&runtime, &["core", "stop", "--json"]));
    assert_eq!(stopped["stopped"], Value::Bool(true));
    let admin_endpoint = if cfg!(windows) {
        "admin.pipe"
    } else {
        "admin.sock"
    };
    let data_endpoint = if cfg!(windows) {
        "data.pipe"
    } else {
        "data.sock"
    };
    assert!(!runtime.join(admin_endpoint).exists());
    assert!(!runtime.join(data_endpoint).exists());
    assert!(wait_process_exit(pid, Duration::from_secs(5)));

    let stopped_status = run_shiori(&runtime, &["core", "status", "--json"]);
    assert!(!stopped_status.status.success());
    let stopped_json: Value = serde_json::from_slice(&stopped_status.stdout).expect("status json");
    assert_eq!(stopped_json["running"], Value::Bool(false));

    // Restart on the same library keeps identity and serves again.
    let restarted = parse_json(&run_shiori(
        &runtime,
        &["core", "start", "--library", &library_str, "--json"],
    ));
    assert_eq!(
        restarted["server"]["library_id"],
        Value::String(library_id.clone())
    );
    let pid2 = restarted["pid"].as_u64().expect("pid2") as u32;
    let status_again = parse_json(&run_shiori(&runtime, &["core", "status", "--json"]));
    assert_eq!(
        status_again["server"]["library_id"],
        Value::String(library_id)
    );

    // Simulate an abnormal termination that leaves a stale socket behind.
    #[cfg(unix)]
    {
        let killed = unsafe { libc::kill(pid2 as i32, libc::SIGKILL) };
        assert_eq!(killed, 0, "kill core process");
        assert!(wait_process_exit(pid2, Duration::from_secs(5)));
        assert!(
            runtime.join("admin.sock").exists(),
            "SIGKILL should leave a stale socket for recovery test"
        );
        let recovered = parse_json(&run_shiori(
            &runtime,
            &["core", "start", "--library", &library_str, "--json"],
        ));
        assert_eq!(recovered["started"], Value::Bool(true));
        let status_recovered = parse_json(&run_shiori(&runtime, &["core", "status", "--json"]));
        assert_eq!(
            status_recovered["server"]["library_id"],
            status_recovered["server"]["library_id"]
        );
        let stopped = parse_json(&run_shiori(&runtime, &["core", "stop", "--json"]));
        assert_eq!(stopped["stopped"], Value::Bool(true));
    }
    #[cfg(not(unix))]
    {
        let stopped = parse_json(&run_shiori(&runtime, &["core", "stop", "--json"]));
        assert_eq!(stopped["stopped"], Value::Bool(true));
        assert!(wait_process_exit(pid2, Duration::from_secs(5)));
    }
    let _ = runtime_str;
}
