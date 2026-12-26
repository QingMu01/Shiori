use super::support::*;
use super::*;

use std::path::PathBuf;

struct TransferFixture {
    asset_id: String,
    v1: String,
    related_id: String,
    current_version_id: String,
    source_view: AssetView,
    package_dir: PathBuf,
    package_dir_text: String,
    target_library_id: String,
}

fn prepare_source_asset(source: &mut Workspace, target: &mut Workspace) -> TransferFixture {
    source.write("art/shared.png", &tiny_png(10));
    source.write("art/shared_v2.png", &tiny_png(20));
    source.write("art/other.png", &tiny_png(30));

    let (asset_id, v1) = import_one(
        source,
        item_with_metadata(
            "art/shared.png",
            Some("/art/shared"),
            "Shared Asset",
            vec!["hero", "tag"],
        ),
    );
    let (related_id, _) = import_one(source, item("art/other.png"));

    // Metadata revision 2 with a relation to another source asset.
    let before_meta = source.get_asset(&asset_id);
    let meta_update = source
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.clone(),
                    expected_metadata_revision: before_meta.metadata_revision,
                    expected_version: Some(before_meta.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        description: Some("transferred description".to_string()),
                        relations_add: Some(vec![RelationRef {
                            kind: RelationKind::VariantOf,
                            asset_id: related_id.clone(),
                        }]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("metadata update");
    assert!(meta_update.items[0].applied);

    // Collection membership.
    let collections = source
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "Transferred Collection".to_string(),
                    description: Some("collection description".to_string()),
                }],
            },
            None,
        )
        .expect("create collection");
    let source_collection_id = collections.operations[0]
        .collection_id
        .clone()
        .expect("collection id");
    source
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: source_collection_id.clone(),
                    asset_ids: vec![asset_id.clone()],
                }],
            },
            None,
        )
        .expect("add member");

    // Rights revision 2.
    let mut updates = BTreeMap::new();
    updates.insert(
        "license_scope".to_string(),
        RightsFieldUpdate {
            known: true,
            value: Some("commercial".to_string()),
        },
    );
    updates.insert(
        "responsible_party".to_string(),
        RightsFieldUpdate {
            known: true,
            value: Some("art-team".to_string()),
        },
    );
    source
        .admin
        .admin_rights_revise(
            &AdminRightsReviseParams {
                asset_id: asset_id.clone(),
                expected_revision: 1,
                updates,
                reason: Some("transfer test".to_string()),
            },
            None,
        )
        .expect("rights revise");

    // Second version via replace_content.
    let root_id = source.add_root();
    let replaced = source
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "art/shared_v2.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: Some(true),
                dry_run: None,
            },
            None,
        )
        .expect("replace content");
    assert!(replaced.applied);
    let current_version_id = replaced.current_version_id.clone();
    let source_view = source.get_asset(&asset_id);
    assert_eq!(source_view.current_version_id, current_version_id);
    assert_eq!(
        source_view.metadata_revision,
        before_meta.metadata_revision + 2
    );

    let package_dir = source._tmp.path().join("transfer-package");
    let package_dir_text = package_dir.to_string_lossy().into_owned();

    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;
    TransferFixture {
        asset_id,
        v1,
        related_id,
        current_version_id,
        source_view,
        package_dir,
        package_dir_text,
        target_library_id,
    }
}

