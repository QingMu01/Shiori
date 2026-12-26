use super::support::*;
use super::*;

#[test]
fn search_service_cli_config_sync_audit_and_restore_rebuild() {
    let tmp = tempfile::tempdir().expect("tmp");
    let core = Core::start(tmp.path(), "search-cli", false);
    let sample_root = tmp.path().join("search-samples");
    write_file(&sample_root, "alpha.png", &make_png(1));
    write_file(&sample_root, "beta.png", &make_png(2));
    let root_id = add_root(&core, &sample_root);
    let alpha = import_asset(&core, &root_id, "alpha.png", "Alpha Search Sample", "/");
    let beta = import_asset(&core, &root_id, "beta.png", "Beta Search Sample", "/");
    wait_search(&core, "Alpha", 1);
    assert_ne!(alpha.asset_id, beta.asset_id);

    // Baseline query with the search service off.
    let baseline = cli_search(&core, "Alpha");
    let baseline_ids: Vec<String> = baseline["items"]
        .as_array()
        .expect("baseline items")
        .iter()
        .map(|item| item["asset_id"].as_str().expect("asset id").to_string())
        .collect();
    assert_eq!(baseline_ids, vec![alpha.asset_id.clone()]);
    assert!(
        baseline["retrieval"].get("search_service").is_none(),
        "{baseline}"
    );

    // Default configuration: disabled, no endpoint, no snapshot.
    let initial = parse_json(&search_service_raw(&core, &["--json", "get"], &[]));
    assert_eq!(initial["enabled"], json!(false));
    assert!(initial.get("endpoint").is_none(), "{initial}");
    assert_eq!(initial["snapshot_exists"], json!(false));
    assert_eq!(initial["snapshot_valid"], json!(false));
    assert_eq!(initial["snapshot_in_sync"], json!(false));
    assert_eq!(initial["snapshot_document_count"], json!(0));
    let human_get = search_service_raw(&core, &["get"], &[]);
    assert!(human_get.status.success());
    let human_text = String::from_utf8_lossy(&human_get.stdout);
    assert!(human_text.contains("enabled=false"), "{human_text}");
    assert!(human_text.contains("snapshot_exists=false"), "{human_text}");

    // Validation: endpoint required when enabling, literal loopback by default.
    let missing_endpoint = search_service_raw(&core, &["--json", "set", "--enabled", "true"], &[]);
    assert!(!missing_endpoint.status.success());
    let stderr = String::from_utf8_lossy(&missing_endpoint.stderr);
    assert!(stderr.contains("endpoint_required"), "{stderr}");
    for (endpoint, expected) in [
        ("http://127.0.0.1:8080", "invalid_endpoint"),
        ("localhost:8080", "invalid_endpoint"),
        ("127.0.0.1:0", "invalid_endpoint"),
        ("192.0.2.10:9000", "non_loopback_endpoint"),
    ] {
        let output = search_service_raw(
            &core,
            &["--json", "set", "--enabled", "true", "--endpoint", endpoint],
            &[],
        );
        assert!(!output.status.success(), "{endpoint} unexpectedly accepted");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{endpoint}: {stderr}");
        assert!(!stderr.contains("Alpha Search Sample"), "{stderr}");
    }

    // Explicit opt-in on the Core process accepts a non-loopback endpoint;
    // restarting Core without the switch makes sync reject it again.
    let mut remote = Core::start_with_env(
        tmp.path(),
        "search-cli-remote",
        &[("SHIORI_ALLOW_REMOTE_SEARCH_SERVICE", "1")],
    );
    let remote_set = parse_json(&search_service_raw(
        &remote,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "192.0.2.10:9000",
        ],
        &[],
    ));
    assert_eq!(remote_set["enabled"], json!(true));
    assert_eq!(remote_set["endpoint"], json!("192.0.2.10:9000"));
    assert_eq!(remote_set["changed"], json!(true));
    let remote_runtime = remote.runtime.to_string_lossy().into_owned();
    let restarted = parse_json(&run_raw(&[
        "--runtime-dir",
        &remote_runtime,
        "--json",
        "core",
        "restart",
    ]));
    assert_eq!(restarted["restarted"], json!(true));
    let sync_rejected = search_service_raw(&remote, &["--json", "sync"], &[]);
    assert!(!sync_rejected.status.success());
    let stderr = String::from_utf8_lossy(&sync_rejected.stderr);
    assert!(stderr.contains("non_loopback_endpoint"), "{stderr}");
    remote.stop();

    // Loopback configuration, idempotent replay and conflict.
    let first = parse_json(&search_service_raw(
        &core,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "127.0.0.1:19001",
            "--idempotency-key",
            "ss-set-1",
        ],
        &[],
    ));
    assert_eq!(first["enabled"], json!(true));
    assert_eq!(first["endpoint"], json!("127.0.0.1:19001"));
    assert_eq!(first["changed"], json!(true));
    let replay = parse_json(&search_service_raw(
        &core,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "127.0.0.1:19001",
            "--idempotency-key",
            "ss-set-1",
        ],
        &[],
    ));
    assert_eq!(replay, first);
    let unchanged = parse_json(&search_service_raw(
        &core,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "127.0.0.1:19001",
        ],
        &[],
    ));
    assert_eq!(unchanged["changed"], json!(false));
    let conflict = search_service_raw(
        &core,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "127.0.0.1:19002",
            "--idempotency-key",
            "ss-set-1",
        ],
        &[],
    );
    assert!(!conflict.status.success());
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        stderr.contains("idempotency_key_reused_with_different_params"),
        "{stderr}"
    );

    // Successful changes are audited and emit events.
    let mut admin = core.admin();
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.search_service.set".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(
        audit
            .events
            .iter()
            .filter(|event| event.result == AuditOutcome::Ok)
            .count(),
        1
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .expect("events");
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.event_type == "search_service.changed")
            .count(),
        1
    );

    // Explicit sync writes a private schema v2 snapshot and reports stable fields.
    let sync = parse_json(&search_service_raw(
        &core,
        &["--json", "sync", "--idempotency-key", "ss-sync-1"],
        &[],
    ));
    assert_eq!(sync["library_id"], json!(core.library_id()));
    assert_eq!(sync["document_count"], json!(2));
    assert_eq!(sync["snapshot_sha256"].as_str().expect("sha").len(), 64);
    assert!(is_rfc3339_like(
        sync["generated_at"].as_str().expect("generated_at")
    ));
    let snapshot_path = PathBuf::from(sync["snapshot_path"].as_str().expect("snapshot path"));
    assert!(
        snapshot_path.ends_with(
            Path::new("derived")
                .join("search_service")
                .join("snapshot.json")
        )
    );
    let snapshot_bytes = fs::read(&snapshot_path).expect("snapshot bytes");
    let snapshot: Value = serde_json::from_slice(&snapshot_bytes).expect("snapshot json");
    assert_eq!(snapshot["schema_version"], json!(2));
    assert_eq!(
        snapshot["documents"].as_array().expect("documents").len(),
        2
    );
    let sync_replay = parse_json(&search_service_raw(
        &core,
        &["--json", "sync", "--idempotency-key", "ss-sync-1"],
        &[],
    ));
    assert_eq!(sync_replay, sync);
    let human_sync = search_service_raw(&core, &["sync", "--idempotency-key", "ss-sync-1"], &[]);
    assert!(human_sync.status.success());
    let human_text = String::from_utf8_lossy(&human_sync.stdout);
    assert!(human_text.contains("document_count=2"), "{human_text}");
    assert!(human_text.contains("index_generation="), "{human_text}");
    assert!(human_text.contains("snapshot_sha256="), "{human_text}");

    let status = parse_json(&search_service_raw(&core, &["--json", "get"], &[]));
    assert_eq!(status["enabled"], json!(true));
    assert_eq!(status["snapshot_exists"], json!(true));
    assert_eq!(status["snapshot_valid"], json!(true));
    assert_eq!(status["snapshot_in_sync"], json!(true));
    assert_eq!(status["snapshot_document_count"], json!(2));
    assert_eq!(status["snapshot_sha256"], sync["snapshot_sha256"]);
    assert_eq!(
        status["snapshot_index_generation"],
        sync["index_generation"]
    );

    let sync_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.search_service.sync".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("sync audit");
    assert_eq!(
        sync_audit
            .events
            .iter()
            .filter(|event| event.result == AuditOutcome::Ok)
            .count(),
        1
    );

    // Backup/restore preserves the service configuration while clearing the
    // derived snapshot; sync rebuilds it in the restored library.
    let backup_dir = tmp.path().join("search-backup");
    let backup_dir_str = backup_dir.to_string_lossy().into_owned();
    let runtime_str = core.runtime.to_string_lossy().into_owned();
    let backup_output = run_raw(&[
        "--runtime-dir",
        &runtime_str,
        "--json",
        "backup",
        "create",
        "--destination",
        &backup_dir_str,
    ]);
    let backup = parse_json(&backup_output);
    assert_eq!(backup["library_id"], json!(core.library_id()));
    let restored_library = tmp.path().join("search-restored-library");
    let restored_library_str = restored_library.to_string_lossy().into_owned();
    let restore_output = run_raw(&[
        "--runtime-dir",
        &runtime_str,
        "--json",
        "backup",
        "restore",
        "--backup-path",
        &backup_dir_str,
        "--target-path",
        &restored_library_str,
    ]);
    let restore = parse_json(&restore_output);
    assert_eq!(restore["library_id"], backup["library_id"]);
    assert_eq!(restore["derived_cleared"], json!(true));
    assert!(
        !restored_library
            .join("derived")
            .join("search_service")
            .join("snapshot.json")
            .exists()
    );
    let restored_runtime = tmp.path().join("search-restored-runtime");
    let restored = start_existing_core(&restored_library, &restored_runtime);
    let restored_status = parse_json(&search_service_raw(&restored, &["--json", "get"], &[]));
    assert_eq!(restored_status["enabled"], json!(true));
    assert_eq!(restored_status["endpoint"], json!("127.0.0.1:19001"));
    assert_eq!(restored_status["snapshot_exists"], json!(false));
    assert_eq!(restored_status["snapshot_valid"], json!(false));
    assert_eq!(restored_status["snapshot_in_sync"], json!(false));
    wait_search(&restored, "Alpha", 1);
    let restored_sync = parse_json(&search_service_raw(&restored, &["--json", "sync"], &[]));
    assert_eq!(restored_sync["document_count"], json!(2));
    let restored_after = parse_json(&search_service_raw(&restored, &["--json", "get"], &[]));
    assert_eq!(restored_after["snapshot_valid"], json!(true));
    assert_eq!(restored_after["snapshot_in_sync"], json!(true));

    // Turning the service off leaves query behavior unchanged.
    let disabled = parse_json(&search_service_raw(
        &core,
        &["--json", "set", "--enabled", "false"],
        &[],
    ));
    assert_eq!(disabled["enabled"], json!(false));
    assert_eq!(disabled["changed"], json!(true));
    let after_disable = parse_json(&search_service_raw(&core, &["--json", "get"], &[]));
    assert_eq!(after_disable["enabled"], json!(false));
    let after = cli_search(&core, "Alpha");
    let after_ids: Vec<String> = after["items"]
        .as_array()
        .expect("after items")
        .iter()
        .map(|item| item["asset_id"].as_str().expect("asset id").to_string())
        .collect();
    assert_eq!(after_ids, baseline_ids);
    assert!(
        after["retrieval"].get("search_service").is_none(),
        "{after}"
    );
}
