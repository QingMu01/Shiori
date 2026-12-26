use super::support::*;
use super::*;

fn assert_restored_history_and_audit(
    hub_dir: &Path,
    restored_core: &Core,
    alpha_asset: &ImportedAsset,
    alpha_before_latest: u64,
    pre_backup_event: &Event,
) {
    // Hub audit records the failover with tenant and RFC3339 timestamp.
    let state_doc: Value =
        serde_json::from_slice(&fs::read(hub_dir.join("hub.json")).expect("hub state"))
            .expect("state json");
    let failover_audit = state_doc["audit"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["op"] == json!("library.failover"))
        .expect("library.failover audit");
    assert_eq!(failover_audit["tenant_id"], json!("alpha"));
    assert_eq!(failover_audit["detail"]["alias"], json!("main"));
    assert_eq!(
        failover_audit["detail"]["library_id"],
        json!(restored_core.library_id())
    );
    assert_eq!(failover_audit["detail"]["tenant_id"], json!("alpha"));
    let at = failover_audit["detail"]["at"].as_str().expect("audit at");
    assert!(is_rfc3339_like(at), "{at}");
    assert!(failover_audit["detail"]["old"].is_object());
    assert!(failover_audit["detail"]["new"].is_object());

    // A's audit and event log continue from the restored history.
    let restored_events = restored_core
        .admin()
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("restored events");
    assert!(restored_events.latest_seq > alpha_before_latest);
    assert!(
        restored_events.events.iter().any(|event| {
            event.seq == pre_backup_event.seq && event.event_type == pre_backup_event.event_type
        }),
        "pre-backup event history must be retained after restore"
    );
    assert!(
        restored_events
            .events
            .iter()
            .any(|event| event.event_type == "library.restored")
    );
    let mut seen_seqs = std::collections::BTreeSet::new();
    for event in &restored_events.events {
        assert!(
            seen_seqs.insert(event.seq),
            "duplicate event seq {}",
            event.seq
        );
    }
    let old_audit = restored_core
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.import_root.add".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("restored audit");
    assert!(!old_audit.events.is_empty(), "pre-backup audit lost");

    // New writes on the restored Core continue event sequencing.
    let get_view = restored_core
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: alpha_asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get restored asset")
        .items[0]
        .asset
        .clone()
        .expect("restored asset");
    restored_core
        .admin()
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: alpha_asset.asset_id.clone(),
                    expected_metadata_revision: get_view.metadata_revision,
                    expected_version: Some(get_view.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("after failover".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("write on restored core");
    let after_write_events = restored_core
        .admin()
        .events_read(&EventsReadParams {
            after_seq: Some(restored_events.latest_seq),
            limit: Some(100),
        })
        .expect("events after write");
    assert!(
        after_write_events
            .events
            .iter()
            .any(|event| event.seq > restored_events.latest_seq)
    );
}

fn assert_beta_stays_available(
    hub_dir: &Path,
    beta: &Core,
    beta_asset: &ImportedAsset,
    restored_core: &Core,
    alpha_envs: &[(&str, &str)],
) {
    // B remained available, isolated and writable throughout.
    let beta_search_after = hub_json(hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(
        beta_search_after["items"][0]["library_id"],
        json!(beta.library_id())
    );
    assert_eq!(
        beta_search_after["items"][0]["asset_id"],
        json!(beta_asset.asset_id)
    );
    let beta_content_after = hub_json(
        hub_dir,
        "beta",
        &[
            "content",
            "read",
            "--library",
            "main",
            "--asset-id",
            &beta_asset.asset_id,
        ],
    );
    assert_eq!(beta_content_after["library_id"], json!(beta.library_id()));
    let beta_view = beta
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: beta_asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get beta asset")
        .items[0]
        .asset
        .clone()
        .expect("beta asset");
    beta.admin()
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: beta_asset.asset_id.clone(),
                    expected_metadata_revision: beta_view.metadata_revision,
                    expected_version: Some(beta_view.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("beta kept working".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("write on beta after alpha failover");
    let beta_audit = beta
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.update_metadata".to_string()),
            limit: Some(20),
            ..AuditReadParams::default()
        })
        .expect("beta audit");
    assert!(!beta_audit.events.is_empty());
    assert!(beta_audit.events.iter().all(
        |event| event.resource.is_none() || event.resource.as_deref() != Some("library:alpha")
    ));
    // Cross-tenant views remain isolated after failover.
    let alpha_search_final =
        hub_json_env(hub_dir, "alpha", &["search", "Shared Alpha"], alpha_envs);
    assert_eq!(
        alpha_search_final["items"][0]["library_id"],
        json!(restored_core.library_id())
    );
    let beta_view_final = hub_json(hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(
        beta_view_final["items"][0]["library_id"],
        json!(beta.library_id())
    );
    let beta_list_final = hub_json(hub_dir, "beta", &["library", "list"]);
    assert_eq!(
        beta_list_final["libraries"][0]["runtime_dir"],
        json!(beta.runtime.to_string_lossy())
    );
}

#[test]
fn single_tenant_restore_and_host_failover_keep_other_tenant_running() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut alpha = Core::start(tmp.path(), "alpha", true);
    let mut beta = Core::start(tmp.path(), "beta", true);
    let alpha_library_id = alpha.library_id();
    let alpha_env = "SHIORI_HUB_TEST_FAILOVER_ALPHA";
    let alpha_token = alpha.token.clone();
    let alpha_envs = [(alpha_env, alpha_token.as_str())];
    let beta_envs: [(&str, &str); 0] = [];
    let alpha_data = alpha.data_address.clone().expect("alpha data");
    let alpha_admin = alpha.admin_address.clone().expect("alpha admin");

    add_tcp_library(
        &hub_dir,
        "alpha",
        "main",
        &alpha,
        &alpha_envs,
        Some(alpha_env),
        None,
        true,
    );
    add_tcp_library(
        &hub_dir, "beta", "main", &beta, &beta_envs, None, None, false,
    );

    let alpha_root = tmp.path().join("alpha-root");
    let beta_root = tmp.path().join("beta-root");
    fs::create_dir_all(&alpha_root).unwrap();
    fs::create_dir_all(&beta_root).unwrap();
    let alpha_root_id = add_root(&alpha, &alpha_root);
    let beta_root_id = add_root(&beta, &beta_root);
    write_file(&alpha_root, "shared.png", &make_png(31));
    write_file(&beta_root, "shared.png", &make_png(32));
    let alpha_asset = import_asset(&alpha, &alpha_root_id, "shared.png", "Shared Alpha", "/a");
    let beta_asset = import_asset(&beta, &beta_root_id, "shared.png", "Shared Beta", "/b");
    wait_search(&alpha, "Shared Alpha", 1);
    wait_search(&beta, "Shared Beta", 1);

    // Baseline hub views and B data.
    let beta_search_before = hub_json(&hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(
        beta_search_before["items"][0]["library_id"],
        json!(beta.library_id())
    );
    let alpha_events_before = alpha
        .admin()
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("alpha events before");
    let alpha_before_latest = alpha_events_before.latest_seq;
    let pre_backup_event = alpha_events_before
        .events
        .last()
        .cloned()
        .expect("pre-backup event");

    // Backup alpha and restore to a new path while alpha keeps serving.
    let backup_dir = tmp.path().join("alpha-backup");
    let backup = alpha
        .admin()
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup alpha");
    let restored_dir = tmp.path().join("alpha-restored");
    let restore = alpha
        .admin()
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored_dir.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore alpha");
    assert_eq!(restore.library_id, backup.library_id);
    let restored_runtime = tmp.path().join("alpha-restored-runtime");
    let restored_library = restored_dir.clone();
    let restored_start_args = [
        "--runtime-dir",
        &restored_runtime.to_string_lossy(),
        "core",
        "start",
        "--library",
        &restored_library.to_string_lossy(),
        "--data-listen",
        "127.0.0.1:0",
        "--admin-listen",
        "127.0.0.1:0",
        "--json",
    ];
    let started_restored = parse_json(&run_raw(&restored_start_args));
    assert_eq!(started_restored["started"], json!(true));
    let restored_data = started_restored["data_listen"]
        .as_str()
        .expect("restored data listen")
        .to_string();
    let restored_admin = started_restored["admin_listen"]
        .as_str()
        .expect("restored admin listen")
        .to_string();
    let restored_token = fs::read_to_string(restored_runtime.join("admin.token"))
        .expect("restored admin token")
        .trim()
        .to_string();
    let mut restored_core = Core {
        library: restored_library.clone(),
        runtime: restored_runtime.clone(),
        stopped: false,
        data_address: Some(restored_data.clone()),
        admin_address: Some(restored_admin.clone()),
        token: restored_token.clone(),
    };
    assert_eq!(restored_core.library_id(), alpha.library_id());
    assert_eq!(
        restored_core
            .admin()
            .admin_tenant_get()
            .expect("restored tenant")
            .tenant_id
            .as_deref(),
        Some("alpha")
    );

    // 1. Failover rejected when the old admin token cannot be obtained, so
    // write ownership cannot be released; the old Core stays online and the
    // registration is unchanged.
    let missing_token = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &restored_library.to_string_lossy(),
            "--runtime-dir",
            &restored_runtime.to_string_lossy(),
        ],
        &[],
    );
    assert!(
        missing_token.contains("admin_token_unavailable"),
        "{missing_token}"
    );
    let alpha_record_before = hub_json_env(
        &hub_dir,
        "alpha",
        &["library", "probe", "--alias", "main"],
        &alpha_envs,
    );
    assert_eq!(alpha_record_before["libraries"][0]["online"], json!(true));
    let beta_still = hub_json(&hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(
        beta_still["items"][0]["library_id"],
        json!(beta.library_id())
    );

    // 2. Failover rejected when the new library has a different library_id.
    let mismatch = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &beta.library.to_string_lossy(),
            "--runtime-dir",
            &beta.runtime.to_string_lossy(),
            "--data-address",
            beta.data_address.as_deref().unwrap(),
            "--admin-address",
            beta.admin_address.as_deref().unwrap(),
        ],
        &alpha_envs,
    );
    assert!(mismatch.contains("library_mismatch"), "{mismatch}");
    let alpha_after_mismatch = hub_json_env(&hub_dir, "alpha", &["library", "list"], &alpha_envs);
    assert_eq!(
        alpha_after_mismatch["libraries"][0]["library_dir"],
        json!(alpha.library.to_string_lossy())
    );
    assert_eq!(
        alpha_after_mismatch["libraries"][0]["runtime_dir"],
        json!(alpha.runtime.to_string_lossy())
    );
    // Old alpha was stopped by the failover attempt; restart it on the same
    // registered endpoints and verify the registration still works.
    alpha.mark_stopped();
    let mut alpha = Core::start_at(
        tmp.path(),
        "alpha",
        Some(&alpha_data),
        Some(&alpha_admin),
        true,
    );
    let alpha_restarted = hub_json_env(
        &hub_dir,
        "alpha",
        &["library", "probe", "--alias", "main"],
        &alpha_envs,
    );
    assert_eq!(alpha_restarted["libraries"][0]["online"], json!(true));

    // 3. Failover rejected on tenant mismatch even when library_id matches.
    restored_core
        .admin()
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "gamma".to_string(),
            },
            None,
        )
        .expect("set restored tenant gamma");
    let tenant_mismatch = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &restored_library.to_string_lossy(),
            "--runtime-dir",
            &restored_runtime.to_string_lossy(),
        ],
        &alpha_envs,
    );
    assert!(
        tenant_mismatch.contains("tenant_mismatch"),
        "{tenant_mismatch}"
    );
    let alpha_still_registered = hub_json_env(&hub_dir, "alpha", &["library", "list"], &alpha_envs);
    assert_eq!(
        alpha_still_registered["libraries"][0]["runtime_dir"],
        json!(alpha.runtime.to_string_lossy())
    );
    // Restore the expected tenant and restart old alpha again for the real
    // takeover.
    restored_core
        .admin()
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "alpha".to_string(),
            },
            None,
        )
        .expect("restore alpha tenant");
    alpha.mark_stopped();
    let mut alpha = Core::start_at(
        tmp.path(),
        "alpha",
        Some(&alpha_data),
        Some(&alpha_admin),
        true,
    );
    let alpha_probe = hub_json_env(
        &hub_dir,
        "alpha",
        &["library", "probe", "--alias", "main"],
        &alpha_envs,
    );
    assert_eq!(alpha_probe["libraries"][0]["online"], json!(true));

    // B keeps serving while alpha is being recovered.
    let beta_mid = hub_json(&hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(beta_mid["items"][0]["library_id"], json!(beta.library_id()));

    // 4. Successful takeover: old alpha is shut down and verified offline,
    // the restored Core is verified and registered atomically.
    let failover = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &restored_library.to_string_lossy(),
            "--runtime-dir",
            &restored_runtime.to_string_lossy(),
        ],
        &alpha_envs,
    );
    assert_eq!(failover["old_online"], json!(true));
    assert_eq!(failover["shutdown_requested"], json!(true));
    assert_eq!(failover["library"]["alias"], json!("main"));
    assert_eq!(failover["library"]["tenant_id"], json!("alpha"));
    assert_eq!(failover["library"]["library_id"], json!(alpha_library_id));
    assert_eq!(
        failover["library"]["library_dir"],
        json!(restored_library.to_string_lossy())
    );
    assert_eq!(
        failover["library"]["runtime_dir"],
        json!(restored_runtime.to_string_lossy())
    );
    // Old Core write ownership released: endpoint refuses connections.
    let old_admin_offline = ApiClient::connect_admin_tcp(&alpha_admin, alpha.token.clone());
    assert!(
        old_admin_offline.is_err(),
        "old alpha admin endpoint remained online after failover"
    );
    alpha.mark_stopped();
    // Hub now routes alpha to the restored Core.
    let alpha_search_after =
        hub_json_env(&hub_dir, "alpha", &["search", "Shared Alpha"], &alpha_envs);
    assert_eq!(alpha_search_after["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        alpha_search_after["items"][0]["library_id"],
        json!(restored_core.library_id())
    );
    let alpha_asset_after = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "asset",
            "get",
            "--library",
            "main",
            "--asset-id",
            &alpha_asset.asset_id,
        ],
        &alpha_envs,
    );
    assert_eq!(
        alpha_asset_after["library_id"],
        json!(restored_core.library_id())
    );
    assert_eq!(
        alpha_asset_after["items"][0]["asset"]["asset_id"],
        json!(alpha_asset.asset_id)
    );

    assert_restored_history_and_audit(
        &hub_dir,
        &restored_core,
        &alpha_asset,
        alpha_before_latest,
        &pre_backup_event,
    );

    assert_beta_stays_available(&hub_dir, &beta, &beta_asset, &restored_core, &alpha_envs);

    restored_core.stop();
    beta.stop();
}

