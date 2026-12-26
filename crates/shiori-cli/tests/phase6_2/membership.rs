use super::support::*;
use super::*;

#[test]
fn token_file_relative_path_is_absolutized_and_fields_match_contract() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let core = Core::start(tmp.path(), "filecore", true);
    let tokens_dir = tmp.path().join("tokens");
    fs::create_dir_all(&tokens_dir).expect("tokens dir");
    let relative = "tokens/filecore-admin.token";
    let absolute = tokens_dir.join("filecore-admin.token");
    fs::write(&absolute, format!("{}\n", core.token)).expect("write token file");
    let canonical = fs::canonicalize(&absolute).expect("canonical token path");

    let args: Vec<String> = vec![
        "--hub-dir".to_string(),
        hub_dir.to_string_lossy().into_owned(),
        "--tenant".to_string(),
        "alpha".to_string(),
        "--json".to_string(),
        "hub".to_string(),
        "library".to_string(),
        "add".to_string(),
        "--alias".to_string(),
        "main".to_string(),
        "--library".to_string(),
        core.library.to_string_lossy().into_owned(),
        "--runtime-dir".to_string(),
        core.runtime.to_string_lossy().into_owned(),
        "--data-address".to_string(),
        core.data_address.clone().expect("data address"),
        "--admin-address".to_string(),
        core.admin_address.clone().expect("admin address"),
        "--admin-token-file".to_string(),
        relative.to_string(),
    ];
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_in_dir_env(tmp.path(), &refs, &[]);
    let added = parse_json(&output);
    assert_eq!(
        added["library"]["admin_token_file"],
        json!(canonical.to_string_lossy())
    );
    assert!(added["library"].get("admin_token_env").is_none());
    assert!(added["library"].get("admin_auth_file").is_none());
    assert!(added["library"].get("admin_auth_env").is_none());

    let state_text = fs::read_to_string(hub_dir.join("hub.json")).expect("hub state");
    assert!(
        !state_text.contains(&core.token),
        "token value must never enter hub state"
    );
    assert!(!state_text.contains("admin_auth_file"), "{state_text}");
    assert!(!state_text.contains("admin_auth_env"), "{state_text}");
    let state: Value = serde_json::from_str(&state_text).expect("state json");
    assert_eq!(
        state["libraries"][0]["admin_token_file"],
        json!(canonical.to_string_lossy())
    );

    // Subsequent hub commands run from another working directory and still
    // find the token file through the stored absolute path.
    let probe = hub_json(&hub_dir, "alpha", &["library", "probe", "--alias", "main"]);
    assert_eq!(probe["libraries"][0]["online"], json!(true), "{probe}");
    let listed = hub_json(&hub_dir, "alpha", &["library", "list"]);
    assert_eq!(
        listed["libraries"][0]["admin_token_file"],
        json!(canonical.to_string_lossy())
    );
}

#[test]
fn library_add_rejects_mismatched_data_channel_instance() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut old = Core::start(tmp.path(), "data-old", true);
    let token_env = "SHIORI_HUB_TEST_DATA_MISMATCH";
    let old_envs = [(token_env, old.token.as_str())];

    let backup_dir = tmp.path().join("data-backup");
    old.admin()
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup old");
    let restored_dir = tmp.path().join("data-restored");
    old.admin()
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored_dir.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore old");
    let restored_runtime = tmp.path().join("data-restored-runtime");
    let mut restored = start_existing_core(&restored_dir, &restored_runtime);
    assert_eq!(restored.library_id(), old.library_id());

    // Admin endpoint is the original Core while the data endpoint belongs to
    // the restored copy with the same library_id but a different instance.
    let failure = hub_failure_env(
        &hub_dir,
        "default",
        &[
            "library",
            "add",
            "--alias",
            "main",
            "--library",
            &old.library.to_string_lossy(),
            "--runtime-dir",
            &old.runtime.to_string_lossy(),
            "--data-address",
            restored.data_address.as_deref().expect("restored data"),
            "--admin-address",
            old.admin_address.as_deref().expect("old admin"),
            "--admin-token-env",
            token_env,
        ],
        &old_envs,
    );
    assert!(failure.contains("library_mismatch"), "{failure}");
    let listed = hub_json_env(&hub_dir, "default", &["library", "list"], &old_envs);
    assert_eq!(listed["libraries"].as_array().unwrap().len(), 0);

    // Correct endpoints then register successfully.
    let added = add_tcp_library(
        &hub_dir,
        "default",
        "main",
        &old,
        &old_envs,
        Some(token_env),
        None,
        true,
    );
    assert_eq!(added["library"]["library_id"], json!(old.library_id()));
    restored.stop();
    old.stop();
}