fn verify_preflight_and_export(
    source: &mut Workspace,
    target: &mut Workspace,
    fx: &TransferFixture,
) -> TransferExportResult {
    let asset_id = fx.asset_id.clone();
    let current_version_id = fx.current_version_id.clone();
    let package_dir = fx.package_dir.clone();
    let package_dir_text = fx.package_dir_text.clone();
    let source_view = &fx.source_view;
    // Preflight on both sides before export.
    let src_preflight = preflight(
        &mut source.admin,
        TransferPreflightParams {
            asset_id: asset_id.clone(),
            target_library_id: Some(target.admin.admin_server_info().unwrap().server.library_id),
            target_placement: None,
        },
    );
    assert!(src_preflight.asset_exists);
    assert!(src_preflight.can_export);
    assert!(src_preflight.transferable);
    assert_eq!(src_preflight.asset.as_ref().unwrap().file_count, 1);
    let target_preflight = preflight(
        &mut target.admin,
        TransferPreflightParams {
            asset_id: asset_id.clone(),
            target_library_id: None,
            target_placement: Some(Placement {
                path: "/art/shared".to_string(),
            }),
        },
    );
    assert!(!target_preflight.asset_exists);
    assert!(target_preflight.can_import);
    assert!(target_preflight.placement.available);
    assert!(
        !target_preflight
            .blockers
            .iter()
            .any(|b| b.code == "placement_conflict")
    );

    // Path safety: relative, traversal and in-library package dirs are rejected.
    for bad in [
        "relative/package".to_string(),
        format!("{}/../outside", package_dir_text),
        source
            .library
            .join("inside-package")
            .to_string_lossy()
            .into_owned(),
        source
            .runtime
            .join("inside-package")
            .to_string_lossy()
            .into_owned(),
    ] {
        let error = expect_api_error(source.admin.admin_transfer_export(
            &TransferExportParams {
                transfer_id: "bad-path-transfer".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target.admin.admin_server_info().unwrap().server.library_id,
                package_dir: bad,
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
    }
    #[cfg(unix)]
    {
        let real_parent = source._tmp.path().join("real-parent");
        fs::create_dir_all(&real_parent).unwrap();
        let link_parent = source._tmp.path().join("link-parent");
        std::os::unix::fs::symlink(&real_parent, &link_parent).unwrap();
        let linked_package = link_parent.join("package");
        let error = expect_api_error(source.admin.admin_transfer_export(
            &TransferExportParams {
                transfer_id: "symlink-path-transfer".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target.admin.admin_server_info().unwrap().server.library_id,
                package_dir: linked_package.to_string_lossy().into_owned(),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["reason"], json!("symlink_not_allowed"));
    }

    let target_library_id = target.admin.admin_server_info().unwrap().server.library_id;
    let export = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-1".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_dir_text.clone(),
            },
            Some("export-1"),
        )
        .expect("export");
    assert!(!export.already_exported);
    assert_eq!(export.source_version_id, current_version_id);
    assert_eq!(
        export.source_library_id,
        source.admin.admin_server_info().unwrap().server.library_id
    );
    assert_eq!(export.version_ids.len(), 2);
    assert!(package_dir.join("transfer.json").is_file());
    assert_eq!(
        fs::read_dir(package_dir.join("blobs")).unwrap().count(),
        2,
        "two versions reference two unique blobs"
    );

    // Export must not alter source authority state.
    let after_export = source.get_asset(&asset_id);
    assert_eq!(after_export.current_version_id, current_version_id);
    assert_eq!(
        after_export.metadata_revision,
        source_view.metadata_revision
    );
    assert_eq!(after_export.lifecycle.status, LifecycleState::Active);

    // Same-parameter replay is idempotent; different arguments conflict.
    let replay = source
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-1".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: package_dir_text.clone(),
            },
            None,
        )
        .expect("export replay");
    assert!(replay.already_exported);
    assert_eq!(replay.package_digest, export.package_digest);
    let conflict = expect_api_error(
        source.admin.admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-1".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: target_library_id.clone(),
                package_dir: source
                    ._tmp
                    .path()
                    .join("other-package")
                    .to_string_lossy()
                    .into_owned(),
            },
            None,
        ),
    );
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("transfer_params_conflict")
    );

    export
}

