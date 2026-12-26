use super::support::*;
use super::*;

#[test]
fn search_service_admin_config_sync_idempotency_audit_and_backup_restore() {
    let mut ws = Workspace::start();
    let assets = ws.import_items(vec![
        samples::sample_manifest_item(SampleCode::A),
        samples::sample_manifest_item(SampleCode::B),
        samples::sample_manifest_item(SampleCode::C),
        samples::sample_manifest_item(SampleCode::D),
    ]);
    assert_eq!(assets.len(), 4);
    ws.wait_index_settled();

    let initial = ws.admin.admin_search_service_get().expect("get default");
    assert!(!initial.enabled);
    assert!(initial.endpoint.is_none());
    assert!(!initial.snapshot_exists);
    assert!(!initial.snapshot_valid);
    assert_eq!(initial.snapshot_document_count, 0);
    assert!(!initial.snapshot_in_sync);
    shiori_testkit::assert::assert_path_eq(&initial.snapshot_path, ws.snapshot_path());
    assert_eq!(
        initial.current_index_generation,
        ws.admin.server_info().unwrap().index_generation
    );

    // Validation.
    let missing_endpoint = expect_api_error(ws.admin.admin_search_service_set(
        &SearchServiceSetParams {
            enabled: true,
            endpoint: None,
        },
        None,
    ));
    assert_eq!(missing_endpoint.code, ErrorCode::InvalidRequest);
    assert_eq!(missing_endpoint.details["field"], json!("endpoint"));
    assert_eq!(
        missing_endpoint.details["reason"],
        json!("endpoint_required")
    );
    for (endpoint, reason) in [
        ("http://127.0.0.1:8080", "invalid_endpoint"),
        ("127.0.0.1:0", "invalid_endpoint"),
        ("localhost:8080", "invalid_endpoint"),
        (" 127.0.0.1:8080", "invalid_endpoint"),
        ("192.0.2.10:9000", "non_loopback_endpoint"),
        ("0.0.0.0:9000", "non_loopback_endpoint"),
    ] {
        let error = expect_api_error(ws.admin.admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(endpoint.to_string()),
            },
            None,
        ));
        assert_eq!(
            error.code,
            ErrorCode::InvalidRequest,
            "{endpoint}: {error:?}"
        );
        assert_eq!(error.details["field"], json!("endpoint"));
        assert_eq!(error.details["reason"], json!(reason));
    }
    let unknown = expect_api_error(ws.admin.call_value(
        "admin.search_service.set",
        json!({"enabled": false, "extra": 1}),
        None,
    ));
    assert_eq!(unknown.details["reason"], json!("unknown_field"));

    // First set writes audit + event.
    let first = ws
        .admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some("127.0.0.1:19001".to_string()),
            },
            Some("search-set-1"),
        )
        .expect("set");
    assert!(first.enabled);
    assert_eq!(first.endpoint.as_deref(), Some("127.0.0.1:19001"));
    assert!(first.changed);
    let replay = ws
        .admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some("127.0.0.1:19001".to_string()),
            },
            Some("search-set-1"),
        )
        .expect("replay");
    assert_eq!(replay, first);
    let unchanged = ws
        .admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some("127.0.0.1:19001".to_string()),
            },
            None,
        )
        .expect("unchanged");
    assert!(!unchanged.changed);
    let conflict = expect_api_error(ws.admin.admin_search_service_set(
        &SearchServiceSetParams {
            enabled: false,
            endpoint: None,
        },
        Some("search-set-1"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    let audit = ws
        .admin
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
    let events = ws
        .admin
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

    // Data sessions cannot use admin search service methods.
    let (_sid, mut data) = ws.issue_session("search-service-agent", CapabilityTier::ReadOnly);
    for result in [
        data.admin_search_service_get().map(|_| ()),
        data.admin_search_service_set(
            &SearchServiceSetParams {
                enabled: false,
                endpoint: None,
            },
            None,
        )
        .map(|_| ()),
        data.admin_search_service_sync(None).map(|_| ()),
    ] {
        let error = expect_api_error(result);
        assert_eq!(error.code, ErrorCode::CapabilityRequired);
    }

    // Sync writes a private, valid snapshot with the active current versions.
    let sync = ws
        .admin
        .admin_search_service_sync(Some("search-sync-1"))
        .expect("sync");
    assert_eq!(
        sync.library_id,
        ws.admin.admin_server_info().unwrap().server.library_id
    );
    assert_eq!(
        sync.index_generation,
        ws.admin.server_info().unwrap().index_generation
    );
    assert_eq!(sync.document_count, 4);
    assert_eq!(sync.snapshot_sha256.len(), 64);
    shiori_testkit::assert::assert_path_eq(&sync.snapshot_path, ws.snapshot_path());
    let sync_replay = ws
        .admin
        .admin_search_service_sync(Some("search-sync-1"))
        .expect("sync replay");
    assert_eq!(sync_replay, sync);
    let snapshot = load_snapshot_file(&ws.snapshot_path()).expect("snapshot");
    assert_eq!(snapshot.schema_version, SNAPSHOT_SCHEMA_VERSION);
    assert_eq!(snapshot.library_id, sync.library_id);
    assert_eq!(snapshot.index_generation, sync.index_generation);
    assert_eq!(snapshot.documents.len(), 4);
    let mut snapshot_pairs: Vec<(String, String)> = snapshot
        .documents
        .iter()
        .map(|doc| (doc.asset_id.clone(), doc.version_id.clone()))
        .collect();
    snapshot_pairs.sort();
    let mut imported_pairs = assets.clone();
    imported_pairs.sort();
    assert_eq!(snapshot_pairs, imported_pairs);
    let bytes = fs::read(ws.snapshot_path()).expect("snapshot bytes");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&bytes),
        sync.snapshot_sha256
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = fs::metadata(ws.snapshot_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        let dir_mode = fs::metadata(ws.snapshot_path().parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
    let status = ws.admin.admin_search_service_get().expect("status");
    assert!(status.enabled);
    assert!(status.snapshot_exists && status.snapshot_valid && status.snapshot_in_sync);
    assert_eq!(status.snapshot_document_count, 4);
    assert_eq!(
        status.snapshot_index_generation,
        Some(sync.index_generation)
    );
    assert_eq!(
        status.snapshot_sha256.as_deref(),
        Some(sync.snapshot_sha256.as_str())
    );

    // Backup and restore retain the service configuration, clear derived
    // state, and allow rebuilding the snapshot in the restored library.
    let backup_dir = ws._tmp.path().join("backup");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    let restored = ws._tmp.path().join("restored-library");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore");
    assert_eq!(restore.library_id, backup.library_id);
    assert!(restore.derived_cleared);
    assert!(
        !restored
            .join("derived")
            .join("search_service")
            .join("snapshot.json")
            .exists()
    );

    ws.stop();
    let restored_runtime = ws._tmp.path().join("restored-runtime");
    let restored_log = ws._tmp.path().join("restored-core.log");
    let envs = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
    ];
    let mut restored_proc = CoreServer::spawn(
        &shiori_testkit::shiori_core_bin!(),
        &restored,
        &restored_runtime,
        &restored_log,
        &envs,
    );
    let mut restored_admin = restored_proc.wait_ready();
    let restored_status = restored_admin
        .admin_search_service_get()
        .expect("restored status");
    assert!(restored_status.enabled);
    assert_eq!(restored_status.endpoint.as_deref(), Some("127.0.0.1:19001"));
    assert!(!restored_status.snapshot_exists);
    wait_admin_index_settled(&mut restored_admin);
    let restored_sync = restored_admin
        .admin_search_service_sync(None)
        .expect("restored sync");
    wait_admin_index_settled(&mut restored_admin);
    assert_eq!(restored_sync.document_count, 4);
    assert_eq!(
        restored_sync.library_id,
        restored_admin
            .admin_server_info()
            .unwrap()
            .server
            .library_id
    );
    let restored_status = restored_admin
        .admin_search_service_get()
        .expect("restored synced status");
    assert!(restored_status.snapshot_valid && restored_status.snapshot_in_sync);
    restored_proc.stop();
}

// ---------------------------------------------------------------------------
// 2. Parity with in-process lexical search and scope/version invalidation
// ---------------------------------------------------------------------------