#[test]
fn concurrent_tenant_add_has_one_winner_and_rebind_blocks_hub_operations() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut main = Core::start(tmp.path(), "race-main", true);
    let mut second = Core::start(tmp.path(), "race-second", true);
    let token_env = "SHIORI_HUB_TEST_RACE_TOKEN";
    let main_token = main.token.clone();
    let hub_str = hub_dir.to_string_lossy().into_owned();
    let library_str = main.library.to_string_lossy().into_owned();
    let runtime_str = main.runtime.to_string_lossy().into_owned();
    let data = main.data_address.clone().expect("data");
    let admin = main.admin_address.clone().expect("admin");

    let spawn_add = |tenant: &'static str| {
        let hub_str = hub_str.clone();
        let library_str = library_str.clone();
        let runtime_str = runtime_str.clone();
        let data = data.clone();
        let admin = admin.clone();
        let token = main_token.clone();
        std::thread::spawn(move || {
            let runner = cli_runner(&[(token_env, token.as_str())]);
            let mut command = runner.command();
            command.args([
                "--hub-dir",
                &hub_str,
                "--tenant",
                tenant,
                "--json",
                "hub",
                "library",
                "add",
                "--alias",
                "main",
                "--library",
                &library_str,
                "--runtime-dir",
                &runtime_str,
                "--data-address",
                &data,
                "--admin-address",
                &admin,
                "--admin-token-env",
                token_env,
            ]);
            command.output().expect("run add")
        })
    };
    let first = spawn_add("alpha");
    let second_handle = spawn_add("beta");
    let outputs = [
        ("alpha", first.join().expect("join alpha")),
        ("beta", second_handle.join().expect("join beta")),
    ];
    let mut winner: Option<&'static str> = None;
    let mut loser: Option<&'static str> = None;
    for (tenant, output) in &outputs {
        if output.status.success() {
            assert!(winner.is_none(), "only one tenant may register the Core");
            winner = Some(tenant);
            let value: Value = serde_json::from_slice(&output.stdout).expect("success json");
            assert_eq!(value["library"]["alias"], json!("main"));
            assert_eq!(value["library"]["tenant_id"], json!(tenant));
        } else {
            loser = Some(tenant);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains("tenant_mismatch"), "{stderr}");
        }
    }
    let winner = winner.expect("one tenant must win");
    let loser = loser.expect("one tenant must lose");
    assert_eq!(
        main.admin()
            .admin_tenant_get()
            .expect("bound tenant")
            .tenant_id
            .as_deref(),
        Some(winner)
    );
    let winner_list = hub_json(&hub_dir, winner, &["library", "list"]);
    assert_eq!(winner_list["libraries"].as_array().unwrap().len(), 1);
    let loser_list = hub_json(&hub_dir, loser, &["library", "list"]);
    assert_eq!(loser_list["libraries"].as_array().unwrap().len(), 0);

    // Register a second library for the same tenant so transfer planning can
    // resolve both endpoints before checking the source session.
    let second_token_file = tmp.path().join("race-second.token");
    fs::write(&second_token_file, format!("{}\n", second.token)).expect("write second token");
    let added_second = add_tcp_library(
        &hub_dir,
        winner,
        "second",
        &second,
        &[],
        None,
        Some(&second_token_file),
        true,
    );
    assert_eq!(added_second["library"]["tenant_id"], json!(winner));

    // Admin rebinding a Core after registration makes every Hub operation
    // re-check and fail with tenant_mismatch.
    main.admin()
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "intruder".to_string(),
            },
            None,
        )
        .expect("rebind main core");
    let main_envs = [(token_env, main_token.as_str())];
    let probe = hub_json_env(
        &hub_dir,
        winner,
        &["library", "probe", "--alias", "main"],
        &main_envs,
    );
    assert_eq!(probe["libraries"][0]["online"], json!(true), "{probe}");
    assert_eq!(probe["libraries"][0]["matches_registration"], json!(false));
    assert_eq!(
        probe["libraries"][0]["error_code"],
        json!("tenant_mismatch")
    );
    let search_failure = hub_failure_env(&hub_dir, winner, &["search", "anything"], &main_envs);
    assert!(
        search_failure.contains("tenant_mismatch"),
        "{search_failure}"
    );
    let route_failure = hub_failure_env(
        &hub_dir,
        winner,
        &[
            "asset",
            "get",
            "--library",
            "main",
            "--asset-id",
            "00000000-0000-7000-8000-000000000000",
        ],
        &main_envs,
    );
    assert!(route_failure.contains("tenant_mismatch"), "{route_failure}");
    let transfer_failure = hub_failure_env(
        &hub_dir,
        winner,
        &[
            "transfer",
            "plan",
            "--source",
            "main",
            "--target",
            "second",
            "--asset-id",
            "00000000-0000-7000-8000-000000000000",
        ],
        &main_envs,
    );
    assert!(
        transfer_failure.contains("tenant_mismatch"),
        "{transfer_failure}"
    );
    second.stop();
    main.stop();
}

