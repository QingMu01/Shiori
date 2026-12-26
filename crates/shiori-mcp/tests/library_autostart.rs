mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{McpClient, clear_mcp_env, issue_session, sibling_bin, start_core};
use serde_json::json;
use shiori_api::{ApiClient, CapabilityTier};

fn init_library(tmp: &Path, name: &str) -> (PathBuf, String) {
    let library = tmp.join(name);
    let seed_runtime = tmp.join(format!("{name}-seed-runtime"));
    let log = tmp.join(format!("{name}-seed.log"));
    let (mut proc, mut admin) = start_core(&library, &seed_runtime, &log, &[]);
    let library_id = admin
        .admin_server_info()
        .expect("seed admin server info")
        .server
        .library_id;
    drop(admin);
    proc.stop();
    (library, library_id)
}

fn init_library_with_token(tmp: &Path, name: &str) -> (PathBuf, String, String) {
    let library = tmp.join(name);
    let seed_runtime = tmp.join(format!("{name}-seed-runtime"));
    let log = tmp.join(format!("{name}-seed.log"));
    let (mut proc, mut admin) = start_core(&library, &seed_runtime, &log, &[]);
    let library_id = admin
        .admin_server_info()
        .expect("seed admin server info")
        .server
        .library_id;
    let session = issue_session(&mut admin, "fixed-agent", CapabilityTier::ReadOnly);
    drop(admin);
    proc.stop();
    (library, library_id, session.token)
}

fn default_runtime_at(root: &Path) -> PathBuf {
    if cfg!(windows) {
        root.join("Shiori").join("runtime")
    } else {
        root.join("shiori")
    }
}

fn apply_default_runtime_env(command: &mut Command, runtime_root: &Path, state_root: &Path) {
    command.env(
        if cfg!(windows) {
            "LOCALAPPDATA"
        } else {
            "XDG_RUNTIME_DIR"
        },
        runtime_root,
    );
    command.env("SHIORI_STATE_DIR", state_root);
}

fn runtime_env_strings(runtime_root: &Path, state_root: &Path) -> Vec<(String, String)> {
    vec![
        (
            if cfg!(windows) {
                "LOCALAPPDATA"
            } else {
                "XDG_RUNTIME_DIR"
            }
            .to_string(),
            runtime_root.to_string_lossy().into_owned(),
        ),
        (
            "SHIORI_STATE_DIR".to_string(),
            state_root.to_string_lossy().into_owned(),
        ),
        ("SHIORI_PRINCIPAL_ID".to_string(), "gateway".to_string()),
        ("SHIORI_ADAPTER".to_string(), "mcp".to_string()),
    ]
}