fn verify_tamper_and_import(
    source: &mut Workspace,
    target: &mut Workspace,
    fx: &TransferFixture,
    export: &TransferExportResult,
) {
    let asset_id = fx.asset_id.clone();
    let current_version_id = fx.current_version_id.clone();
    let package_dir = fx.package_dir.clone();
    let package_dir_text = fx.package_dir_text.clone();
    // Tampered package copies fail import verification and leave no asset.
    let tampered_blob = target._tmp.path().join("tampered-blob");
    copy_dir_recursive(&package_dir, &tampered_blob);
    {
        let manifest: Value =
            serde_json::from_slice(&fs::read(tampered_blob.join("transfer.json")).unwrap())
                .unwrap();
        let sha = manifest["asset"]["metadata"]["fields"]
            .as_object()
            .map(|_| {
                fs::read_dir(tampered_blob.join("blobs"))
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            });
        let sha = sha.expect("blob sha");
        let blob_path = tampered_blob.join("blobs").join(&sha);
        let mut bytes = fs::read(&blob_path).unwrap();
        bytes[0] ^= 0xFF;
        fs::write(&blob_path, bytes).unwrap();
    }
    let blob_error = expect_api_error(target.admin.admin_transfer_import(
        &TransferImportParams {
            transfer_id: "transfer-1".to_string(),
            source_library_id: source.admin.admin_server_info().unwrap().server.library_id,
            package_dir: tampered_blob.to_string_lossy().into_owned(),
            placement_override: None,
        },
        None,
    ));
    assert_eq!(blob_error.code, ErrorCode::InvalidRequest);
    assert!(
        blob_error.details["reason"]
            .as_str()
            .unwrap_or("")
            .contains("blob")
            || blob_error.details["reason"] == json!("package_digest_mismatch")
    );
    let target_check = target
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(
        target_check.items[0].asset.is_none(),
        "failed import must not create asset"
    );

    let tampered_manifest = target._tmp.path().join("tampered-manifest");
    copy_dir_recursive(&package_dir, &tampered_manifest);
    {
        let path = tampered_manifest.join("transfer.json");
        let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["asset"]["metadata"]["fields"]["title"] = json!("tampered title");
        fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    }
    let manifest_error = expect_api_error(target.admin.admin_transfer_import(
        &TransferImportParams {
            transfer_id: "transfer-1".to_string(),
            source_library_id: source.admin.admin_server_info().unwrap().server.library_id,
            package_dir: tampered_manifest.to_string_lossy().into_owned(),
            placement_override: None,
        },
        None,
    ));
    assert_eq!(manifest_error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        manifest_error.details["reason"],
        json!("package_digest_mismatch")
    );

    let source_library_id = source.admin.admin_server_info().unwrap().server.library_id;
    let imported = target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "transfer-1".to_string(),
                source_library_id: source_library_id.clone(),
                package_dir: package_dir_text.clone(),
                placement_override: Some(Placement {
                    path: "/art/imported".to_string(),
                }),
            },
            Some("import-1"),
        )
        .expect("import");
    assert!(imported.imported);
    assert!(!imported.already_imported);
    assert_eq!(imported.asset_id, asset_id);
    assert_eq!(imported.current_version_id, current_version_id);
    assert_eq!(imported.placement.path, "/art/imported");
    assert_eq!(imported.version_ids.len(), 2);
    assert_eq!(imported.package_digest, export.package_digest);

    // Idempotent replay and conflicting reuse.
    let import_replay = target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "transfer-1".to_string(),
                source_library_id: source_library_id.clone(),
                package_dir: package_dir_text.clone(),
                placement_override: Some(Placement {
                    path: "/art/imported".to_string(),
                }),
            },
            None,
        )
        .expect("import replay");
    assert!(import_replay.already_imported);
    assert!(!import_replay.imported);
    let import_conflict = expect_api_error(target.admin.admin_transfer_import(
        &TransferImportParams {
            transfer_id: "transfer-1".to_string(),
            source_library_id: source_library_id.clone(),
            package_dir: package_dir_text.clone(),
            placement_override: Some(Placement {
                path: "/art/different".to_string(),
            }),
        },
        None,
    ));
    assert_eq!(import_conflict.code, ErrorCode::Conflict);
    assert_eq!(
        import_conflict.details["reason"],
        json!("transfer_params_conflict")
    );

    // A different transfer id cannot import the same asset id again.
    let duplicate = expect_api_error(target.admin.admin_transfer_import(
        &TransferImportParams {
            transfer_id: "transfer-other".to_string(),
            source_library_id: source_library_id.clone(),
            package_dir: package_dir_text.clone(),
            placement_override: None,
        },
        None,
    ));
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert!(
        duplicate.details["reason"] == json!("package_mismatch")
            || duplicate.details["reason"] == json!("asset_id_exists")
    );
}

