use super::support::*;
use super::*;

#[test]
fn workspaces_are_isolated_by_tenant_and_reject_cross_tenant_libraries() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let alpha_core = Core::start(tmp.path(), "alpha");
    let beta_core = Core::start(tmp.path(), "beta");
    add_library(&hub_dir, "alpha", "main", &alpha_core);
    add_library(&hub_dir, "beta", "beta-main", &beta_core);
    let alpha_id = alpha_core.library_id();
    let beta_id = beta_core.library_id();

    let alpha_ws = workspace_json_env(
        &hub_dir,
        "alpha",
        &[
            "create",
            "shared",
            "--name",
            "Alpha Workspace",
            "--libraries",
            "main",
        ],
    );
    assert_eq!(alpha_ws["workspace"]["tenant_id"], json!("alpha"));
    assert_eq!(alpha_ws["workspace"]["default_library"], json!("main"));
    assert_eq!(
        alpha_ws["workspace"]["libraries"],
        json!([{ "library_alias": "main", "library_id": alpha_id }])
    );

    // The same workspace id is scoped per tenant and may describe another
    // tenant's own libraries.
    let beta_ws = workspace_json_env(
        &hub_dir,
        "beta",
        &[
            "create",
            "shared",
            "--libraries",
            "beta-main",
            "--default",
            "beta-main",
        ],
    );
    assert_eq!(beta_ws["workspace"]["tenant_id"], json!("beta"));
    assert_eq!(
        beta_ws["workspace"]["libraries"],
        json!([{ "library_alias": "beta-main", "library_id": beta_id }])
    );

    let alpha_list = workspace_json_env(&hub_dir, "alpha", &["list"]);
    assert_eq!(alpha_list["workspaces"].as_array().unwrap().len(), 1);
    assert_eq!(alpha_list["workspaces"][0]["tenant_id"], json!("alpha"));
    let beta_list = workspace_json_env(&hub_dir, "beta", &["list"]);
    assert_eq!(beta_list["workspaces"].as_array().unwrap().len(), 1);
    assert_eq!(beta_list["workspaces"][0]["tenant_id"], json!("beta"));

    // Another tenant cannot see or mutate a workspace it does not own.
    let gamma_list = workspace_json_env(&hub_dir, "gamma", &["list"]);
    assert_eq!(gamma_list["workspaces"], json!([]));
    let gamma_get = workspace_failed_output(&hub_dir, "gamma", &["get", "shared"]);
    assert_eq!(gamma_get.status.code(), Some(1));
    let gamma_err = String::from_utf8_lossy(&gamma_get.stderr);
    assert!(gamma_err.contains("workspace_not_found"), "{gamma_err}");
    let gamma_status = workspace_failed_output(&hub_dir, "gamma", &["status", "shared"]);
    assert_eq!(gamma_status.status.code(), Some(1));

    // Cross-tenant libraries are rejected by resolution as out_of_scope (exit 2).
    let alpha_cross = workspace_failed_output(
        &hub_dir,
        "alpha",
        &["create", "ws-cross", "--libraries", "beta-main"],
    );
    assert_eq!(alpha_cross.status.code(), Some(2));
    let alpha_cross_err = String::from_utf8_lossy(&alpha_cross.stderr);
    assert!(
        alpha_cross_err.contains("out_of_scope"),
        "{alpha_cross_err}"
    );

    let beta_cross = workspace_failed_output(
        &hub_dir,
        "beta",
        &[
            "update",
            "shared",
            "--libraries",
            "main",
            "--default",
            "main",
        ],
    );
    assert_eq!(beta_cross.status.code(), Some(2));
    let beta_cross_err = String::from_utf8_lossy(&beta_cross.stderr);
    assert!(beta_cross_err.contains("out_of_scope"), "{beta_cross_err}");

    // Failed cross-tenant updates leave the workspace untouched.
    let beta_after = workspace_json_env(&hub_dir, "beta", &["get", "shared"]);
    assert_eq!(
        beta_after["workspace"]["libraries"],
        json!([{ "library_alias": "beta-main", "library_id": beta_id }])
    );

    // Library removal protection is tenant-scoped: each tenant's workspace
    // protects that tenant's library.
    let alpha_blocked = hub_raw_env(&hub_dir, "alpha", &["library", "remove", "--alias", "main"]);
    assert!(!alpha_blocked.status.success());
    let alpha_blocked_err = String::from_utf8_lossy(&alpha_blocked.stderr);
    assert!(
        alpha_blocked_err.contains("workspace_reference"),
        "{alpha_blocked_err}"
    );
    let beta_blocked = hub_raw_env(
        &hub_dir,
        "beta",
        &["library", "remove", "--alias", "beta-main"],
    );
    assert!(!beta_blocked.status.success());
    assert!(String::from_utf8_lossy(&beta_blocked.stderr).contains("workspace_reference"));

    // Deleting alpha's workspace releases alpha's library without affecting beta.
    workspace_json_env(&hub_dir, "alpha", &["delete", "shared"]);
    let alpha_removed = hub_json_env(&hub_dir, "alpha", &["library", "remove", "--alias", "main"]);
    assert_eq!(alpha_removed["removed"], json!(true));
    let beta_still = workspace_json_env(&hub_dir, "beta", &["get", "shared"]);
    assert_eq!(beta_still["workspace"]["id"], json!("shared"));
    let beta_blocked_again = hub_raw_env(
        &hub_dir,
        "beta",
        &["library", "remove", "--alias", "beta-main"],
    );
    assert!(!beta_blocked_again.status.success());

    // Audit entries carry the owning tenant id.
    let state: Value =
        serde_json::from_slice(&fs::read(hub_dir.join("hub.json")).expect("hub state"))
            .expect("parse hub state");
    let created_tenants: Vec<String> = state["audit"]
        .as_array()
        .expect("audit")
        .iter()
        .filter(|entry| entry["op"] == json!("workspace.created"))
        .filter_map(|entry| entry["tenant_id"].as_str().map(str::to_string))
        .collect();
    assert!(
        created_tenants.contains(&"alpha".to_string()),
        "{created_tenants:?}"
    );
    assert!(
        created_tenants.contains(&"beta".to_string()),
        "{created_tenants:?}"
    );
}