fn ref_envs(envs: &[(String, String)]) -> Vec<(&str, &str)> {
    envs.iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

fn best_effort_shutdown_core(runtime: &Path) {
    if let Ok(mut admin) = ApiClient::connect_admin(runtime) {
        let _ = admin.admin_shutdown();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while ApiClient::connect_admin(runtime).is_ok() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn shutdown_core_at(runtime: &Path) {
    let Ok(mut admin) = ApiClient::connect_admin(runtime) else {
        return;
    };
    let _ = admin.admin_shutdown();
    let deadline = Instant::now() + Duration::from_secs(5);
    while ApiClient::connect_admin(runtime).is_ok() {
        assert!(Instant::now() < deadline, "auto-started Core did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct AutoCoreGuard {
    runtime: PathBuf,
    armed: bool,
}

impl AutoCoreGuard {
    fn new(runtime: &Path) -> Self {
        Self {
            runtime: runtime.to_path_buf(),
            armed: true,
        }
    }

    fn stop(&mut self) {
        if self.armed {
            self.armed = false;
            shutdown_core_at(&self.runtime);
        }
    }
}

impl Drop for AutoCoreGuard {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            best_effort_shutdown_core(&self.runtime);
        }
    }
}

fn token_cache_files(state_root: &Path) -> Vec<String> {
    let dir = state_root.join("shiori").join("mcp-sessions");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("token"))
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn stdio_library_starts_detached_core_reuses_it_and_accepts_cli_flag() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (library, library_id) = init_library(temp.path(), "library");
    let runtime_root = temp.path().join("run-root");
    let state_root = temp.path().join("state-root");
    fs::create_dir_all(&runtime_root).expect("runtime root");
    let runtime = default_runtime_at(&runtime_root);
    let mut guard = AutoCoreGuard::new(&runtime);
    let bad_library = temp.path().join("not-a-library");
    fs::create_dir_all(&bad_library).expect("not-library dir");

    // `--library` with no runtime env starts Core even though stdin closes
    // immediately; Core must outlive the adapter process. A broken
    // SHIORI_LIBRARY_DIR also proves the CLI flag takes precedence.
    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    command
        .arg("--library")
        .arg(&library)
        .env("SHIORI_LIBRARY_DIR", &bad_library)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_default_runtime_env(&mut command, &runtime_root, &state_root);
    let output = command.output().expect("run shiori-mcp");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(
        output.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut admin =
        ApiClient::connect_admin(&runtime).expect("Core auto-started at default runtime");
    let info = admin.admin_server_info().expect("admin server info");
    assert_eq!(info.server.library_id, library_id);
    let first_pid = info.server.pid;

    // Library-first env mode reuses the same Core and serves the read-only tool set.
    let env_strings = runtime_env_strings(&runtime_root, &state_root);
    let mut client = McpClient::start_with_library(&library, &ref_envs(&env_strings));
    let init = client.initialize();
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    let listed = client.request("tools/list", json!({}));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);
    assert_eq!(client.close_and_wait().code(), Some(0));
    assert!(!token_cache_files(&state_root).is_empty());

    // Core keeps running independently after the adapter exits.
    let mut admin_again =
        ApiClient::connect_admin(&runtime).expect("Core remains running after adapter exit");
    let info_again = admin_again.admin_server_info().expect("admin server info");
    assert_eq!(info_again.server.library_id, library_id);
    if let (Some(first), Some(second)) = (first_pid, info_again.server.pid) {
        assert_eq!(first, second, "adapter must reuse the running Core");
    }
    guard.stop();
}

#[test]
fn stdio_library_rejects_running_core_for_another_library_without_cache_pollution() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (library_a, _) = init_library(temp.path(), "library-a");
    let (library_b, library_b_id) = init_library(temp.path(), "library-b");
    let runtime_root = temp.path().join("run-root");
    let state_root = temp.path().join("state-root");
    fs::create_dir_all(&runtime_root).expect("runtime root");
    let runtime = default_runtime_at(&runtime_root);

    let (mut core_b, mut admin_b) = start_core(
        &library_b,
        &runtime,
        &temp.path().join("library-b-core.log"),
        &[],
    );
    assert_eq!(
        admin_b
            .admin_server_info()
            .expect("Core B info")
            .server
            .library_id,
        library_b_id
    );

    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    command
        .env("SHIORI_LIBRARY_DIR", &library_a)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_default_runtime_env(&mut command, &runtime_root, &state_root);
    let output = command.output().expect("run shiori-mcp");
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("does not match the library served by Core"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains(library_a.to_string_lossy().as_ref()));
    assert!(!stderr.contains(library_b.to_string_lossy().as_ref()));
    assert!(
        token_cache_files(&state_root).is_empty(),
        "a mismatched Core must not persist an auto-session token for the configured library"
    );

    // A mismatched attempt must not stop or alter the Core serving the other library.
    assert_eq!(
        admin_b
            .admin_server_info()
            .expect("Core B still running")
            .server
            .library_id,
        library_b_id
    );
    drop(admin_b);
    core_b.stop();
}

#[test]
fn stdio_library_rejects_resources_after_core_switched_to_another_library() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (library_a, _) = init_library(temp.path(), "library-a");
    let (library_b, library_b_id) = init_library(temp.path(), "library-b");
    let runtime_root = temp.path().join("run-root");
    let state_root = temp.path().join("state-root");
    fs::create_dir_all(&runtime_root).expect("runtime root");
    let runtime = default_runtime_at(&runtime_root);
    let mut guard = AutoCoreGuard::new(&runtime);

    let env_strings = runtime_env_strings(&runtime_root, &state_root);
    let mut client = McpClient::start_with_library(&library_a, &ref_envs(&env_strings));
    let init = client.initialize();
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    assert!(!token_cache_files(&state_root).is_empty());

    // Replace the running Core with one serving a different library at the same runtime.
    guard.stop();
    let (_core_b, mut admin_b) = start_core(
        &library_b,
        &runtime,
        &temp.path().join("library-b-core.log"),
        &[],
    );
    assert_eq!(
        admin_b
            .admin_server_info()
            .expect("Core B info")
            .server
            .library_id,
        library_b_id
    );

    // Resource reads must verify the live session/library before touching the
    // new Core's content or previews.
    let resource = client.request(
        "resources/read",
        json!({ "uri": "shiori://preview/pv_0123456789abcdef0123456789abcdef" }),
    );
    let error = resource
        .get("error")
        .expect("resources/read must reject another library");
    let data = error.get("data").expect("ApiError data");
    assert_eq!(data["code"], json!("conflict"), "response: {resource}");
    assert_eq!(data["details"]["reason"], json!("library_mismatch"));
    assert_ne!(data["code"], json!("not_found"));
    assert!(token_cache_files(&state_root).is_empty());

    let listed = client.request("tools/list", json!({}));
    let error = listed
        .get("error")
        .expect("tools/list must reject another library");
    let data = error.get("data").expect("ApiError data");
    assert_eq!(data["code"], json!("conflict"), "response: {listed}");
    assert_eq!(data["details"]["reason"], json!("library_mismatch"));
    let _ = client.close_and_wait();
    drop(admin_b);
    // _core_b is stopped by CoreProc::drop.
}