fn verify_target_fidelity_and_followup_export(
    source: &mut Workspace,
    target: &mut Workspace,
    fx: &TransferFixture,
) {
    let asset_id = fx.asset_id.clone();
    let v1 = fx.v1.clone();
    let related_id = fx.related_id.clone();
    let current_version_id = fx.current_version_id.clone();
    let source_view = &fx.source_view;
    // Target authority fidelity.
    let target_view = target.get_asset(&asset_id);
    assert_eq!(target_view.asset_class, source_view.asset_class);
    assert_eq!(target_view.current_version_id, current_version_id);
    assert_eq!(target_view.metadata_revision, source_view.metadata_revision);
    assert_eq!(
        target_view.metadata.fields.title.as_deref(),
        Some("Shared Asset")
    );
    assert_eq!(
        target_view.metadata.fields.description.as_deref(),
        Some("transferred description")
    );
    assert_eq!(
        target_view.metadata.history.len(),
        source_view.metadata.history.len()
    );
    assert_eq!(
        target_view
            .metadata
            .field_sources
            .get("title")
            .map(|s| s.kind),
        source_view
            .metadata
            .field_sources
            .get("title")
            .map(|s| s.kind)
    );
    assert_eq!(target_view.version.version_id, current_version_id);
    let old_version = target
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.clone(),
                version_id: Some(v1.clone()),
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(old_version.version.version_id, v1);
    assert_eq!(
        old_version.metadata.fields.title.as_deref(),
        Some("Shared Asset"),
        "metadata is asset-level across preserved versions"
    );
    assert_eq!(
        target_view.metadata.fields.relations,
        vec![RelationRef {
            kind: RelationKind::VariantOf,
            asset_id: related_id.clone(),
        }]
    );
    // Collections are matched by name and membership appears in metadata view.
    let target_collections = target
        .admin
        .collections_list(&CollectionsListParams::default())
        .expect("target collections");
    let linked = target_collections
        .collections
        .iter()
        .find(|collection| collection.name == "Transferred Collection")
        .expect("collection remapped by name");
    assert_eq!(linked.member_count, 1);
    assert!(
        target_view
            .metadata
            .fields
            .collections
            .contains(&linked.collection_id)
    );
    // Rights state and history are preserved.
    let target_rights = target
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: asset_id.clone(),
            include_history: Some(true),
        })
        .expect("target rights");
    let source_rights = source
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: asset_id.clone(),
            include_history: Some(true),
        })
        .expect("source rights");
    assert_eq!(target_rights.revision, source_rights.revision);
    assert_eq!(
        target_rights.fields["license_scope"].value,
        Some("commercial".to_string())
    );
    assert_eq!(
        target_rights.fields["responsible_party"].value,
        Some("art-team".to_string())
    );
    assert_eq!(
        target_rights.history.as_ref().unwrap().len(),
        source_rights.history.as_ref().unwrap().len()
    );

    // Imported asset is immediately usable: get, search, preview, content, export.
    let target_search = target
        .admin
        .assets_search(&SearchParams {
            query: Some("Shared Asset".to_string()),
            ..SearchParams::default()
        })
        .expect("target search");
    assert!(
        target_search
            .items
            .iter()
            .any(|card| card.asset_id == asset_id),
        "{target_search:?}"
    );
    let preview = target
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("target preview");
    assert_eq!(preview.asset_id, asset_id);
    let inspected = target
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("target inspect");
    assert_eq!(inspected.asset_id, asset_id);
    let target_package_dir = target._tmp.path().join("target-transfer-package");
    let mut third = Workspace::start();
    let third_id = third.admin.admin_server_info().unwrap().server.library_id;
    let target_export = target
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "transfer-from-target".to_string(),
                asset_id: asset_id.clone(),
                target_library_id: third_id,
                package_dir: target_package_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("export from imported target");
    assert_eq!(target_export.source_version_id, current_version_id);
}