#[test]
fn failover_accepts_an_offline_old_library() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut old = Core::start(tmp.path(), "offline-old", true);
    let old_data = old.data_address.clone().expect("old data");
    let old_admin = old.admin_address.clone().expect("old admin");
    let added = add_tcp_library(&hub_dir, "default", "main", &old, &[], None, None, true);
    assert_eq!(
        added["library"]["library_dir"],
        json!(old.library.to_string_lossy())
    );
    let root = tmp.path().join("offline-root");
    fs::create_dir_all(&root).unwrap();
    let root_id = add_root(&old, &root);
    write_file(&root, "sample.png", &make_png(55));
    let asset = import_asset(&old, &root_id, "sample.png", "Offline Takeover", "/o");
    wait_search(&old, "Offline Takeover", 1);

    let backup_dir = tmp.path().join("offline-backup");
    old.admin()
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup old");
    let restored_dir = tmp.path().join("offline-restored");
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
    let restored_runtime = tmp.path().join("offline-restored-runtime");
    let started = parse_json(&run_raw(&[
        "--runtime-dir",
        &restored_runtime.to_string_lossy(),
        "core",
        "start",
        "--library",
        &restored_dir.to_string_lossy(),
        "--data-listen",
        "127.0.0.1:0",
        "--admin-listen",
        "127.0.0.1:0",
        "--json",
    ]));
    assert_eq!(started["started"], json!(true));
    let restored_token = fs::read_to_string(restored_runtime.join("admin.token"))
        .expect("restored token")
        .trim()
        .to_string();
    let mut restored = Core {
        library: restored_dir.clone(),
        runtime: restored_runtime.clone(),
        stopped: false,
        data_address: started["data_listen"].as_str().map(str::to_string),
        admin_address: started["admin_listen"].as_str().map(str::to_string),
        token: restored_token,
    };
    let expected_library_id = restored.library_id();

    // Old Core goes offline (endpoints gone, lock released) before failover.
    old.stop();
    // Stop also marks the runtime endpoints gone; verify the old endpoint is
    // really unreachable before invoking failover.
    assert!(ApiClient::connect_admin_tcp(&old_admin, old.token.clone()).is_err());
    let _ = old_data;
    let result = hub_json(
        &hub_dir,
        "default",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &restored_dir.to_string_lossy(),
            "--runtime-dir",
            &restored_runtime.to_string_lossy(),
        ],
    );
    assert_eq!(result["old_online"], json!(false));
    assert_eq!(result["shutdown_requested"], json!(false));
    assert_eq!(result["library"]["library_id"], json!(expected_library_id));
    assert_eq!(
        result["library"]["library_dir"],
        json!(restored_dir.to_string_lossy())
    );
    let search = hub_json(&hub_dir, "default", &["search", "Offline Takeover"]);
    assert_eq!(search["items"].as_array().unwrap().len(), 1);
    assert_eq!(search["items"][0]["asset_id"], json!(asset.asset_id));
    assert_eq!(search["items"][0]["library_id"], json!(expected_library_id));
    restored.stop();
    old.mark_stopped();
}

