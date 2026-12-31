use super::support::*;
use super::*;

#[test]
fn workspace_cli_help_and_usage_errors() {
    let cases: &[(&[&str], &[&str])] = &[
        (
            &["workspace", "--help"],
            &["list", "get", "create", "update", "delete", "status"],
        ),
        (
            &["workspace", "create", "--help"],
            &["--id", "--name", "--libraries", "--default"],
        ),
        (
            &["workspace", "update", "--help"],
            &["--workspace", "--name", "--libraries", "--default"],
        ),
        (&["workspace", "get", "--help"], &["--workspace"]),
        (&["workspace", "delete", "--help"], &["--workspace"]),
        (&["workspace", "status", "--help"], &["--workspace"]),
        (&["workspace", "list", "--help"], &["List workspaces"]),
    ];
    for (args, expected) in cases {
        let output = run_raw(args);
        assert!(
            output.status.success(),
            "help failed for {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        for token in *expected {
            assert!(
                stdout.contains(token),
                "{args:?} help missing {token}: {stdout}"
            );
        }
    }

    let top = run_raw(&["--help"]);
    assert!(top.status.success());
    assert!(
        String::from_utf8_lossy(&top.stdout).contains("workspace"),
        "top-level help must list the workspace command"
    );

    let missing_libraries = run_raw(&["workspace", "create", "--id", "ws-1"]);
    assert_eq!(missing_libraries.status.code(), Some(2));
    let missing_id = run_raw(&["workspace", "create", "--libraries", "main"]);
    assert_eq!(missing_id.status.code(), Some(2));
    let missing_workspace = run_raw(&["workspace", "get"]);
    assert_eq!(missing_workspace.status.code(), Some(2));
    let missing_update_target = run_raw(&["workspace", "update", "--name", "Renamed"]);
    assert_eq!(missing_update_target.status.code(), Some(2));
}

#[test]
fn workspace_cli_validation_errors_exit_two_without_writing_state() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");

    let bad_id = workspace_failed_output(
        &hub_dir,
        "default",
        &["create", "--id", "bad id", "--libraries", "main"],
    );
    assert_eq!(bad_id.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&bad_id.stderr);
    assert!(stderr.contains("invalid_workspace_id"), "{stderr}");

    let bad_tenant = workspace_raw_args(&hub_dir, "bad tenant", true, &["list"]);
    assert_eq!(bad_tenant.status.code(), Some(2));

    let empty_name = workspace_failed_output(
        &hub_dir,
        "default",
        &[
            "create",
            "--id",
            "ws-1",
            "--name",
            "   ",
            "--libraries",
            "main",
        ],
    );
    assert_eq!(empty_name.status.code(), Some(2));

    let missing_library = workspace_failed_output(
        &hub_dir,
        "default",
        &["create", "--id", "ws-1", "--libraries", "does-not-exist"],
    );
    assert_eq!(missing_library.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing_library.stderr);
    assert!(stderr.contains("unknown_library"), "{stderr}");

    // Rejected commands leave no workspace behind in hub state.
    let list = workspace_json(&hub_dir, &["list"]);
    assert_eq!(list["workspaces"], json!([]));
    assert!(!hub_dir.join("hub.json").exists());
}