#[test]
fn transfer_missing_size_is_recomputed_and_resume_rechecks_quota() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut source = Core::start(tmp.path(), "size-source", true);
    let mut target = Core::start(tmp.path(), "size-target", true);
    let source_token_file = tmp.path().join("size-source.token");
    let target_token_file = tmp.path().join("size-target.token");
    fs::write(&source_token_file, format!("{}\n", source.token)).expect("source token");
    fs::write(&target_token_file, format!("{}\n", target.token)).expect("target token");
    add_tcp_library(
        &hub_dir,
        "default",
        "source",
        &source,
        &[],
        None,
        Some(&source_token_file),
        true,
    );
    add_tcp_library(
        &hub_dir,
        "default",
        "target",
        &target,
        &[],
        None,
        Some(&target_token_file),
        true,
    );
    let root = tmp.path().join("size-root");
    fs::create_dir_all(&root).unwrap();
    let root_id = add_root(&source, &root);
    write_file(&root, "transfer.png", &make_png(77));
    let asset = import_asset(&source, &root_id, "transfer.png", "Transfer Size", "/s");
    let plan = hub_json(
        &hub_dir,
        "default",
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset.asset_id,
        ],
    );
    let transfer_id = plan["transfer_id"]
        .as_str()
        .expect("transfer id")
        .to_string();
    let original_size = plan["total_size_bytes"].as_u64().expect("size");
    assert!(original_size > 0);

    // Drop the stored size to simulate an older/partial record; quota checks
    // must recompute it instead of treating the transfer as zero bytes.
    let state_path = hub_dir.join("hub.json");
    let mut state: Value =
        serde_json::from_slice(&fs::read(&state_path).expect("state")).expect("state json");
    let record = state["transfers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|record| record["transfer_id"] == json!(transfer_id))
        .expect("transfer record");
    record.as_object_mut().unwrap().remove("total_size_bytes");
    fs::write(&state_path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    // Simulate a concurrent quota reduction while commit is waiting for the
    // hub state lock: the in-lock recheck must reject the already-started
    // commit instead of applying the stale pre-lock quota snapshot.
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(hub_dir.join(".hub.lock"))
        .expect("open hub lock");
    lock_file.lock().expect("hold hub lock");
    let hub_args = [
        "--hub-dir",
        &hub_dir.to_string_lossy(),
        "--tenant",
        "default",
        "--json",
        "hub",
        "transfer",
        "commit",
        "--transfer-id",
        &transfer_id,
    ];
    let mut commit_command = cli_runner(&[]).command();
    commit_command
        .args(hub_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let commit_child = commit_command.spawn().expect("spawn concurrent commit");
    std::thread::sleep(Duration::from_millis(150));
    let mut locked_state: Value =
        serde_json::from_slice(&fs::read(&state_path).expect("state")).expect("state json");
    locked_state["tenant_quotas"]["default"] =
        json!({ "max_libraries": 2, "max_transfer_bytes": 1 });
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&locked_state).unwrap(),
    )
    .unwrap();
    lock_file.unlock().expect("release hub lock");
    drop(lock_file);
    let commit_output = commit_child.wait_with_output().expect("wait commit child");
    assert!(
        !commit_output.status.success(),
        "concurrent quota reduction must block commit: stdout={} stderr={}",
        String::from_utf8_lossy(&commit_output.stdout),
        String::from_utf8_lossy(&commit_output.stderr)
    );
    let commit_blocked = String::from_utf8_lossy(&commit_output.stderr).into_owned();
    assert!(
        commit_blocked.contains("quota_exceeded"),
        "{commit_blocked}"
    );
    assert!(
        commit_blocked.contains("max_transfer_bytes"),
        "{commit_blocked}"
    );
    let resume_blocked = hub_failure(
        &hub_dir,
        "default",
        &["transfer", "resume", "--transfer-id", &transfer_id],
    );
    assert!(
        resume_blocked.contains("quota_exceeded"),
        "{resume_blocked}"
    );

    hub_json(&hub_dir, "default", &["tenant", "set-quota", "--clear"]);
    let committed = hub_json(
        &hub_dir,
        "default",
        &["transfer", "commit", "--transfer-id", &transfer_id],
    );
    assert_eq!(committed["state"], json!("completed"), "{committed}");
    let final_state: Value =
        serde_json::from_slice(&fs::read(&state_path).expect("state")).expect("state json");
    let restored_record = final_state["transfers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["transfer_id"] == json!(transfer_id))
        .expect("transfer record");
    assert_eq!(
        restored_record["total_size_bytes"].as_u64(),
        Some(original_size)
    );
    target.stop();
    source.stop();
}

#[test]
fn cross_tenant_duplicate_runtime_dir_is_rejected() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut first = Core::start(tmp.path(), "dup-first", true);
    let first_token_file = tmp.path().join("dup-first.token");
    fs::write(&first_token_file, format!("{}\n", first.token)).expect("first token");
    add_tcp_library(
        &hub_dir,
        "alpha",
        "main",
        &first,
        &[],
        None,
        Some(&first_token_file),
        true,
    );
    first.stop();

    // Start a different library in the same runtime directory; the Hub must
    // reject a second tenant registering that runtime path even though the
    // Core/library identity is new.
    let second_library = tmp.path().join("dup-second").join("library");
    let second = start_existing_core(&second_library, &first.runtime);
    let second_token_file = tmp.path().join("dup-second.token");
    fs::write(&second_token_file, format!("{}\n", second.token)).expect("second token");
    let failure = hub_failure(
        &hub_dir,
        "beta",
        &[
            "library",
            "add",
            "--alias",
            "main",
            "--library",
            &second.library.to_string_lossy(),
            "--runtime-dir",
            &first.runtime.to_string_lossy(),
            "--data-address",
            second.data_address.as_deref().expect("second data"),
            "--admin-address",
            second.admin_address.as_deref().expect("second admin"),
            "--admin-token-file",
            &second_token_file.to_string_lossy(),
        ],
    );
    assert!(failure.contains("runtime_dir_exists"), "{failure}");
    let alpha_list = hub_json(&hub_dir, "alpha", &["library", "list"]);
    assert_eq!(alpha_list["libraries"].as_array().unwrap().len(), 1);
    let beta_list = hub_json(&hub_dir, "beta", &["library", "list"]);
    assert_eq!(beta_list["libraries"].as_array().unwrap().len(), 0);
    let mut second = second;
    second.stop();
    first.mark_stopped();
}
