use super::support::*;
use super::*;

#[test]
fn workspace_cli_crud_validation_status_and_library_remove_protection() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let main_core = Core::start(tmp.path(), "alpha-main");
    let mut extra_core = Core::start(tmp.path(), "alpha-extra");
    add_library(&hub_dir, "default", "main", &main_core);
    add_library(&hub_dir, "default", "extra", &extra_core);
    let main_id = main_core.library_id();
    let extra_id = extra_core.library_id();

    // Create: trimmed name, comma-separated libraries, explicit default.
    let created = workspace_json(
        &hub_dir,
        &[
            "create",
            "ws-demo",
            "--name",
            "  Demo Work  ",
            "--libraries",
            "main,extra",
            "--default",
            "extra",
        ],
    );
    let workspace = &created["workspace"];
    assert_eq!(workspace["id"], json!("ws-demo"));
    assert_eq!(workspace["name"], json!("Demo Work"));
    assert_eq!(workspace["tenant_id"], json!("default"));
    assert_eq!(workspace["default_library"], json!("extra"));
    assert_eq!(
        workspace["libraries"],
        json!([
            { "library_alias": "main", "library_id": main_id },
            { "library_alias": "extra", "library_id": extra_id },
        ])
    );
    let created_at = workspace["created_at"]
        .as_str()
        .expect("created_at")
        .to_string();
    assert!(workspace["updated_at"].is_string());

    // Duplicate create is a conflict (exit 1), bad specs are validation errors (exit 2).
    let duplicate = workspace_failed_output(
        &hub_dir,
        "default",
        &["create", "ws-demo", "--libraries", "main"],
    );
    assert_eq!(duplicate.status.code(), Some(1));
    let duplicate_err = String::from_utf8_lossy(&duplicate.stderr);
    assert!(
        duplicate_err.contains("workspace_exists"),
        "{duplicate_err}"
    );

    let duplicate_library = workspace_failed_output(
        &hub_dir,
        "default",
        &["create", "ws-dup", "--libraries", "main,lib-not-there"],
    );
    assert_eq!(duplicate_library.status.code(), Some(2));
    let duplicate_lib_err = String::from_utf8_lossy(&duplicate_library.stderr);
    assert!(
        duplicate_lib_err.contains("unknown_library"),
        "{duplicate_lib_err}"
    );

    let duplicate_spec = workspace_failed_output(
        &hub_dir,
        "default",
        &["create", "ws-dup", "--libraries", "main,main"],
    );
    assert_eq!(duplicate_spec.status.code(), Some(2));
    let duplicate_spec_err = String::from_utf8_lossy(&duplicate_spec.stderr);
    assert!(
        duplicate_spec_err.contains("duplicate_library"),
        "{duplicate_spec_err}"
    );

    let bad_default = workspace_failed_output(
        &hub_dir,
        "default",
        &[
            "create",
            "ws-dup",
            "--libraries",
            "main",
            "--default",
            "extra",
        ],
    );
    assert_eq!(bad_default.status.code(), Some(2));
    let bad_default_err = String::from_utf8_lossy(&bad_default.stderr);
    assert!(
        bad_default_err.contains("default_library_not_member"),
        "{bad_default_err}"
    );

    // List/get (JSON and human output).
    let listed = workspace_json(&hub_dir, &["list"]);
    assert_eq!(listed["workspaces"].as_array().unwrap().len(), 1);
    assert_eq!(listed["workspaces"][0]["id"], json!("ws-demo"));
    let human_list = workspace_raw_args(&hub_dir, "default", false, &["list"]);
    assert!(human_list.status.success());
    let stdout = String::from_utf8_lossy(&human_list.stdout);
    assert!(
        stdout.contains("ws-demo") && stdout.contains("Demo Work"),
        "{stdout}"
    );

    let fetched = workspace_json(&hub_dir, &["get", "ws-demo"]);
    assert_eq!(fetched["workspace"]["id"], json!("ws-demo"));
    let human_get = workspace_raw_args(&hub_dir, "default", false, &["get", "ws-demo"]);
    assert!(String::from_utf8_lossy(&human_get.stdout).contains("default=extra"));
    let missing_get = workspace_failed_output(&hub_dir, "default", &["get", "ws-missing"]);
    assert_eq!(missing_get.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing_get.stderr).contains("workspace_not_found"));

    // Flag forms (--workspace/--id) remain accepted as aliases of the positional ID.
    let fetched_via_flag = workspace_json(&hub_dir, &["get", "--workspace", "ws-demo"]);
    assert_eq!(fetched_via_flag["workspace"]["id"], json!("ws-demo"));
    let created_via_flag = workspace_json(
        &hub_dir,
        &["create", "--id", "ws-flag", "--libraries", "main"],
    );
    assert_eq!(created_via_flag["workspace"]["id"], json!("ws-flag"));
    let deleted_via_positional = workspace_json(&hub_dir, &["delete", "ws-flag"]);
    assert_eq!(deleted_via_positional["deleted"], json!(true));

    // Status probes live libraries.
    let status = workspace_json(&hub_dir, &["status", "ws-demo"]);
    assert_eq!(status["workspace_id"], json!("ws-demo"));
    assert_eq!(status["default_library"], json!("extra"));
    let libraries = status["libraries"].as_array().expect("libraries");
    assert_eq!(libraries.len(), 2);
    assert_eq!(libraries[0]["alias"], json!("main"));
    assert_eq!(libraries[0]["library_id"], json!(main_id));
    assert_eq!(libraries[0]["default"], json!(false));
    assert_eq!(libraries[0]["online"], json!(true));
    assert_eq!(libraries[0]["matches_registration"], json!(true));
    assert_eq!(libraries[0]["served_library_id"], json!(main_id));
    assert_eq!(libraries[0]["schema_version"], json!(23));
    assert_eq!(libraries[1]["alias"], json!("extra"));
    assert_eq!(libraries[1]["default"], json!(true));
    assert_eq!(libraries[1]["online"], json!(true));
    let human_status = workspace_raw_args(&hub_dir, "default", false, &["status", "ws-demo"]);
    let status_stdout = String::from_utf8_lossy(&human_status.stdout);
    assert!(
        status_stdout.contains("online") && status_stdout.contains("default=true"),
        "{status_stdout}"
    );

    // Offline member: stop the extra Core and confirm status reports it offline
    // while the live member stays online.
    extra_core.stop();
    let offline_status = workspace_json(&hub_dir, &["status", "ws-demo"]);
    let offline_libraries = offline_status["libraries"].as_array().expect("libraries");
    assert_eq!(offline_libraries.len(), 2);
    assert_eq!(offline_libraries[0]["alias"], json!("main"));
    assert_eq!(offline_libraries[0]["online"], json!(true));
    assert_eq!(offline_libraries[1]["alias"], json!("extra"));
    assert_eq!(offline_libraries[1]["default"], json!(true));
    assert_eq!(offline_libraries[1]["online"], json!(false));
    assert_eq!(offline_libraries[1]["error_code"], json!("library_offline"));
    let human_offline = workspace_raw_args(&hub_dir, "default", false, &["status", "ws-demo"]);
    let offline_stdout = String::from_utf8_lossy(&human_offline.stdout);
    assert!(offline_stdout.contains("offline"), "{offline_stdout}");

    // Library remove is blocked while a workspace references the library.
    let blocked = hub_raw_env(
        &hub_dir,
        "default",
        &["library", "remove", "--alias", "main"],
    );
    assert!(!blocked.status.success());
    let blocked_err = String::from_utf8_lossy(&blocked.stderr);
    assert!(
        blocked_err.contains("workspace_reference") && blocked_err.contains("ws-demo"),
        "{blocked_err}"
    );
    let after_blocked = hub_json_env(&hub_dir, "default", &["library", "list"]);
    assert_eq!(after_blocked["libraries"].as_array().unwrap().len(), 2);

    // Update name only preserves libraries/default/created_at and bumps updated_at.
    let renamed = workspace_json(&hub_dir, &["update", "ws-demo", "--name", "Renamed Work"]);
    assert_eq!(renamed["workspace"]["name"], json!("Renamed Work"));
    assert_eq!(renamed["workspace"]["default_library"], json!("extra"));
    assert_eq!(
        renamed["workspace"]["libraries"].as_array().unwrap().len(),
        2
    );
    assert_eq!(renamed["workspace"]["created_at"], json!(created_at));

    // Replacing libraries without a valid default is rejected and leaves state unchanged.
    let dropped_default = workspace_failed_output(
        &hub_dir,
        "default",
        &["update", "ws-demo", "--libraries", "main"],
    );
    assert_eq!(dropped_default.status.code(), Some(2));
    let dropped_err = String::from_utf8_lossy(&dropped_default.stderr);
    assert!(
        dropped_err.contains("default_library_not_member"),
        "{dropped_err}"
    );

    let updated = workspace_json(
        &hub_dir,
        &[
            "update",
            "ws-demo",
            "--libraries",
            "main",
            "--default",
            "main",
        ],
    );
    assert_eq!(updated["workspace"]["default_library"], json!("main"));
    assert_eq!(
        updated["workspace"]["libraries"],
        json!([{ "library_alias": "main", "library_id": main_id }])
    );
    assert_eq!(updated["workspace"]["created_at"], json!(created_at));

    // Extra is no longer referenced after the update, so it can be removed.
    let removed_extra = hub_json_env(
        &hub_dir,
        "default",
        &["library", "remove", "--alias", "extra"],
    );
    assert_eq!(removed_extra["removed"], json!(true));

    // Deleting the workspace releases the remaining library.
    let deleted = workspace_json(&hub_dir, &["delete", "ws-demo"]);
    assert_eq!(deleted["workspace_id"], json!("ws-demo"));
    assert_eq!(deleted["deleted"], json!(true));
    let delete_again = workspace_failed_output(&hub_dir, "default", &["delete", "ws-demo"]);
    assert_eq!(delete_again.status.code(), Some(1));
    let removed_main = hub_json_env(
        &hub_dir,
        "default",
        &["library", "remove", "--alias", "main"],
    );
    assert_eq!(removed_main["removed"], json!(true));

    // Audit trail records workspace lifecycle without token material.
    let state: Value =
        serde_json::from_slice(&fs::read(hub_dir.join("hub.json")).expect("hub state"))
            .expect("parse hub state");
    let ops: Vec<&str> = state["audit"]
        .as_array()
        .expect("audit")
        .iter()
        .filter_map(|entry| entry["op"].as_str())
        .collect();
    for expected in [
        "workspace.created",
        "workspace.updated",
        "workspace.deleted",
    ] {
        assert!(
            ops.contains(&expected),
            "missing audit op {expected}: {ops:?}"
        );
    }
    let audit_text = state["audit"].to_string();
    assert!(!audit_text.contains("admin_token"), "{audit_text}");
    let _ = Hub::with_tenant(&hub_dir, "default")
        .workspace_get("ws-demo")
        .is_err();
}
