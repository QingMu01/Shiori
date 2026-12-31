use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::support::*;

fn write_hub_state(hub_dir: &Path, value: &Value) {
    fs::create_dir_all(hub_dir).expect("hub dir");
    fs::write(
        hub_dir.join("hub.json"),
        serde_json::to_vec_pretty(value).expect("hub json"),
    )
    .expect("write hub state");
}

#[test]
fn workspace_startup_rejects_conflicts_unknown_and_invalid_hub_state() {
    let fixture = WorkspaceFixture::setup();
    let hub_dir = fixture.hub_dir.to_str().expect("hub utf8");
    let library = fixture.a.library_dir();
    let runtime = fixture.a.runtime_dir();
    let token = "shiori_018f4c2a-0000-7000-8000-0000000000aa_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    type ConflictCase<'a> = (Vec<&'a str>, Vec<(&'a str, &'a str)>);
    let conflict_cases: Vec<ConflictCase> = vec![
        (
            vec![
                "--workspace",
                "ws-main",
                "--hub-dir",
                hub_dir,
                "--library",
                &library,
            ],
            vec![],
        ),
        (
            vec![
                "--workspace",
                "ws-main",
                "--hub-dir",
                hub_dir,
                "--runtime-dir",
                &runtime,
            ],
            vec![],
        ),
        (
            vec!["--workspace", "ws-main", "--hub-dir", hub_dir],
            vec![("SHIORI_LIBRARY_DIR", library.as_str())],
        ),
        (
            vec!["--workspace", "ws-main", "--hub-dir", hub_dir],
            vec![("SHIORI_RUNTIME_DIR", runtime.as_str())],
        ),
        (
            vec!["--workspace", "ws-main", "--hub-dir", hub_dir],
            vec![("SHIORI_SESSION_TOKEN", token)],
        ),
        (
            vec!["--library", &library, "--hub-dir", hub_dir],
            vec![("SHIORI_WORKSPACE", "ws-main")],
        ),
    ];
    for (args, envs) in conflict_cases {
        let output = run_mcp_raw(&args, &envs);
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        assert!(output.stdout.is_empty(), "stdout must be empty");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains(token), "token leaked: {stderr}");
        assert!(!stderr.contains(&library), "library path leaked: {stderr}");
        assert!(!stderr.contains(hub_dir), "hub path leaked: {stderr}");
    }

    // Missing workspace id / hub-dir without workspace mode are config errors.
    for (args, envs) in [
        (vec!["--hub-dir", hub_dir], vec![]),
        (vec!["--workspace"], vec![]),
        (vec!["--workspace=", "--hub-dir", hub_dir], vec![]),
    ] {
        let output = run_mcp_raw(&args, &envs);
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        assert!(output.stdout.is_empty());
    }
    let output = run_mcp_raw(&[], &[("SHIORI_WORKSPACE", "ws-main")]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());

    // Unknown workspace exits 2 without echoing hub/library paths.
    let output = run_mcp_raw(&["--workspace", "ws-missing", "--hub-dir", hub_dir], &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(hub_dir), "hub path leaked: {stderr}");

    // Corrupt and future-schema hub states exit 2.
    let bad_root = tempfile::tempdir().expect("bad hub tmp");
    let corrupt = bad_root.path().join("corrupt");
    fs::create_dir_all(&corrupt).expect("corrupt dir");
    fs::write(corrupt.join("hub.json"), b"{not valid json").expect("write corrupt");
    let output = run_mcp_raw(
        &[
            "--workspace",
            "ws-main",
            "--hub-dir",
            corrupt.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());

    let future = bad_root.path().join("future");
    write_hub_state(
        &future,
        &json!({
            "schema_version": 99,
            "principal": { "kind": "ai", "id": "hub-client" },
            "updated_at": "2026-12-30T00:00:00Z"
        }),
    );
    let output = run_mcp_raw(
        &[
            "--workspace",
            "ws-main",
            "--hub-dir",
            future.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());

    // Same validation applies to HTTP startup; no listener or ready-file is created.
    let ready = bad_root.path().join("http-ready.json");
    let output = run_mcp_raw(
        &[
            "http",
            "--workspace",
            "ws-main",
            "--hub-dir",
            hub_dir,
            "--library",
            &library,
            "--listen",
            "127.0.0.1:0",
            "--ready-file",
            ready.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(
        !ready.exists(),
        "ready file must not be written on config error"
    );
    let output = run_mcp_raw(
        &[
            "http",
            "--workspace",
            "ws-missing",
            "--hub-dir",
            hub_dir,
            "--listen",
            "127.0.0.1:0",
            "--ready-file",
            ready.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(!ready.exists());

    drop(fixture);
}

#[test]
fn workspace_startup_succeeds_when_a_library_is_offline() {
    let mut fixture = WorkspaceFixture::setup();
    fixture.b.ws.stop_core();
    let mut client = fixture.start_mcp();
    let init = client.initialize();
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    let instructions = init["result"]["instructions"]
        .as_str()
        .expect("instructions");
    assert!(
        instructions.contains("workspace"),
        "workspace instructions missing boundary: {instructions}"
    );
    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);

    // The still-online default library works while the other is offline.
    let response = client.tools_call("search_assets", json!({ "query": "Hero" }));
    assert_eq!(
        response["result"]["isError"],
        json!(false),
        "search failed: {response}"
    );
    assert_eq!(
        response["result"]["structuredContent"]["library_alias"],
        json!("core-a")
    );
    let status = client.close_and_wait();
    assert!(status.success(), "stdio should exit cleanly: {status}");
    drop(fixture);
}
