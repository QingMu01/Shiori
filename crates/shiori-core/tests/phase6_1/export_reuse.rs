use super::support::*;
use super::*;

#[test]
fn transfer_export_reuses_verified_package_and_recovers_missing_package() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    source.write("art/recover.png", &tiny_png(71));
    let (asset_id, _) = import_one(&mut source, item("art/recover.png"));
    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;
    let package_dir = source._tmp.path().join("recover-package");
    let package_text = package_dir.to_string_lossy().into_owned();

    let first = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-recover".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_text.clone(),
            },
            None,
        )
        .expect("initial export");
    assert!(!first.already_exported);
    let original_manifest = fs::read(package_dir.join("transfer.json")).unwrap();

    // Simulate a crash after package publication but before receipt/state
    // persistence: remove the receipt row while the package remains intact.
    source.stop();
    {
        let db = Connection::open(source.library.join("catalog.db")).unwrap();
        db.execute(
            "DELETE FROM transfer_receipts WHERE transfer_id = 'transfer-recover'",
            [],
        )
        .unwrap();
    }
    source.restart();
    let reused = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-recover".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_text.clone(),
            },
            None,
        )
        .expect("reuse package");
    assert!(reused.already_exported);
    assert_eq!(reused.package_digest, first.package_digest);
    assert_eq!(
        fs::read(package_dir.join("transfer.json")).unwrap(),
        original_manifest
    );
    let status = source
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: "transfer-recover".to_string(),
        })
        .expect("status after reuse");
    assert_eq!(status.export.expect("receipt").state, "exported");

    // If the package disappears while the receipt remains, the next export
    // rebuilds the package from the unchanged source.
    source.stop();
    fs::remove_dir_all(&package_dir).unwrap();
    source.restart();
    let rebuilt = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-recover".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_text,
            },
            None,
        )
        .expect("rebuild package");
    assert!(rebuilt.already_exported);
    assert_eq!(rebuilt.package_digest, first.package_digest);
    assert!(package_dir.join("transfer.json").is_file());
    assert_eq!(fs::read_dir(package_dir.join("blobs")).unwrap().count(), 1);
}

#[test]
fn transfer_package_path_validation_and_existing_package_conflict() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    source.write("art/pathcheck.png", &tiny_png(87));
    let (asset_id, _) = import_one(&mut source, item("art/pathcheck.png"));
    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;

    // Reserved `.shiori-` parent segment and non-portable parent segment.
    let reserved_parent = source._tmp.path().join(".shiori-bad-parent").join("child");
    fs::create_dir_all(&reserved_parent).unwrap();
    let reserved_package = reserved_parent.join("package");
    let error = expect_api_error(source.admin.admin_transfer_export(
        &TransferExportParams {
            transfer_id: "bad-parent-transfer".to_string(),
            asset_id: asset_id.clone(),
            target_library_id: target_library_id.clone(),
            package_dir: reserved_package.to_string_lossy().into_owned(),
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("invalid_package_dir"));
    #[cfg(unix)]
    {
        let odd_parent = source._tmp.path().join("bad-name ").join("child");
        fs::create_dir_all(&odd_parent).unwrap();
        let odd_package = odd_parent.join("package");
        let error = expect_api_error(source.admin.admin_transfer_export(
            &TransferExportParams {
                transfer_id: "bad-portable-transfer".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: odd_package.to_string_lossy().into_owned(),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["reason"], json!("invalid_package_dir"));
    }

    // Existing empty/corrupt package directories map to package_dir_conflict.
    let empty_package = source._tmp.path().join("existing-empty-package");
    fs::create_dir_all(&empty_package).unwrap();
    let empty_error = expect_api_error(source.admin.admin_transfer_export(
        &TransferExportParams {
            transfer_id: "corrupt-package-empty".to_string(),
            asset_id: asset_id.clone(),
            target_library_id: target_library_id.clone(),
            package_dir: empty_package.to_string_lossy().into_owned(),
        },
        None,
    ));
    assert_eq!(empty_error.code, ErrorCode::Conflict);
    assert_eq!(empty_error.details["reason"], json!("package_dir_conflict"));
    assert_eq!(
        empty_error.details["existing_reason"],
        json!("manifest_missing")
    );

    let corrupt_package = source._tmp.path().join("existing-corrupt-package");
    fs::create_dir_all(&corrupt_package).unwrap();
    fs::write(corrupt_package.join("transfer.json"), b"{not valid json").unwrap();
    let corrupt_error = expect_api_error(source.admin.admin_transfer_export(
        &TransferExportParams {
            transfer_id: "corrupt-package-invalid".to_string(),
            asset_id,
            target_library_id,
            package_dir: corrupt_package.to_string_lossy().into_owned(),
        },
        None,
    ));
    assert_eq!(corrupt_error.code, ErrorCode::Conflict);
    assert_eq!(
        corrupt_error.details["reason"],
        json!("package_dir_conflict")
    );
    assert_eq!(
        corrupt_error.details["existing_reason"],
        json!("manifest_invalid")
    );
}

#[test]
fn transfer_export_cleans_created_package_on_idempotency_conflict() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    source.write("art/idem.png", &tiny_png(88));
    let (asset_id, _) = import_one(&mut source, item("art/idem.png"));
    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;
    let package_root = source._tmp.path().join("idem-packages");
    fs::create_dir_all(&package_root).unwrap();
    let first_package = package_root.join("first");
    let second_package = package_root.join("second");

    source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "idem-first".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: first_package.to_string_lossy().into_owned(),
            },
            Some("shared-export-key"),
        )
        .expect("first export");
    assert!(first_package.is_dir());

    let conflict = expect_api_error(source.admin.admin_transfer_export(
        &TransferExportParams {
            transfer_id: "idem-second".to_string(),
            asset_id: asset_id.clone(),
            target_library_id,
            package_dir: second_package.to_string_lossy().into_owned(),
        },
        Some("shared-export-key"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    assert!(first_package.is_dir(), "existing valid package must remain");
    assert!(
        !second_package.exists(),
        "package created before idempotency conflict must be cleaned"
    );
    let status = source
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: "idem-second".to_string(),
        })
        .unwrap();
    assert!(status.export.is_none());
}