#[test]
fn failover_requires_verified_write_ownership_release() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut old = Core::start(tmp.path(), "verify-old", true);
    let token_env = "SHIORI_HUB_TEST_FAILOVER_VERIFY";
    let old_token = old.token.clone();
    let old_envs = [(token_env, old_token.as_str())];
    add_tcp_library(
        &hub_dir,
        "default",
        "main",
        &old,
        &old_envs,
        Some(token_env),
        None,
        true,
    );

    let backup_dir = tmp.path().join("verify-backup");
    old.admin()
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup old");
    let restored_dir = tmp.path().join("verify-restored");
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
    let restored_runtime = tmp.path().join("verify-restored-runtime");
    let mut restored = start_existing_core(&restored_dir, &restored_runtime);
    let failover_args = [
        "library",
        "failover",
        "--alias",
        "main",
        "--library",
        &restored_dir.to_string_lossy(),
        "--runtime-dir",
        &restored_runtime.to_string_lossy(),
        "--timeout-seconds",
        "1",
    ];

    let state_path = hub_dir.join("hub.json");
    let original_state: Value =
        serde_json::from_slice(&fs::read(&state_path).expect("read state")).expect("state json");

    // Even while the old Core can be explicitly shut down, an invisible
    // library directory cannot prove local lock release and must be rejected.
    let online_hidden = tmp.path().join("verify-old-online-hidden");
    let mut hidden_state = original_state.clone();
    hidden_state["libraries"][0]["library_dir"] = json!(online_hidden.to_string_lossy());
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&hidden_state).unwrap(),
    )
    .unwrap();
    let online_hidden_failure = hub_failure_env(&hub_dir, "default", &failover_args, &old_envs);
    assert!(
        online_hidden_failure.contains("write_ownership_unverified"),
        "{online_hidden_failure}"
    );
    old.admin()
        .server_info()
        .expect("old Core remains online after rejected failover");
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&original_state).unwrap(),
    )
    .unwrap();
    let listed_after_hidden = hub_json_env(&hub_dir, "default", &["library", "list"], &old_envs);
    assert_eq!(
        listed_after_hidden["libraries"][0]["library_dir"],
        json!(old.library.to_string_lossy())
    );
    assert_eq!(
        listed_after_hidden["libraries"][0]["runtime_dir"],
        json!(old.runtime.to_string_lossy())
    );

    old.stop();
    // The endpoint is gone but another process still holds core.lock: failover
    // must refuse after the timeout and leave the registration unchanged.
    let lock_path = old.library.join("core.lock");
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open core.lock");
    lock_file.lock().expect("hold core.lock");
    let held_failure = hub_failure_env(&hub_dir, "default", &failover_args, &old_envs);
    assert!(
        held_failure.contains("old_core_still_online"),
        "{held_failure}"
    );
    lock_file.unlock().expect("release core.lock");
    drop(lock_file);

    // An unreachable/timing-out old endpoint with no explicit shutdown evidence
    // must be rejected as unverified rather than treated as offline.
    let original_admin = original_state["libraries"][0]["admin_address"].clone();
    let mut edited = original_state.clone();
    edited["libraries"][0]["admin_address"] = json!("192.0.2.1:1");
    fs::write(&state_path, serde_json::to_vec_pretty(&edited).unwrap()).unwrap();
    let unreachable_envs = [
        (token_env, old_token.as_str()),
        ("SHIORI_ALLOW_REMOTE_HUB_CONNECT", "1"),
    ];
    let unreachable_failure =
        hub_failure_env(&hub_dir, "default", &failover_args, &unreachable_envs);
    assert!(
        unreachable_failure.contains("write_ownership_unverified"),
        "{unreachable_failure}"
    );
    let mut restored_state = original_state.clone();
    restored_state["libraries"][0]["admin_address"] = original_admin;
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&restored_state).unwrap(),
    )
    .unwrap();

    // A missing library directory cannot provide lock proof and has no
    // shutdown evidence, so it is rejected as unverified.
    let hidden_library = tmp.path().join("verify-old-hidden");
    let mut missing_state = original_state.clone();
    missing_state["libraries"][0]["library_dir"] = json!(hidden_library.to_string_lossy());
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&missing_state).unwrap(),
    )
    .unwrap();
    let missing_dir_failure = hub_failure_env(&hub_dir, "default", &failover_args, &old_envs);
    assert!(
        missing_dir_failure.contains("write_ownership_unverified"),
        "{missing_dir_failure}"
    );
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&original_state).unwrap(),
    )
    .unwrap();
    let listed = hub_json_env(&hub_dir, "default", &["library", "list"], &old_envs);
    assert_eq!(
        listed["libraries"][0]["runtime_dir"],
        json!(old.runtime.to_string_lossy())
    );
    restored.stop();
    old.mark_stopped();
}