#[test]
fn stdio_library_fixed_token_reports_unauthenticated_after_core_switch() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (library_a, _, token) = init_library_with_token(temp.path(), "library-a");
    let (library_b, library_b_id) = init_library(temp.path(), "library-b");
    let runtime_root = temp.path().join("run-root");
    let state_root = temp.path().join("state-root");
    fs::create_dir_all(&runtime_root).expect("runtime root");
    let runtime = default_runtime_at(&runtime_root);
    let mut guard = AutoCoreGuard::new(&runtime);

    let mut env_strings = runtime_env_strings(&runtime_root, &state_root);
    env_strings.push(("SHIORI_SESSION_TOKEN".to_string(), token));
    let mut client = McpClient::start_with_library(&library_a, &ref_envs(&env_strings));
    let init = client.initialize();
    assert!(init.get("error").is_none(), "initialize failed: {init}");

    guard.stop();
    let (_core_b, mut admin_b) = start_core(
        &library_b,
        &runtime,
        &temp.path().join("library-b-core.log"),
        &[],
    );
    assert_eq!(
        admin_b
            .admin_server_info()
            .expect("Core B info")
            .server
            .library_id,
        library_b_id
    );
    let listed = client.request("tools/list", json!({}));
    let error = listed
        .get("error")
        .expect("fixed token from another library must fail");
    let data = error.get("data").expect("ApiError data");
    assert_eq!(data["code"], json!("unauthenticated"), "response: {listed}");
    assert_eq!(data["details"]["reason"], json!("invalid_token"));
    let _ = client.close_and_wait();
    drop(admin_b);
}

#[test]
fn library_mode_custom_runtime_override_and_mismatch_hint() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (library, library_id) = init_library(temp.path(), "library");
    let custom_runtime = temp.path().join("custom-runtime");
    let (mut core_a, mut admin_a) = start_core(
        &library,
        &custom_runtime,
        &temp.path().join("library-core.log"),
        &[],
    );
    assert_eq!(
        admin_a
            .admin_server_info()
            .expect("Core A info")
            .server
            .library_id,
        library_id
    );

    let default_root = temp.path().join("default-run-root");
    let state_root = temp.path().join("state-root");
    fs::create_dir_all(&default_root).expect("default runtime root");
    let custom_runtime_text = custom_runtime.to_string_lossy().into_owned();

    // Matching the custom runtime lets library mode reuse that Core.
    let mut env_strings = runtime_env_strings(&default_root, &state_root);
    env_strings.push((
        "SHIORI_RUNTIME_DIR".to_string(),
        custom_runtime_text.clone(),
    ));
    let mut client = McpClient::start_with_library(&library, &ref_envs(&env_strings));
    let init = client.initialize();
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    let listed = client.request("tools/list", json!({}));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);
    let _ = client.close_and_wait();

    // Without the override library mode only probes the default runtime, hits
    // the library lock, and returns an actionable error instead of hanging silently.
    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    command
        .env("SHIORI_LIBRARY_DIR", &library)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_default_runtime_env(&mut command, &default_root, &state_root);
    let output = command.output().expect("run shiori-mcp");
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("custom runtime directory"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains(library.to_string_lossy().as_ref()));
    assert!(!stderr.contains(&custom_runtime_text));
    assert_eq!(
        admin_a
            .admin_server_info()
            .expect("custom-runtime Core still running")
            .server
            .library_id,
        library_id
    );
    drop(admin_a);
    core_a.stop();
}

