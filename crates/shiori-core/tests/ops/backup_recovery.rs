use super::support::*;
use super::*;

#[test]
fn fault_backup_and_restore_staging_cleanup_and_retry() {
    // Backup staging fault leaves no destination; retry cleans the stale
    // staging directory and succeeds.
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "backup.after_staging_before_rename",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let destination = ws.tmp_path("fault-backup").join("out");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    let _ = ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: destination.to_string_lossy().into_owned(),
        },
        None,
    );
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(!destination.exists());
    let parent = destination.parent().unwrap().to_path_buf();
    let staging_names = |parent: &Path| -> Vec<String> {
        fs::read_dir(parent)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".shiori-backup-") && name.ends_with(".tmp"))
            .collect()
    };
    assert_eq!(staging_names(&parent).len(), 1);
    let (proc2, admin2) = start_core(
        &ws.library,
        &ws.runtime,
        &ws._log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    ws.proc = Some(proc2);
    ws.admin = admin2;
    let info = ws.backup(&destination, None);
    assert!(destination.is_dir());
    assert_eq!(
        PathBuf::from(&info.path),
        fs::canonicalize(&destination).unwrap_or(destination.clone())
    );
    assert!(staging_names(&parent).is_empty());
    ws.stop();

    // Restore staging fault leaves no target; retry cleans staging and
    // succeeds.
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "restore.after_staging_before_rename",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let backup_dest = ws.tmp_path("fault-restore-backup").join("source");
    let info = ws.backup(&backup_dest, None);
    let target_parent = ws.tmp_path("fault-restore-target");
    fs::create_dir_all(&target_parent).unwrap();
    let target = target_parent.join("library");
    let _ = ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: info.path.clone(),
            target_path: target.to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        None,
    );
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(!target.exists());
    let staging_names = |parent: &Path| -> Vec<String> {
        fs::read_dir(parent)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".shiori-restore-") && name.ends_with(".tmp"))
            .collect()
    };
    assert_eq!(staging_names(&target_parent).len(), 1);
    let (proc2, admin2) = start_core(
        &ws.library,
        &ws.runtime,
        &ws._log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    ws.proc = Some(proc2);
    ws.admin = admin2;
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("retry restore");
    assert!(target.join("catalog.db").is_file());
    assert_eq!(restored.library_id, info.library_id);
    assert!(staging_names(&target_parent).is_empty());
    ws.stop();
}

