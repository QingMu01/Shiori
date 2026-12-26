use super::support::*;
use super::*;

#[test]
fn transfer_conflicts_placement_source_changed_and_stale_operations() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    source.write("art/a.png", &tiny_png(41));
    source.write("art/b.png", &tiny_png(42));
    source.write("art/c.png", &tiny_png(43));

    let (asset_a, _) = import_one(
        &mut source,
        item_with_metadata("art/a.png", Some("/art/blocked"), "Blocked A", vec![]),
    );
    let (asset_b, _) = import_one(
        &mut source,
        item_with_metadata("art/b.png", Some("/art/change"), "Changed B", vec![]),
    );
    let (asset_c, _) = import_one(
        &mut source,
        item_with_metadata("art/c.png", Some("/art/trashed"), "Trashed C", vec![]),
    );
    // Occupies the target placement used by asset_a.
    target.write("art/occupant.png", &tiny_png(44));
    let (occupant, _) = import_one(
        &mut target,
        item_with_metadata("art/occupant.png", Some("/art/blocked"), "Occupant", vec![]),
    );

    let source_library_id = source.admin.admin_server_info().unwrap().server.library_id;
    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;
    let package_root = source._tmp.path().join("packages");
    fs::create_dir_all(&package_root).unwrap();

    // Placement conflict blocks preflight and import; override resolves it.
    let target_preflight = preflight(
        &mut target.admin,
        TransferPreflightParams {
            asset_id: asset_a.clone(),
            target_library_id: None,
            target_placement: Some(Placement {
                path: "/art/blocked".to_string(),
            }),
        },
    );
    assert!(!target_preflight.can_import);
    assert!(
        target_preflight
            .blockers
            .iter()
            .any(|b| b.code == "placement_conflict")
    );
    assert_eq!(
        target_preflight.placement.current_asset_id.as_deref(),
        Some(occupant.as_str())
    );
    let package_a = package_root.join("a");
    let package_a_text = package_a.to_string_lossy().into_owned();
    source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-blocked".to_string(),
                asset_id: asset_a.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_a_text.clone(),
            },
            None,
        )
        .expect("export a");
    let blocked = expect_api_error(target.admin.admin_transfer_import(
        &TransferImportParams {
            transfer_id: "transfer-blocked".to_string(),
            source_library_id: source_library_id.clone(),
            package_dir: package_a_text.clone(),
            placement_override: None,
        },
        None,
    ));
    assert_eq!(blocked.code, ErrorCode::Conflict);
    assert_eq!(blocked.details["reason"], json!("placement_conflict"));
    assert_eq!(blocked.details["current_asset_id"], json!(occupant));
    let occupant_view = target.get_asset(&occupant);
    assert_eq!(occupant_view.lifecycle.status, LifecycleState::Active);
    let a_missing = target
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(
        a_missing.items[0].asset.is_none(),
        "conflict must not create target asset"
    );

    let overridden = target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "transfer-blocked".to_string(),
                source_library_id: source_library_id.clone(),
                package_dir: package_a_text,
                placement_override: Some(Placement {
                    path: "/art/unblocked".to_string(),
                }),
            },
            None,
        )
        .expect("import with override");
    assert_eq!(overridden.placement.path, "/art/unblocked");

    // Source changed after export -> finalize refuses without touching source.
    let package_b = package_root.join("b");
    let package_b_text = package_b.to_string_lossy().into_owned();
    let export_b = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-changed".to_string(),
                asset_id: asset_b.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_b_text.clone(),
            },
            None,
        )
        .expect("export b");
    let imported_b = target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "transfer-changed".to_string(),
                source_library_id: source_library_id.clone(),
                package_dir: package_b_text,
                placement_override: None,
            },
            None,
        )
        .expect("import b");
    assert_eq!(imported_b.asset_id, asset_b);
    let current_b = source.get_asset(&asset_b);
    source
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_b.clone(),
                    expected_metadata_revision: current_b.metadata_revision,
                    expected_version: Some(current_b.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("changed after export".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("modify after export");
    let changed = expect_api_error(source.admin.admin_transfer_finalize(
        &TransferFinalizeParams {
            transfer_id: "transfer-changed".to_string(),
            target_library_id: target_library_id.clone(),
            package_digest: export_b.package_digest.clone(),
        },
        None,
    ));
    assert_eq!(changed.code, ErrorCode::Conflict);
    assert_eq!(changed.details["reason"], json!("source_changed"));
    assert_eq!(
        changed.details["current"]["metadata_revision"],
        json!(current_b.metadata_revision + 1)
    );
    let b_source_after = source.get_asset(&asset_b);
    assert_eq!(b_source_after.lifecycle.status, LifecycleState::Active);
    let b_export_receipt = source
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: "transfer-changed".to_string(),
        })
        .unwrap();
    assert_eq!(b_export_receipt.export.unwrap().state, "exported");

    // Another operation trashing the source before finalize is a conflict.
    let package_c = package_root.join("c");
    let package_c_text = package_c.to_string_lossy().into_owned();
    let export_c = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-trashed".to_string(),
                asset_id: asset_c.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_c_text.clone(),
            },
            None,
        )
        .expect("export c");
    let imported_c = target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "transfer-trashed".to_string(),
                source_library_id: source_library_id.clone(),
                package_dir: package_c_text,
                placement_override: None,
            },
            None,
        )
        .expect("import c");
    assert_eq!(imported_c.asset_id, asset_c);
    source
        .admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_c.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash before finalize");
    let trashed = expect_api_error(source.admin.admin_transfer_finalize(
        &TransferFinalizeParams {
            transfer_id: "transfer-trashed".to_string(),
            target_library_id: target_library_id.clone(),
            package_digest: export_c.package_digest.clone(),
        },
        None,
    ));
    assert_eq!(trashed.code, ErrorCode::Conflict);
    assert_eq!(trashed.details["reason"], json!("asset_not_active"));

    // Missing finalize receipt and digest mismatches are stable errors.
    let missing = expect_api_error(source.admin.admin_transfer_finalize(
        &TransferFinalizeParams {
            transfer_id: "transfer-missing".to_string(),
            target_library_id: target_library_id.clone(),
            package_digest: export_c.package_digest.clone(),
        },
        None,
    ));
    assert_eq!(missing.code, ErrorCode::NotFound);
    let mismatch = expect_api_error(source.admin.admin_transfer_finalize(
        &TransferFinalizeParams {
            transfer_id: "transfer-trashed".to_string(),
            target_library_id: target_library_id.clone(),
            package_digest: "0".repeat(64),
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::Conflict);
    assert_eq!(mismatch.details["reason"], json!("package_digest_mismatch"));

    // Import into a library that already has the asset id fails clearly.
    let package_a2 = package_root.join("a2");
    let duplicate_source = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-a-again".to_string(),
                asset_id: asset_a.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_a2.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("export a again");
    let duplicate = expect_api_error(target.admin.admin_transfer_import(
        &TransferImportParams {
            transfer_id: "transfer-a-again".to_string(),
            source_library_id,
            package_dir: package_a2.to_string_lossy().into_owned(),
            placement_override: None,
        },
        None,
    ));
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert_eq!(duplicate.details["reason"], json!("asset_id_exists"));
    assert_eq!(duplicate_source.asset_id, asset_a);

    // Preflight on a blocked source reports the exact blocker.
    let blocked_export = preflight(
        &mut source.admin,
        TransferPreflightParams {
            asset_id: asset_c.clone(),
            target_library_id: Some(target_library_id),
            target_placement: None,
        },
    );
    assert!(!blocked_export.can_export);
    assert!(
        blocked_export
            .blockers
            .iter()
            .any(|b| b.code == "asset_not_active")
    );
}
