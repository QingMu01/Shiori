use super::support::*;
use super::*;

fn assert_remote_tcp_routing(
    hub_dir: &Path,
    alpha: &Core,
    beta: &Core,
    shared_a: &ImportedAsset,
    shared_b: &ImportedAsset,
    alpha_envs: &[(&str, &str)],
) {
    // Remote TCP routing: asset/preview/content reads through the hub.
    let asset_get = hub_json_env(
        hub_dir,
        "alpha",
        &[
            "asset",
            "get",
            "--library",
            "main",
            "--asset-id",
            &shared_a.asset_id,
        ],
        alpha_envs,
    );
    assert_eq!(asset_get["library_alias"], json!("main"));
    assert_eq!(asset_get["library_id"], json!(alpha.library_id()));
    assert_eq!(
        asset_get["items"][0]["asset"]["asset_id"],
        json!(shared_a.asset_id)
    );
    let preview = hub_json_env(
        hub_dir,
        "alpha",
        &[
            "preview",
            "get",
            "--library",
            "main",
            "--asset-id",
            &shared_a.asset_id,
            "--kind",
            "contact_sheet",
        ],
        alpha_envs,
    );
    let preview_id = preview["preview_id"]
        .as_str()
        .expect("preview id")
        .to_string();
    let preview_read = hub_json_env(
        hub_dir,
        "alpha",
        &[
            "preview",
            "read",
            "--library",
            "main",
            "--preview-id",
            &preview_id,
        ],
        alpha_envs,
    );
    assert!(preview_read["byte_length"].as_u64().unwrap() > 0);
    let content_read = hub_json_env(
        hub_dir,
        "alpha",
        &[
            "content",
            "read",
            "--library",
            "main",
            "--asset-id",
            &shared_a.asset_id,
        ],
        alpha_envs,
    );
    assert_eq!(content_read["library_id"], json!(alpha.library_id()));
    assert!(content_read["bytes_returned"].as_u64().unwrap() > 0);
    // Beta via descriptor + token file.
    let beta_content = hub_json(
        hub_dir,
        "beta",
        &[
            "content",
            "read",
            "--library",
            "main",
            "--asset-id",
            &shared_b.asset_id,
        ],
    );
    assert_eq!(beta_content["library_id"], json!(beta.library_id()));
    assert!(beta_content["bytes_returned"].as_u64().unwrap() > 0);
    // Alpha cannot route to beta's asset under its own main library.
    let alpha_missing_beta = hub_failure_env(
        hub_dir,
        "alpha",
        &[
            "asset",
            "get",
            "--library",
            "main",
            "--asset-id",
            &shared_b.asset_id,
        ],
        alpha_envs,
    );
    assert!(
        alpha_missing_beta.contains("not_found"),
        "{alpha_missing_beta}"
    );
}