#[test]
fn library_mode_validates_marker_and_requires_library_or_runtime() {
    let temp = tempfile::tempdir().expect("tempdir");
    let not_library = temp.path().join("not-library");
    fs::create_dir_all(&not_library).expect("create dir");

    let output = Command::new(sibling_bin("shiori-mcp"))
        .env_remove("SHIORI_LIBRARY_DIR")
        .env_remove("SHIORI_RUNTIME_DIR")
        .env_remove("SHIORI_SESSION_TOKEN")
        .stdin(Stdio::null())
        .output()
        .expect("run shiori-mcp");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("SHIORI_LIBRARY_DIR or SHIORI_RUNTIME_DIR"),
        "stderr: {stderr}"
    );
    assert!(output.stdout.is_empty());

    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    let output = command
        .env("SHIORI_LIBRARY_DIR", &not_library)
        .stdin(Stdio::null())
        .output()
        .expect("run shiori-mcp");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not a Shiori library"), "stderr: {stderr}");
    assert!(output.stdout.is_empty());
    assert!(!stderr.contains(not_library.to_string_lossy().as_ref()));

    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    let output = command
        .env("SHIORI_LIBRARY_DIR", "relative/library")
        .stdin(Stdio::null())
        .output()
        .expect("run shiori-mcp");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("must be absolute"), "stderr: {stderr}");

    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    let output = command
        .args(["--runtime-dir", ""])
        .stdin(Stdio::null())
        .output()
        .expect("run shiori-mcp");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--runtime-dir requires a path"),
        "stderr: {stderr}"
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn http_library_startup_failures_exit_without_ready_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (library_a, _) = init_library(temp.path(), "library-a");
    let (library_b, library_b_id) = init_library(temp.path(), "library-b");
    let runtime_root = temp.path().join("run-root");
    let state_root = temp.path().join("state-root");
    fs::create_dir_all(&runtime_root).expect("runtime root");
    let runtime = default_runtime_at(&runtime_root);
    let not_library = temp.path().join("not-library");
    fs::create_dir_all(&not_library).expect("not-library dir");

    let ready_invalid = temp.path().join("ready-invalid.json");
    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    command
        .args(["http", "--library"])
        .arg(&not_library)
        .arg("--listen")
        .arg("127.0.0.1:0")
        .arg("--ready-file")
        .arg(&ready_invalid)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_default_runtime_env(&mut command, &runtime_root, &state_root);
    let output = command.output().expect("run shiori-mcp http");
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(!ready_invalid.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not a Shiori library"), "stderr: {stderr}");
    assert!(!stderr.contains(not_library.to_string_lossy().as_ref()));

    let (mut core_b, mut admin_b) = start_core(
        &library_b,
        &runtime,
        &temp.path().join("library-b-core.log"),
        &[],
    );
    let ready_mismatch = temp.path().join("ready-mismatch.json");
    let mut command = Command::new(sibling_bin("shiori-mcp"));
    clear_mcp_env(&mut command);
    command
        .args(["http", "--library"])
        .arg(&library_a)
        .arg("--listen")
        .arg("127.0.0.1:0")
        .arg("--ready-file")
        .arg(&ready_mismatch)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_default_runtime_env(&mut command, &runtime_root, &state_root);
    let output = command.output().expect("run shiori-mcp http");
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!ready_mismatch.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("does not match the library served by Core"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains(library_a.to_string_lossy().as_ref()));
    assert_eq!(
        admin_b
            .admin_server_info()
            .expect("Core B still running")
            .server
            .library_id,
        library_b_id
    );
    drop(admin_b);
    core_b.stop();
}
