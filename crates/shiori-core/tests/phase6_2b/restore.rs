use super::support::*;
use super::*;

#[test]
fn search_service_rechecks_non_loopback_endpoint_at_use_and_after_restore() {
    let mut ws = Workspace::start_with_envs(&[("SHIORI_ALLOW_REMOTE_SEARCH_SERVICE", "1")]);
    let (a, _a_v) = ws.import_sample(SampleCode::A, "Zephyr Alpha", "zephyr alpha", &["group-a"]);
    ws.wait_index_settled();
    let baseline = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&baseline), vec![a.clone()]);

    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some("192.0.2.10:9000".to_string()),
            },
            None,
        )
        .expect("set remote endpoint while allowed");
    // Restart Core without the explicit switch; the stored non-loopback
    // endpoint must be rejected before any connection attempt.
    ws.restart();
    let blocked = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&blocked), vec![a.clone()]);
    assert_service_fallback(&blocked, Some("endpoint_not_allowed"));
    let sync_error = expect_api_error(ws.admin.admin_search_service_sync(None));
    assert_eq!(sync_error.code, ErrorCode::InvalidRequest);
    assert_eq!(sync_error.details["reason"], json!("non_loopback_endpoint"));

    // The restored library keeps the setting but rechecks the current switch.
    let backup_dir = ws._tmp.path().join("remote-backup");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    let restored = ws._tmp.path().join("remote-restored");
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
    ws.stop();
    let restored_runtime = ws._tmp.path().join("remote-runtime");
    let restored_log = ws._tmp.path().join("remote-core.log");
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
    wait_admin_index_settled(&mut restored_admin);
    let status = restored_admin
        .admin_search_service_get()
        .expect("restored status");
    assert!(status.enabled);
    assert_eq!(status.endpoint.as_deref(), Some("192.0.2.10:9000"));
    let restored_result = search_full(&mut restored_admin, "zephyr");
    assert_eq!(search_ids(&restored_result), vec![a]);
    assert_service_fallback(&restored_result, Some("endpoint_not_allowed"));
    let sync_error = expect_api_error(restored_admin.admin_search_service_sync(None));
    assert_eq!(sync_error.code, ErrorCode::InvalidRequest);
    assert_eq!(sync_error.details["reason"], json!("non_loopback_endpoint"));
    restored_proc.stop();
}