fn assert_tenant_management_and_transfer_quota(
    hub_dir: &Path,
    beta: &Core,
    shared_b: &ImportedAsset,
    alpha_only: &ImportedAsset,
    alpha_envs: &[(&str, &str)],
    beta_envs: &[(&str, &str)],
) {
    // Tenant management: get/list/quota validation and max_libraries.
    let tenant_get = hub_json_env(hub_dir, "alpha", &["tenant", "get"], alpha_envs);
    assert_eq!(tenant_get["tenant_id"], json!("alpha"));
    assert_eq!(tenant_get["libraries"], json!(2));
    let all_tenants = hub_json_env(hub_dir, "alpha", &["tenant", "list", "--all"], alpha_envs);
    tenant_entry(&all_tenants, "alpha");
    tenant_entry(&all_tenants, "beta");
    let own_tenants = hub_json_env(hub_dir, "alpha", &["tenant", "list"], alpha_envs);
    assert_eq!(own_tenants["tenants"].as_array().unwrap().len(), 1);
    assert_eq!(own_tenants["tenants"][0]["tenant_id"], json!("alpha"));
    let bad_quota = hub_failure_env(
        hub_dir,
        "alpha",
        &["tenant", "set-quota", "--max-libraries", "0"],
        alpha_envs,
    );
    assert!(bad_quota.contains("out_of_range"), "{bad_quota}");
    let quota_set = hub_json_env(
        hub_dir,
        "alpha",
        &[
            "tenant",
            "set-quota",
            "--max-libraries",
            "2",
            "--max-transfer-bytes",
            "10000000",
        ],
        alpha_envs,
    );
    assert_eq!(quota_set["quota"]["max_libraries"], json!(2));
    assert_eq!(quota_set["quota"]["max_transfer_bytes"], json!(10000000));
    let quota_hit = hub_failure_env(
        hub_dir,
        "alpha",
        &[
            "library",
            "add",
            "--alias",
            "overflow",
            "--library",
            &beta.library.to_string_lossy(),
            "--runtime-dir",
            &beta.runtime.to_string_lossy(),
        ],
        alpha_envs,
    );
    assert!(quota_hit.contains("quota_exceeded"), "{quota_hit}");
    assert!(quota_hit.contains("max_libraries"), "{quota_hit}");
    let alpha_after_quota = hub_json_env(hub_dir, "alpha", &["library", "list"], alpha_envs);
    assert_eq!(alpha_after_quota["libraries"].as_array().unwrap().len(), 2);
    let beta_after_quota = hub_json(hub_dir, "beta", &["library", "list"]);
    assert_eq!(beta_after_quota["libraries"].as_array().unwrap().len(), 1);

    // Cross-tenant transfer rejected.
    let cross_transfer = hub_failure_env(
        hub_dir,
        "beta",
        &[
            "transfer",
            "plan",
            "--source",
            "main",
            "--target",
            "second",
            "--asset-id",
            &shared_b.asset_id,
        ],
        beta_envs,
    );
    assert!(cross_transfer.contains("out_of_scope"), "{cross_transfer}");

    // Transfer quota: plan and commit are blocked above max_transfer_bytes.
    let transfer_plan = hub_json_env(
        hub_dir,
        "alpha",
        &[
            "transfer",
            "plan",
            "--source",
            "main",
            "--target",
            "second",
            "--asset-id",
            &alpha_only.asset_id,
        ],
        alpha_envs,
    );
    let transfer_id = transfer_plan["transfer_id"]
        .as_str()
        .expect("transfer id")
        .to_string();
    assert_eq!(transfer_plan["ready"], json!(true), "{transfer_plan}");
    hub_json_env(
        hub_dir,
        "alpha",
        &[
            "tenant",
            "set-quota",
            "--max-libraries",
            "2",
            "--max-transfer-bytes",
            "1",
        ],
        alpha_envs,
    );
    let commit_blocked = hub_failure_env(
        hub_dir,
        "alpha",
        &["transfer", "commit", "--transfer-id", &transfer_id],
        alpha_envs,
    );
    assert!(
        commit_blocked.contains("quota_exceeded"),
        "{commit_blocked}"
    );
    assert!(
        commit_blocked.contains("max_transfer_bytes"),
        "{commit_blocked}"
    );
    let plan_blocked = hub_failure_env(
        hub_dir,
        "alpha",
        &[
            "transfer",
            "plan",
            "--source",
            "main",
            "--target",
            "second",
            "--asset-id",
            &alpha_only.asset_id,
        ],
        alpha_envs,
    );
    assert!(plan_blocked.contains("quota_exceeded"), "{plan_blocked}");

    // Clearing the quota allows the commit to complete.
    hub_json_env(
        hub_dir,
        "alpha",
        &["tenant", "set-quota", "--clear"],
        alpha_envs,
    );
    let committed = hub_json_env(
        hub_dir,
        "alpha",
        &["transfer", "commit", "--transfer-id", &transfer_id],
        alpha_envs,
    );
    assert_eq!(committed["state"], json!("completed"), "{committed}");
    let tenant_get_cleared = hub_json_env(hub_dir, "alpha", &["tenant", "get"], alpha_envs);
    assert!(tenant_get_cleared["quota"].get("max_libraries").is_none());
    // Beta cannot observe alpha's transfer record.
    let hidden_transfer = hub_failure(
        hub_dir,
        "beta",
        &["transfer", "status", "--transfer-id", &transfer_id],
    );
    assert!(hidden_transfer.contains("not_found"), "{hidden_transfer}");
}