#[test]
fn backup_cleanup_preserves_foreign_staging_and_concurrent_processes() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_BACKUP_DELAY_MS", "800")]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));

    let parent = ws.tmp_path("shared-backup-parent");
    fs::create_dir_all(&parent).unwrap();
    let sentinel_backup = parent.join(".shiori-backup-other-process.tmp");
    let sentinel_restore = parent.join(".shiori-restore-other-process.tmp");
    let markerless_backup = parent.join(format!(".shiori-backup-{}.tmp", uuid::Uuid::new_v4()));
    let markerless_restore = parent.join(format!(".shiori-restore-{}.tmp", uuid::Uuid::new_v4()));
    for dir in [
        &sentinel_backup,
        &sentinel_restore,
        &markerless_backup,
        &markerless_restore,
    ] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("sentinel"), b"keep").unwrap();
    }

    let mut ws2 = Workspace::start_env(&[("SHIORI_TEST_BACKUP_DELAY_MS", "600")]);
    let (_asset2, version2) = ws2.import_sample(SampleCode::D);
    ws2.wait_derived_ready(std::slice::from_ref(&version2));

    let dest1 = parent.join("backup-one");
    let dest2 = parent.join("backup-two");
    let runtime1 = ws.runtime.clone();
    let dest1_string = dest1.to_string_lossy().into_owned();
    let first = std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime1).expect("connect admin 1");
        client
            .admin_backup_create(
                &BackupCreateParams {
                    destination: dest1_string,
                },
                None,
            )
            .expect("backup one")
    });
    wait_for("condition", Duration::from_secs(5), || {
        fs::read_dir(&parent).unwrap().flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(".shiori-backup-")
                && name.ends_with(".tmp")
                && entry.path().join("catalog.db").is_file()
        })
    });
    std::thread::sleep(Duration::from_millis(120));
    // The second Core runs cleanup while the first Core's staging directory is
    // live (marker locked); it must leave that staging directory alone.
    let info2 = ws2.backup(&dest2, None);
    let info1 = first.join().expect("backup thread");
    assert!(dest1.is_dir());
    assert_eq!(info2.backup_id.len(), 36);
    assert_eq!(info1.backup_id.len(), 36);
    let expected_backup = {
        let mut names = vec![
            ".shiori-backup-other-process.tmp".to_string(),
            markerless_backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ];
        names.sort();
        names
    };
    assert_eq!(staging_entries(&parent, ".shiori-backup-"), expected_backup);
    assert!(sentinel_restore.is_dir());
    assert!(markerless_restore.is_dir());

    // A crash-leftover staging directory from this implementation (valid
    // marker + unlocked, i.e. owner dead) is cleaned on the next operation.
    let stale_id = uuid::Uuid::new_v4().to_string();
    let stale_dir = parent.join(format!(".shiori-backup-{stale_id}.tmp"));
    let stale_marker = parent.join(format!(".shiori-backup-{stale_id}.stage"));
    fs::create_dir_all(&stale_dir).unwrap();
    fs::write(stale_dir.join("leftover"), b"x").unwrap();
    fs::write(
        &stale_marker,
        serde_json::to_vec(&json!({
            "version": 1,
            "operation": "backup",
            "staging_id": stale_id,
            "created_at_epoch": 1,
            "pid": 1
        }))
        .unwrap(),
    )
    .unwrap();
    let _info3 = ws.backup(&parent.join("backup-three"), None);
    assert!(!stale_dir.exists());
    assert!(!stale_marker.exists());
    assert_eq!(staging_entries(&parent, ".shiori-backup-"), expected_backup);

    // Restore cleanup also leaves foreign/unknown staging directories alone.
    let target = parent.join("restored-library");
    ws.admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info1.path.clone(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(info1.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("restore");
    assert!(target.join("catalog.db").is_file());
    let expected_restore = {
        let mut names = vec![
            ".shiori-restore-other-process.tmp".to_string(),
            markerless_restore
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ];
        names.sort();
        names
    };
    assert_eq!(
        staging_entries(&parent, ".shiori-restore-"),
        expected_restore
    );
    assert!(marker_entries(&parent).is_empty());
    ws2.stop();
    ws.stop();
}

#[test]
fn fault_backup_after_rename_recovers_with_same_idempotency_key() {
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "backup.after_rename_before_commit",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let destination = ws.tmp_path("recover-backup").join("published");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    let params = BackupCreateParams {
        destination: destination.to_string_lossy().into_owned(),
    };
    let _ = ws
        .admin
        .admin_backup_create(&params, Some("backup-recover-key"));
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(destination.is_dir());
    let manifest_bytes = fs::read(destination.join("backup.json")).expect("manifest");
    let manifest: Value = serde_json::from_slice(&manifest_bytes).expect("manifest json");
    let published_sha = shiori_core::process::auth::sha256_hex(&manifest_bytes);
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.create'"
        ),
        0
    );
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM idempotency WHERE method = 'admin.backup.create'"
        ),
        0
    );
    assert_eq!(pending_publication_count(&ws.library), 1);
    assert_eq!(marker_entries(destination.parent().unwrap()).len(), 1);

    restart_with_test_faults(&mut ws);
    let recovered = ws
        .admin
        .admin_backup_create(&params, Some("backup-recover-key"))
        .expect("recover backup");
    assert_eq!(
        recovered.backup_id,
        manifest["backup_id"].as_str().unwrap().to_string()
    );
    assert_eq!(recovered.snapshot_sha256, published_sha);
    assert_eq!(
        PathBuf::from(&recovered.path),
        fs::canonicalize(destination.parent().unwrap())
            .unwrap()
            .join(destination.file_name().unwrap())
    );
    assert_eq!(
        recovered.blob_count,
        manifest["blobs"].as_array().unwrap().len() as u64
    );
    assert_eq!(pending_publication_count(&ws.library), 0);
    assert!(marker_entries(destination.parent().unwrap()).is_empty());
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.create'"
        ),
        1
    );
    let replay = ws
        .admin
        .admin_backup_create(&params, Some("backup-recover-key"))
        .expect("replay recovered backup");
    assert_eq!(replay, recovered);
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.create'"
        ),
        1
    );
    ws.stop();
}