fn verify_finalize_status_restore_events(
    source: &mut Workspace,
    target: &mut Workspace,
    fx: &TransferFixture,
    export: &TransferExportResult,
) {
    let asset_id = fx.asset_id.clone();
    let current_version_id = fx.current_version_id.clone();
    let target_library_id = fx.target_library_id.clone();
    let source_view = &fx.source_view;
    // Finalize source: idempotent and only trashes (preserves versions/blobs).
    let finalize = source
        .admin
        .admin_transfer_finalize(
            &TransferFinalizeParams {
                transfer_id: "transfer-1".to_string(),
                target_library_id: target_library_id.clone(),
                package_digest: export.package_digest.clone(),
            },
            Some("finalize-1"),
        )
        .expect("finalize");
    assert!(finalize.finalized);
    assert!(!finalize.already_finalized);
    assert_eq!(finalize.lifecycle.status, LifecycleState::Trashed);
    let source_after = source.get_asset(&asset_id);
    assert_eq!(source_after.lifecycle.status, LifecycleState::Trashed);
    assert!(source_after.lifecycle.purge_after.is_some());
    assert_eq!(source_after.current_version_id, current_version_id);
    assert_eq!(
        source_after.metadata_revision,
        source_view.metadata_revision
    );

    let finalize_replay = source
        .admin
        .admin_transfer_finalize(
            &TransferFinalizeParams {
                transfer_id: "transfer-1".to_string(),
                target_library_id: target_library_id.clone(),
                package_digest: export.package_digest.clone(),
            },
            None,
        )
        .expect("finalize replay");
    assert!(finalize_replay.finalized);
    assert!(finalize_replay.already_finalized);

    // Status exposes receipts on both sides.
    let source_status = source
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: "transfer-1".to_string(),
        })
        .expect("source status");
    assert_eq!(source_status.export.as_ref().unwrap().state, "finalized");
    assert!(source_status.import.is_none());
    let target_status = target
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: "transfer-1".to_string(),
        })
        .expect("target status");
    assert_eq!(target_status.import.as_ref().unwrap().state, "imported");
    assert!(target_status.export.is_none());

    // Source trashed asset can still be restored with its history intact.
    let restored = source
        .admin
        .assets_restore(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("source restore");
    assert_eq!(restored.items[0].status, LifecycleItemStatus::Restored);
    let restored_view = source.get_asset(&asset_id);
    assert_eq!(restored_view.lifecycle.status, LifecycleState::Active);
    assert_eq!(restored_view.current_version_id, current_version_id);

    // Events and audits include transfer identifiers on both sides.
    let source_events = source
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("source events");
    assert!(
        source_events
            .events
            .iter()
            .any(|event| event.event_type == "transfer.exported"
                && event.data["transfer_id"] == json!("transfer-1"))
    );
    assert!(
        source_events
            .events
            .iter()
            .any(|event| event.event_type == "asset.trashed"
                && event.data["transfer_id"] == json!("transfer-1"))
    );
    let target_events = target
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("target events");
    assert!(
        target_events
            .events
            .iter()
            .any(|event| event.event_type == "transfer.imported"
                && event.data["transfer_id"] == json!("transfer-1"))
    );
    assert!(
        target_events
            .events
            .iter()
            .any(|event| event.event_type == "asset.created"
                && event.data["transfer_id"] == json!("transfer-1"))
    );
    let imported_event = target_events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.created" && event.data["transfer_id"] == json!("transfer-1")
        })
        .expect("imported asset.created");
    assert_eq!(imported_event.data["actor"]["adapter"], json!("admin"));
    assert_eq!(
        imported_event.data["actor"]["principal_id"],
        json!("local-admin")
    );
    for event_type in ["collection.created", "collection.updated"] {
        let collection_event = target_events
            .events
            .iter()
            .find(|event| event.event_type == event_type)
            .unwrap_or_else(|| panic!("missing {event_type}"));
        assert_eq!(
            collection_event.data["actor"]["adapter"],
            json!("admin"),
            "{collection_event:?}"
        );
        assert!(collection_event.data.get("token").is_none());
    }
    assert!(
        !serde_json::to_string(imported_event)
            .unwrap()
            .contains("token")
    );
    let audits = source
        .admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.transfer.export".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("source audits");
    assert!(!audits.events.is_empty());
    let finalize_audits = source
        .admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.transfer.finalize".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("finalize audits");
    assert!(
        finalize_audits
            .events
            .iter()
            .any(|event| event.detail["transfer_id"] == json!("transfer-1"))
    );
}

fn verify_backup_restore_preserves_receipt(source: &mut Workspace) {
    // Stop source and restore from a backup containing the finalized receipt.
    source.stop();
    let restore_dir = source._tmp.path().join("restored-source");
    let backup_dir = source._tmp.path().join("source-backup");
    // Source was stopped; backups are created through a running Core, so
    // create the restore from a fresh Core below after restarting instead.
    drop(backup_dir);
    source.restart();
    let backup = source
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: source
                    ._tmp
                    .path()
                    .join("source-backup")
                    .to_string_lossy()
                    .into_owned(),
            },
            None,
        )
        .expect("backup source");
    let restore = source
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_dir.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore source");
    assert_eq!(restore.library_schema_version, 23);
    let restored_db = Connection::open(restore_dir.join("catalog.db")).unwrap();
    let receipts: i64 = restored_db
        .query_row(
            "SELECT COUNT(*) FROM transfer_receipts WHERE transfer_id = 'transfer-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(receipts, 1, "export receipt preserved across restore");
    let state: String = restored_db
        .query_row(
            "SELECT state FROM transfer_receipts WHERE transfer_id = 'transfer-1' AND direction = 'export'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, "finalized");
}

#[test]
fn transfer_export_import_finalize_preserves_asset_and_restores_source() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    let fx = prepare_source_asset(&mut source, &mut target);
    let export = verify_preflight_and_export(&mut source, &mut target, &fx);
    verify_tamper_and_import(&mut source, &mut target, &fx, &export);
    verify_target_fidelity_and_followup_export(&mut source, &mut target, &fx);
    verify_finalize_status_restore_events(&mut source, &mut target, &fx, &export);
    verify_backup_restore_preserves_receipt(&mut source);
}
