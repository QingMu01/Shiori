use super::support::*;
use super::*;

#[test]
fn transfer_model_package_preserves_files_and_lazy_derivations() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    source.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", true, false).as_bytes(),
    );
    source.write("models/hero_tex.png", &texture_png(16, 16));
    let (asset_id, version_id) = import_one(
        &mut source,
        item_with_files(
            "models/hero.gltf",
            vec![("texture", "models/hero_tex.png", "hero_tex.png")],
        ),
    );
    let source_view = source.get_asset(&asset_id);
    assert_eq!(source_view.asset_class, AssetClass::Model);
    assert_eq!(source_view.version.file_refs.len(), 2);
    let relative_paths: Vec<Option<String>> = source_view
        .version
        .file_refs
        .iter()
        .map(|file_ref| file_ref.relative_path.clone())
        .collect();
    assert!(
        relative_paths.iter().all(Option::is_some),
        "{relative_paths:?}"
    );

    let package_dir = source._tmp.path().join("model-package");
    let source_library_id = source.admin.admin_server_info().unwrap().server.library_id;
    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;
    let export = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-model".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("export model");
    let import = target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "transfer-model".to_string(),
                source_library_id: source_library_id.clone(),
                package_dir: package_dir.to_string_lossy().into_owned(),
                placement_override: None,
            },
            None,
        )
        .expect("import model");
    assert_eq!(import.asset_id, asset_id);
    assert_eq!(import.current_version_id, version_id);

    let target_view = target.get_asset(&asset_id);
    assert_eq!(target_view.asset_class, AssetClass::Model);
    assert_eq!(target_view.version.version_id, version_id);
    let target_paths: Vec<Option<String>> = target_view
        .version
        .file_refs
        .iter()
        .map(|file_ref| file_ref.relative_path.clone())
        .collect();
    assert_eq!(target_paths, relative_paths);

    // Lazy content profile + model preview + search availability after import.
    let inspected = target
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("target inspect model");
    assert_eq!(inspected.capability.asset_class, AssetClass::Model);
    assert_eq!(inspected.capability.format_id, "gltf_json");
    assert!(inspected.units_summary.total > 0);
    let preview = target
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("target model preview");
    assert!(!preview.preview.frames.is_empty());
    let preview_read = target
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("target preview read");
    assert!(!preview_read.data_base64.is_empty());
    let search = target
        .admin
        .assets_search(&SearchParams {
            query: Some("hero.gltf".to_string()),
            filters: SearchFilters {
                format_id: Some("gltf_json".to_string()),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("target search model");
    assert!(search.items.iter().any(|card| card.asset_id == asset_id));

    // Export from the target to a third library path for verification.
    let third_package = target._tmp.path().join("model-reexport");
    let reexport = target
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-model-2".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: "third-library".to_string(),
                package_dir: third_package.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("re-export model");
    assert_ne!(reexport.package_digest, export.package_digest);
    assert_eq!(reexport.version_ids, export.version_ids);
    assert_eq!(reexport.total_size_bytes, export.total_size_bytes);
    assert_ne!(source_library_id, target_library_id);
    // Finalize the model transfer.
    let finalize = source
        .admin
        .admin_transfer_finalize(
            &TransferFinalizeParams {
                transfer_id: "transfer-model".to_string(),
                target_library_id: target_library_id.clone(),
                package_digest: export.package_digest.clone(),
            },
            None,
        )
        .expect("finalize model");
    assert_eq!(finalize.lifecycle.status, LifecycleState::Trashed);
    assert_eq!(
        source.get_asset(&asset_id).lifecycle.status,
        LifecycleState::Trashed
    );
}

#[test]
fn transfer_package_reuse_detects_placement_rights_metadata_and_version_changes() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;
    let package_root = source._tmp.path().join("reuse-packages");
    fs::create_dir_all(&package_root).unwrap();

    // Unchanged source reuses the pre-existing verified package idempotently.
    source.write("art/same.png", &tiny_png(81));
    let (same_asset, _) = import_one(
        &mut source,
        item_with_metadata("art/same.png", Some("/art/same"), "Same", vec![]),
    );
    let same_package = package_root.join("same");
    let same_text = same_package.to_string_lossy().into_owned();
    let same_first = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "reuse-same".to_string(),
                asset_id: same_asset.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: same_text.clone(),
            },
            None,
        )
        .expect("export same");
    let same_manifest = fs::read(same_package.join("transfer.json")).unwrap();
    delete_transfer_receipts(&mut source, "reuse-same");
    let same_reused = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "reuse-same".to_string(),
                asset_id: same_asset.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: same_text,
            },
            None,
        )
        .expect("reuse unchanged package");
    assert!(same_reused.already_exported);
    assert_eq!(same_reused.package_digest, same_first.package_digest);
    assert_eq!(
        fs::read(same_package.join("transfer.json")).unwrap(),
        same_manifest
    );

    // Placement move without metadata revision change.
    source.write("art/move.png", &tiny_png(82));
    let (move_asset, _) = import_one(
        &mut source,
        item_with_metadata("art/move.png", Some("/art/move-a"), "Move", vec![]),
    );
    let move_package = package_root.join("move");
    let move_text = move_package.to_string_lossy().into_owned();
    source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "reuse-move".to_string(),
                asset_id: move_asset.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: move_text.clone(),
            },
            None,
        )
        .expect("export move");
    delete_transfer_receipts(&mut source, "reuse-move");
    let moved = source
        .admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: move_asset.clone(),
                    expected_version: None,
                    expected_placement: Some(Placement {
                        path: "/art/move-a".to_string(),
                    }),
                    placement: Placement {
                        path: "/art/move-b".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move after export");
    assert_eq!(moved.success_count, 1);
    let move_changed = expect_api_error(source.admin.admin_transfer_export(
        &TransferExportParams {
            transfer_id: "reuse-move".to_string(),
            asset_id: move_asset.clone(),
            target_library_id: target_library_id.clone(),
            package_dir: move_text,
        },
        None,
    ));
    assert_eq!(move_changed.code, ErrorCode::Conflict);
    assert_eq!(move_changed.details["reason"], json!("source_changed"));
    let move_changes = move_changed.details["changes"].as_array().unwrap();
    assert!(
        move_changes
            .iter()
            .any(|value| value == "asset.placement.path"),
        "{move_changed:?}"
    );

    // Rights revise without metadata revision change.
    source.write("art/rights.png", &tiny_png(83));
    let (rights_asset, _) = import_one(
        &mut source,
        item_with_metadata("art/rights.png", Some("/art/rights"), "Rights", vec![]),
    );
    let rights_package = package_root.join("rights");
    let rights_text = rights_package.to_string_lossy().into_owned();
    source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "reuse-rights".to_string(),
                asset_id: rights_asset.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: rights_text.clone(),
            },
            None,
        )
        .expect("export rights");
    delete_transfer_receipts(&mut source, "reuse-rights");
    let mut updates = BTreeMap::new();
    updates.insert(
        "license_scope".to_string(),
        RightsFieldUpdate {
            known: true,
            value: Some("internal".to_string()),
        },
    );
    source
        .admin
        .admin_rights_revise(
            &AdminRightsReviseParams {
                asset_id: rights_asset.clone(),
                expected_revision: 1,
                updates,
                reason: Some("revise after export".to_string()),
            },
            None,
        )
        .expect("rights revise after export");
    let rights_changed = expect_api_error(source.admin.admin_transfer_export(
        &TransferExportParams {
            transfer_id: "reuse-rights".to_string(),
            asset_id: rights_asset.clone(),
            target_library_id: target_library_id.clone(),
            package_dir: rights_text,
        },
        None,
    ));
    assert_eq!(rights_changed.code, ErrorCode::Conflict);
    assert_eq!(rights_changed.details["reason"], json!("source_changed"));
    assert!(
        rights_changed.details["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value
                .as_str()
                .is_some_and(|path| path.starts_with("asset.rights"))),
        "{rights_changed:?}"
    );

    // Metadata write without placement or version change.
    source.write("art/meta.png", &tiny_png(84));
    let (meta_asset, _) = import_one(
        &mut source,
        item_with_metadata("art/meta.png", Some("/art/meta"), "Meta", vec![]),
    );
    let meta_package = package_root.join("meta");
    let meta_text = meta_package.to_string_lossy().into_owned();
    source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "reuse-meta".to_string(),
                asset_id: meta_asset.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: meta_text.clone(),
            },
            None,
        )
        .expect("export meta");
    delete_transfer_receipts(&mut source, "reuse-meta");
    let meta_view = source.get_asset(&meta_asset);
    source
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: meta_asset.clone(),
                    expected_metadata_revision: meta_view.metadata_revision,
                    expected_version: Some(meta_view.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("metadata changed after export".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("metadata update after export");
    let meta_changed = expect_api_error(source.admin.admin_transfer_export(
        &TransferExportParams {
            transfer_id: "reuse-meta".to_string(),
            asset_id: meta_asset.clone(),
            target_library_id: target_library_id.clone(),
            package_dir: meta_text,
        },
        None,
    ));
    assert_eq!(meta_changed.code, ErrorCode::Conflict);
    assert_eq!(meta_changed.details["reason"], json!("source_changed"));
    assert!(
        meta_changed.details["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value.as_str().is_some_and(|path| path.contains("metadata"))),
        "{meta_changed:?}"
    );

    // New version (same version/metadata checks would have been insufficient
    // only for placement/rights, but version changes must also be detected).
    source.write("art/version-a.png", &tiny_png(85));
    source.write("art/version-b.png", &tiny_png(86));
    let (version_asset, version_one) = import_one(&mut source, item("art/version-a.png"));
    let version_package = package_root.join("version");
    let version_text = version_package.to_string_lossy().into_owned();
    source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "reuse-version".to_string(),
                asset_id: version_asset.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: version_text.clone(),
            },
            None,
        )
        .expect("export version");
    delete_transfer_receipts(&mut source, "reuse-version");
    let root_id = source.add_root();
    let replaced = source
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: version_asset.clone(),
                expected_version: version_one.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "art/version-b.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: Some(true),
                dry_run: None,
            },
            None,
        )
        .expect("replace content after export");
    assert!(replaced.applied);
    let version_changed = expect_api_error(source.admin.admin_transfer_export(
        &TransferExportParams {
            transfer_id: "reuse-version".to_string(),
            asset_id: version_asset.clone(),
            target_library_id,
            package_dir: version_text,
        },
        None,
    ));
    assert_eq!(version_changed.code, ErrorCode::Conflict);
    assert_eq!(version_changed.details["reason"], json!("source_changed"));
    let version_changes = version_changed.details["changes"].as_array().unwrap();
    assert!(
        version_changes
            .iter()
            .any(|value| value == "source_version_id" || value == "versions"),
        "{version_changed:?}"
    );
}