#[test]
fn fault_restore_after_rename_recovers_with_same_idempotency_key() {
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "restore.after_rename_before_commit",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let backup_dest = ws.tmp_path("recover-restore-source").join("backup");
    let info = ws.backup(&backup_dest, None);
    let target_parent = ws.tmp_path("recover-restore-target");
    fs::create_dir_all(&target_parent).unwrap();
    let target = target_parent.join("library");
    let params = BackupRestoreParams {
        backup_path: info.path.clone(),
        target_path: target.to_string_lossy().into_owned(),
        expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
    };
    let _ = ws
        .admin
        .admin_backup_restore(&params, Some("restore-recover-key"));
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(target.is_dir());
    let catalog_before = fs::read(target.join("catalog.db")).expect("published catalog");
    let meta_before = fs::read(target.join("library.json")).expect("published meta");
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.restore'"
        ),
        0
    );
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM idempotency WHERE method = 'admin.backup.restore'"
        ),
        0
    );
    assert_eq!(pending_publication_count(&ws.library), 1);
    assert_eq!(marker_entries(&target_parent).len(), 1);

    restart_with_test_faults(&mut ws);
    let recovered = ws
        .admin
        .admin_backup_restore(&params, Some("restore-recover-key"))
        .expect("recover restore");
    assert_eq!(recovered.library_id, info.library_id);
    assert_eq!(recovered.backup_id, info.backup_id);
    assert_eq!(recovered.snapshot_sha256, info.snapshot_sha256);
    assert_eq!(recovered.blobs_verified, info.blob_count);
    assert_eq!(fs::read(target.join("catalog.db")).unwrap(), catalog_before);
    assert_eq!(fs::read(target.join("library.json")).unwrap(), meta_before);
    assert_eq!(pending_publication_count(&ws.library), 0);
    assert!(marker_entries(&target_parent).is_empty());
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.restore'"
        ),
        1
    );
    let replay = ws
        .admin
        .admin_backup_restore(&params, Some("restore-recover-key"))
        .expect("replay recovered restore");
    assert_eq!(replay, recovered);
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.restore'"
        ),
        1
    );
    ws.stop();
}

#[test]
fn pending_publication_does_not_claim_preexisting_destinations() {
    // Backup: crash after pending record before rename; a user directory that
    // appears at the destination must remain a conflict, not be claimed.
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "backup.after_pending_before_rename",
    )]);
    let (asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let dest = ws.tmp_path("pending-backup").join("target");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let backup_params = BackupCreateParams {
        destination: dest.to_string_lossy().into_owned(),
    };
    let _ = ws
        .admin
        .admin_backup_create(&backup_params, Some("pending-backup-key"));
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(!dest.exists());
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("user-file"), b"keep").unwrap();

    restart_with_test_faults(&mut ws);
    let conflict = expect_api_error(
        ws.admin
            .admin_backup_create(&backup_params, Some("pending-backup-key")),
    );
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("backup_destination_exists")
    );
    assert_eq!(fs::read(dest.join("user-file")).unwrap(), b"keep");
    assert_eq!(pending_publication_count(&ws.library), 0);
    // A later operation cleans the crashed staging directory and marker.
    let _ = ws.backup(&dest.parent().unwrap().join("other"), None);
    assert!(marker_entries(dest.parent().unwrap()).is_empty());
    assert!(staging_entries(dest.parent().unwrap(), ".shiori-backup-").is_empty());
    ws.stop();

    // Restore: same guarantee for a user-created target directory.
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "restore.after_pending_before_rename",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let info = ws.backup(&ws.tmp_path("pending-restore-source").join("backup"), None);
    let target_parent = ws.tmp_path("pending-restore-target");
    fs::create_dir_all(&target_parent).unwrap();
    let target = target_parent.join("library");
    let restore_params = BackupRestoreParams {
        backup_path: info.path.clone(),
        target_path: target.to_string_lossy().into_owned(),
        expected_snapshot_sha256: None,
    };
    let _ = ws
        .admin
        .admin_backup_restore(&restore_params, Some("pending-restore-key"));
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(!target.exists());
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("user-file"), b"keep").unwrap();

    restart_with_test_faults(&mut ws);
    let conflict = expect_api_error(
        ws.admin
            .admin_backup_restore(&restore_params, Some("pending-restore-key")),
    );
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(conflict.details["reason"], json!("target_exists"));
    assert_eq!(fs::read(target.join("user-file")).unwrap(), b"keep");
    assert_eq!(pending_publication_count(&ws.library), 0);
    let _ = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: target_parent.join("other").to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("later restore cleanup");
    assert!(staging_entries(&target_parent, ".shiori-restore-").is_empty());
    ws.stop();
    let _ = asset;
}
