use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use shiori_api::{ApiClient, IssueSessionParams, PrincipalKind, PrincipalRef, SessionInfo};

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
        panic!("shiori-core binary not found at {}", candidate.display());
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

fn run_json(runtime: &Path, args: &[&str]) -> Value {
    parse_json(&run_shiori(runtime, args))
}

fn start_core(tmp: &Path) -> (PathBuf, PathBuf) {
    let library = tmp.join("library");
    let runtime = tmp.join("runtime");
    let library_str = library.to_string_lossy().into_owned();
    let started = run_json(
        &runtime,
        &["core", "start", "--library", &library_str, "--json"],
    );
    assert_eq!(started["started"], json!(true));
    (library, runtime)
}

#[test]
fn cli_approval_policy_request_decide_execute_and_revoke() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_, runtime) = start_core(tmp.path());
    let admin = ApiClient::connect_admin(&runtime).expect("connect admin");
    let mut admin = admin;
    let session: shiori_api::IssueSessionResult = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "cli-approval-target".to_string(),
                display_name: None,
            },
            adapter: "cli".to_string(),
            client_name: None,
            tier: Some(shiori_api::CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(86400),
            quota: None,
        })
        .expect("issue target session");
    let session_id = session.session.session_id.clone();

    let policy = run_json(&runtime, &["approval", "policy", "get", "--json"]);
    assert_eq!(policy["bulk_delete_threshold"], json!(10));
    assert_eq!(policy["approval_ttl_seconds"], json!(3600));
    assert_eq!(policy["restricted_field_approval"], json!(true));
    assert_eq!(policy["max_pending_per_session"], json!(20));

    let updated = run_json(
        &runtime,
        &[
            "approval",
            "policy",
            "set",
            "--bulk-delete-threshold",
            "3",
            "--approval-ttl-seconds",
            "120",
            "--restricted-field-approval",
            "false",
            "--max-pending-per-session",
            "5",
            "--json",
        ],
    );
    assert_eq!(updated["bulk_delete_threshold"], json!(3));
    assert_eq!(updated["approval_ttl_seconds"], json!(120));
    assert_eq!(updated["restricted_field_approval"], json!(false));
    assert_eq!(updated["max_pending_per_session"], json!(5));
    assert!(updated["updated_at"].is_string());

    // Request session.set_tier through admin channel (admin requester).
    let params = json!({"session_id": session_id, "tier": "metadata_write"}).to_string();
    let requested = run_json(
        &runtime,
        &[
            "approval",
            "request",
            "--action",
            "session.set_tier",
            "--params",
            &params,
            "--json",
        ],
    );
    let approval_id = requested["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    assert_eq!(requested["status"], json!("pending"));
    assert_eq!(requested["action"], json!("session.set_tier"));
    assert_eq!(requested["requester"]["kind"], json!("admin"));
    assert_eq!(requested["target_session_id"], json!(session_id));

    let fetched = run_json(
        &runtime,
        &["approval", "get", "--approval-id", &approval_id, "--json"],
    );
    assert_eq!(fetched["approval_id"], json!(approval_id));

    let listed = run_json(
        &runtime,
        &[
            "approval",
            "list",
            "--status",
            "pending",
            "--action",
            "session.set_tier",
            "--session",
            &session_id,
            "--json",
        ],
    );
    assert_eq!(listed["approvals"].as_array().unwrap().len(), 1);
    assert_eq!(listed["approvals"][0]["approval_id"], json!(approval_id));

    let decided = run_json(
        &runtime,
        &[
            "approval",
            "decide",
            "--approval-id",
            &approval_id,
            "--decision",
            "approve",
            "--reason",
            "ok",
            "--json",
        ],
    );
    assert_eq!(decided["status"], json!("approved"));

    let executed = run_json(
        &runtime,
        &[
            "approval",
            "execute",
            "--approval-id",
            &approval_id,
            "--idempotency-key",
            "cli-exec-1",
            "--json",
        ],
    );
    assert_eq!(executed["status"], json!("consumed"));
    assert_eq!(executed["action"], json!("session.set_tier"));
    assert_eq!(
        executed["result"]["session"]["tier"],
        json!("metadata_write")
    );

    // Revoke flow on another request.
    let second = run_json(
        &runtime,
        &[
            "approval",
            "request",
            "--action",
            "session.set_tier",
            "--params",
            &json!({"session_id": session_id, "tier": "full_content_write"}).to_string(),
            "--json",
        ],
    );
    let second_id = second["approval_id"]
        .as_str()
        .expect("second id")
        .to_string();
    let revoked = run_json(
        &runtime,
        &[
            "approval",
            "revoke",
            "--approval-id",
            &second_id,
            "--reason",
            "done",
            "--json",
        ],
    );
    assert_eq!(revoked["status"], json!("revoked"));

    // CLI error surfaces approval fields from Core (admin cannot request
    // assets.trash approval -> approval_not_required).
    let output = run_shiori(
        &runtime,
        &[
            "approval",
            "request",
            "--action",
            "assets.trash",
            "--params",
            "{\"items\":[{\"asset_id\":\"x\"}]}",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("approval_not_required"), "{stderr}");

    // Text output works too.
    let output = run_shiori(&runtime, &["approval", "policy", "get"]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("bulk_delete_threshold=3"));

    // Output root add via approval request executes through the admin channel.
    let out_dir = tmp.path().join("cli-out");
    fs::create_dir_all(&out_dir).expect("out dir");
    let add_req = run_json(
        &runtime,
        &[
            "approval",
            "request",
            "--action",
            "output_root.add",
            "--params",
            &json!({"path": out_dir.to_string_lossy(), "label": "cli"}).to_string(),
            "--json",
        ],
    );
    let add_id = add_req["approval_id"].as_str().expect("add id").to_string();
    run_json(
        &runtime,
        &[
            "approval",
            "decide",
            "--approval-id",
            &add_id,
            "--decision",
            "approve",
            "--json",
        ],
    );
    let add_exec = run_json(
        &runtime,
        &["approval", "execute", "--approval-id", &add_id, "--json"],
    );
    assert_eq!(add_exec["result"]["root"]["label"], json!("cli"));

    // Ensure session type import is used on Windows builds too.
    let _: SessionInfo = session.session;
    let _ = run_shiori(&runtime, &["core", "stop", "--json"]);
}