#[test]
fn transfer_import_rejects_version_conflict_and_preserves_sparse_positions() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    source.write("art/version-conflict.png", &tiny_png(89));
    let (asset_id, version_id) = import_one(&mut source, item("art/version-conflict.png"));
    let source_library_id = source.admin.admin_server_info().unwrap().server.library_id;
    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;
    let package_root = source._tmp.path().join("position-packages");
    fs::create_dir_all(&package_root).unwrap();
    let base_package = package_root.join("base");
    source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "position-base".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: base_package.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("export base");

    // First import succeeds into target.
    target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "position-base".to_string(),
                source_library_id: source_library_id.clone(),
                package_dir: base_package.to_string_lossy().into_owned(),
                placement_override: None,
            },
            None,
        )
        .expect("import base");

    // Same version_id imported under a different asset_id is rejected clearly.
    let conflict_package = package_root.join("version-conflict");
    copy_package_modified(&base_package, &conflict_package, |manifest| {
        manifest["transfer_id"] = json!("position-version-conflict");
        manifest["asset_id"] = json!("asset-version-conflict");
        manifest["asset"]["placement"] = json!({"path": "/art/version-conflict-free"});
        manifest["versions"][0]["version_id"] = json!(version_id);
        manifest["source_version_id"] = json!(version_id);
    });
    let version_conflict = expect_api_error(target.admin.admin_transfer_import(
        &TransferImportParams {
            transfer_id: "position-version-conflict".to_string(),
            source_library_id: source_library_id.clone(),
            package_dir: conflict_package.to_string_lossy().into_owned(),
            placement_override: None,
        },
        None,
    ));
    assert_eq!(version_conflict.code, ErrorCode::Conflict);
    assert_eq!(
        version_conflict.details["reason"],
        json!("version_id_conflict")
    );
    assert_eq!(version_conflict.details["version_id"], json!(version_id));

    // Sparse FileRef positions survive import and re-export unchanged.
    let sparse_package = package_root.join("sparse-positions");
    let mut sparse_target = Workspace::start();
    let sparse_target_id = sparse_target
        .admin
        .admin_server_info()
        .unwrap()
        .server
        .library_id;
    copy_package_modified(&base_package, &sparse_package, |manifest| {
        manifest["transfer_id"] = json!("position-sparse");
        manifest["target_library_id"] = json!(sparse_target_id);
        manifest["versions"][0]["file_refs"][0]["position"] = json!(5);
    });
    sparse_target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "position-sparse".to_string(),
                source_library_id: source_library_id.clone(),
                package_dir: sparse_package.to_string_lossy().into_owned(),
                placement_override: Some(Placement {
                    path: "/art/sparse".to_string(),
                }),
            },
            None,
        )
        .expect("import sparse package");
    let reexport_package = package_root.join("sparse-reexport");
    sparse_target
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "position-reexport".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: source_library_id.clone(),
                package_dir: reexport_package.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("re-export sparse package");
    let exported: Value =
        serde_json::from_slice(&fs::read(reexport_package.join("transfer.json")).unwrap()).unwrap();
    assert_eq!(
        exported["versions"][0]["file_refs"][0]["position"],
        json!(5)
    );
}