#[test]
fn tenant_isolation_quota_tcp_transport_and_tenant_management() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut alpha = Core::start(tmp.path(), "alpha", true);
    let mut second = Core::start(tmp.path(), "second", true);
    let mut beta = Core::start(tmp.path(), "beta", true);
    let alpha_token_env = "SHIORI_HUB_TEST_ALPHA_TOKEN";
    let beta_token_file = tmp.path().join("beta-admin.token");
    fs::write(&beta_token_file, format!("{}\n", beta.token)).expect("write beta token file");
    let alpha_token = alpha.token.clone();
    let alpha_envs = [(alpha_token_env, alpha_token.as_str())];
    let beta_envs: [(&str, &str); 0] = [];

    // Fresh Cores have no tenant binding yet.
    assert_eq!(
        alpha
            .admin()
            .admin_tenant_get()
            .expect("alpha tenant")
            .tenant_id,
        None
    );

    // Register alpha library over explicit TCP addresses with an env token.
    let added_alpha = add_tcp_library(
        &hub_dir,
        "alpha",
        "main",
        &alpha,
        &alpha_envs,
        Some(alpha_token_env),
        None,
        true,
    );
    assert_eq!(added_alpha["library"]["tenant_id"], json!("alpha"));
    assert_eq!(
        alpha
            .admin()
            .admin_tenant_get()
            .expect("bound alpha tenant")
            .tenant_id
            .as_deref(),
        Some("alpha")
    );

    // Same Core cannot be bound to a different tenant.
    let mismatch = hub_failure_env(
        &hub_dir,
        "beta",
        &[
            "library",
            "add",
            "--alias",
            "main",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &alpha.runtime.to_string_lossy(),
            "--admin-address",
            alpha.admin_address.as_deref().unwrap(),
        ],
        &alpha_envs,
    );
    assert!(mismatch.contains("tenant_mismatch"), "{mismatch}");
    let beta_list_before = hub_json(&hub_dir, "beta", &["library", "list"]);
    assert_eq!(beta_list_before["libraries"].as_array().unwrap().len(), 0);

    // Hub direct connections reject non-loopback addresses without opt-in.
    let non_loopback = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "add",
            "--alias",
            "remote",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &alpha.runtime.to_string_lossy(),
            "--data-address",
            "0.0.0.0:41000",
            "--admin-address",
            "127.0.0.1:41001",
        ],
        &alpha_envs,
    );
    assert!(
        non_loopback.contains("remote_address_not_allowed"),
        "{non_loopback}"
    );
    assert!(!non_loopback.contains(&alpha_token));
    // With the explicit remote-connect opt-in the address passes validation
    // and fails only because nothing is listening there.
    let non_loopback_allowed = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "add",
            "--alias",
            "remote",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &alpha.runtime.to_string_lossy(),
            "--data-address",
            "0.0.0.0:41000",
            "--admin-address",
            "127.0.0.1:41001",
        ],
        &[
            (alpha_token_env, alpha_token.as_str()),
            ("SHIORI_ALLOW_REMOTE_HUB_CONNECT", "1"),
        ],
    );
    assert!(
        !non_loopback_allowed.contains("remote_address_not_allowed"),
        "{non_loopback_allowed}"
    );
    assert!(
        non_loopback_allowed.contains("library_offline"),
        "{non_loopback_allowed}"
    );

    // Second alpha library and beta library (same alias across tenants).
    let added_second = add_tcp_library(
        &hub_dir,
        "alpha",
        "second",
        &second,
        &alpha_envs,
        None,
        None,
        true,
    );
    assert_eq!(added_second["library"]["tenant_id"], json!("alpha"));
    // Beta relies on runtime TCP descriptors plus an explicit token file.
    let added_beta = add_tcp_library(
        &hub_dir,
        "beta",
        "main",
        &beta,
        &beta_envs,
        None,
        Some(&beta_token_file),
        false,
    );
    assert_eq!(added_beta["library"]["tenant_id"], json!("beta"));
    assert_eq!(
        beta.admin()
            .admin_tenant_get()
            .expect("bound beta")
            .tenant_id
            .as_deref(),
        Some("beta")
    );
    // While alpha reuses the same explicit addresses (from its env token).
    let alpha_list = hub_json_env(&hub_dir, "alpha", &["library", "list"], &alpha_envs);
    assert_eq!(alpha_list["libraries"].as_array().unwrap().len(), 2);
    let beta_list = hub_json(&hub_dir, "beta", &["library", "list"]);
    assert_eq!(beta_list["libraries"].as_array().unwrap().len(), 1);
    assert_eq!(beta_list["libraries"][0]["alias"], json!("main"));
    assert_ne!(
        beta_list["libraries"][0]["library_id"],
        alpha_list["libraries"][0]["library_id"]
    );

    // Secrets never enter hub state or add JSON output.
    let state_text = fs::read_to_string(hub_dir.join("hub.json")).expect("hub state");
    assert!(
        !state_text.contains(&alpha.token),
        "alpha token leaked into state"
    );
    assert!(
        !state_text.contains(&beta.token),
        "beta token leaked into state"
    );
    assert!(!added_alpha.to_string().contains(&alpha.token));
    assert!(!added_beta.to_string().contains(&beta.token));
    let parsed_state: Value = serde_json::from_str(&state_text).expect("state json");
    let audits = parsed_state["audit"].as_array().expect("audit");
    assert!(audits.iter().any(|entry| {
        entry["op"] == json!("library.add") && entry["tenant_id"] == json!("alpha")
    }));
    assert!(audits.iter().any(|entry| {
        entry["op"] == json!("library.add") && entry["tenant_id"] == json!("beta")
    }));
    for entry in audits {
        assert!(
            entry.get("tenant_id").is_some(),
            "audit missing tenant: {entry}"
        );
    }

    // Populate same-name assets in both tenants plus tenant-only assets.
    let alpha_root = tmp.path().join("alpha-root");
    let beta_root = tmp.path().join("beta-root");
    let second_root = tmp.path().join("second-root");
    fs::create_dir_all(&alpha_root).unwrap();
    fs::create_dir_all(&beta_root).unwrap();
    fs::create_dir_all(&second_root).unwrap();
    let alpha_root_id = add_root(&alpha, &alpha_root);
    let beta_root_id = add_root(&beta, &beta_root);
    write_file(&alpha_root, "shared.png", &make_png(1));
    write_file(&beta_root, "shared.png", &make_png(1));
    write_file(&alpha_root, "alpha_only.png", &make_png(11));
    write_file(&beta_root, "beta_only.png", &make_png(12));
    let shared_a = import_asset(
        &alpha,
        &alpha_root_id,
        "shared.png",
        "Shared Sample",
        "/shared/a",
    );
    let shared_b = import_asset(
        &beta,
        &beta_root_id,
        "shared.png",
        "Shared Sample",
        "/shared/b",
    );
    let alpha_only = import_asset(
        &alpha,
        &alpha_root_id,
        "alpha_only.png",
        "Zebra",
        "/alpha/only",
    );
    import_asset(&beta, &beta_root_id, "beta_only.png", "Yak", "/beta/only");
    wait_search(&alpha, "Shared Sample", 1);
    wait_search(&beta, "Shared Sample", 1);

    // Same search task yields each tenant's own consistent result and never
    // fans out across tenants (beta only has its main library; alpha has two
    // libraries but the second has no match).
    let alpha_search = hub_json_env(&hub_dir, "alpha", &["search", "Shared Sample"], &alpha_envs);
    let beta_search = hub_json(&hub_dir, "beta", &["search", "Shared Sample"]);
    assert_eq!(alpha_search["items"].as_array().unwrap().len(), 1);
    assert_eq!(beta_search["items"].as_array().unwrap().len(), 1);
    assert_eq!(alpha_search["items"][0]["title"], json!("Shared Sample"));
    assert_eq!(beta_search["items"][0]["title"], json!("Shared Sample"));
    assert_eq!(alpha_search["items"][0]["library_alias"], json!("main"));
    assert_eq!(beta_search["items"][0]["library_alias"], json!("main"));
    assert_eq!(
        alpha_search["items"][0]["library_id"],
        json!(alpha.library_id())
    );
    assert_eq!(
        beta_search["items"][0]["library_id"],
        json!(beta.library_id())
    );
    assert_ne!(
        alpha_search["items"][0]["asset_id"],
        beta_search["items"][0]["asset_id"]
    );
    assert_eq!(alpha_search["coverage"]["requested"], json!(2));
    assert_eq!(beta_search["coverage"]["requested"], json!(1));
    assert_eq!(
        hub_json_env(&hub_dir, "alpha", &["search", "Yak"], &alpha_envs)["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        hub_json(&hub_dir, "beta", &["search", "Zebra"])["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let cross_library = hub_failure_env(
        &hub_dir,
        "beta",
        &["search", "Shared", "--library", "second"],
        &beta_envs,
    );
    assert!(cross_library.contains("out_of_scope"), "{cross_library}");

    assert_remote_tcp_routing(&hub_dir, &alpha, &beta, &shared_a, &shared_b, &alpha_envs);

    assert_tenant_management_and_transfer_quota(
        &hub_dir,
        &beta,
        &shared_b,
        &alpha_only,
        &alpha_envs,
        &beta_envs,
    );

    alpha.stop();
    second.stop();
    beta.stop();
}
