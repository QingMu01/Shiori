//! Phase 6.1 integration tests: schema v22 transfer receipts, cross-library
//! package export/import/finalize/status and backup preservation.

#[allow(dead_code)]
mod phase5_3_support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;

use phase5_3_support::*;

fn tiny_png(seed: u8) -> Vec<u8> {
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for (index, chunk) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let value = ((index as u8).wrapping_mul(13).wrapping_add(seed)).wrapping_mul(7);
        chunk[0] = value;
        chunk[1] = value.wrapping_add(seed);
        chunk[2] = 128;
        chunk[3] = 255;
    }
    encode_png(8, 8, &rgba)
}

fn item_with_metadata(
    source: &str,
    placement: Option<&str>,
    title: &str,
    tags: Vec<&str>,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            summary: Some(format!("{title} summary")),
            tags: tags.into_iter().map(str::to_string).collect(),
            ..MetadataFields::default()
        }),
        placement: placement.map(|path| Placement {
            path: path.to_string(),
        }),
        frame_structure: None,
    }
}

fn preflight(client: &mut ApiClient, params: TransferPreflightParams) -> TransferPreflightResult {
    client.admin_transfer_preflight(&params).expect("preflight")
}

fn delete_transfer_receipts(ws: &mut Workspace, transfer_id: &str) {
    ws.stop();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute(
            "DELETE FROM transfer_receipts WHERE transfer_id = ?1",
            rusqlite::params![transfer_id],
        )
        .unwrap();
    }
    ws.restart();
}

fn recompute_package_digest(package_dir: &Path) {
    let manifest_path = package_dir.join("transfer.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest.as_object_mut().unwrap().remove("package_digest");
    let mut material =
        shiori_core::storage::canonical_json::canonical_json_bytes(&manifest).unwrap();
    material.extend_from_slice(b"\nblobs\n");
    let mut blob_sizes: BTreeMap<String, u64> = BTreeMap::new();
    for entry in fs::read_dir(package_dir.join("blobs")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let size = entry.metadata().unwrap().len();
        blob_sizes.insert(name, size);
    }
    for (sha, size) in blob_sizes {
        material.extend_from_slice(format!("{sha}:{size}\n").as_bytes());
    }
    let digest = shiori_core::process::auth::sha256_hex(&material);
    manifest["package_digest"] = json!(digest);
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn copy_package_modified(source: &Path, dest: &Path, mutate: impl FnOnce(&mut Value)) {
    copy_dir_recursive(source, dest);
    let path = dest.join("transfer.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    mutate(&mut manifest);
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    recompute_package_digest(dest);
}

fn write_receipt_direct(db_path: &Path) {
    let db = Connection::open(db_path).expect("open db");
    db.execute(
        "INSERT INTO transfer_receipts(
            transfer_id, direction, peer_library_id, asset_id, source_version_id,
            metadata_revision, package_digest, state, detail_json, created_at, updated_at
         ) VALUES (?1, 'export', ?2, ?3, ?4, 1, ?5, 'exported', '{}', ?6, ?6)",
        rusqlite::params![
            "direct-transfer-1",
            "peer-library-id",
            "asset-direct",
            "version-direct",
            "0".repeat(64),
            "2026-12-24T00:00:00Z"
        ],
    )
    .expect("insert receipt");
}

#[test]
fn schema_v21_to_v22_migration_and_backup_receipt_validation() {
    let mut ws = Workspace::start();
    let src = ws._tmp.path().join("art.png");
    fs::write(&src, tiny_png(1)).unwrap();
    ws.write("art.png", &tiny_png(1));
    let (asset_id, _) = import_one(&mut ws, item("art.png"));
    ws.stop();

    // Simulate a schema v21 library: drop the v22 table and marker.
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute_batch(
            "DROP TABLE transfer_receipts;
             DROP TABLE conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (22, 23);",
        )
        .expect("downgrade schema");
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(21);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    ws.restart();
    let info = ws.admin.admin_server_info().expect("info after migration");
    assert_eq!(info.server.library_schema_version, 23);
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v21-to-v23-")),
        "{backups:?}"
    );
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let created: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name = 'transfer_receipts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(created, 1);
    }
    assert_eq!(ws.get_asset(&asset_id).asset_id, asset_id);

    // A receipt row is authoritative state preserved through backup/restore.
    write_receipt_direct(&ws.library.join("catalog.db"));
    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("v22").to_string_lossy().into_owned(),
            },
            Some("backup-v22"),
        )
        .expect("create backup");
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("verify backup");
    assert!(verified.valid, "{verified:?}");

    // Missing table in a v22 catalog is rejected.
    let bad_table = ws._tmp.path().join("bad-v22-table");
    copy_dir_recursive(Path::new(&backup.path), &bad_table);
    {
        let db = Connection::open(bad_table.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE transfer_receipts;").unwrap();
    }
    rehash_backup_manifest(&bad_table, |_| {});
    let verify_bad = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_table.to_string_lossy().into_owned(),
        })
        .expect("verify bad table");
    assert!(!verify_bad.valid);
    assert!(
        verify_bad
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("schema v22")
                        && detail.contains("transfer_receipts"))),
        "{verify_bad:?}"
    );

    // Row-level integrity (invalid direction/state pair or JSON) is rejected.
    let bad_row = ws._tmp.path().join("bad-v22-row");
    copy_dir_recursive(Path::new(&backup.path), &bad_row);
    {
        let db = Connection::open(bad_row.join("catalog.db")).unwrap();
        db.execute_batch(
            "UPDATE transfer_receipts SET state = 'imported', detail_json = '\"bad\"'
             WHERE transfer_id = 'direct-transfer-1'",
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_row, |_| {});
    let verify_bad_row = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_row.to_string_lossy().into_owned(),
        })
        .expect("verify bad row");
    assert!(!verify_bad_row.valid);
    assert!(
        verify_bad_row
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("transfer_receipts rows")
                        && detail.contains("direction/state"))),
        "{verify_bad_row:?}"
    );

    // Malformed receipt timestamps are rejected by verify and restore.
    let bad_timestamp = ws._tmp.path().join("bad-v22-timestamp");
    copy_dir_recursive(Path::new(&backup.path), &bad_timestamp);
    {
        let db = Connection::open(bad_timestamp.join("catalog.db")).unwrap();
        db.execute_batch(
            "UPDATE transfer_receipts
             SET created_at = 'not-a-timestamp', updated_at = '2026-12-24T00:00:00Z'
             WHERE transfer_id = 'direct-transfer-1'",
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_timestamp, |_| {});
    let verify_bad_timestamp = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_timestamp.to_string_lossy().into_owned(),
        })
        .expect("verify bad timestamp");
    assert!(!verify_bad_timestamp.valid);
    assert!(
        verify_bad_timestamp.issues.iter().any(|issue| {
            issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("invalid RFC3339 timestamps"))
        }),
        "{verify_bad_timestamp:?}"
    );
    let timestamp_restore_error = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: bad_timestamp.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-timestamp-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-timestamp"),
        ),
    );
    assert_eq!(timestamp_restore_error.code, ErrorCode::InvalidRequest);
    assert!(
        serde_json::to_string(&timestamp_restore_error.details)
            .unwrap_or_default()
            .contains("invalid RFC3339 timestamps"),
        "{timestamp_restore_error:?}"
    );

    let bad_restore = ws._tmp.path().join("bad-v22-restore");
    copy_dir_recursive(Path::new(&backup.path), &bad_restore);
    {
        let db = Connection::open(bad_restore.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE transfer_receipts SET package_digest = 'not-a-digest'
             WHERE transfer_id = 'direct-transfer-1'",
            [],
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_restore, |_| {});
    let restore_error = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: bad_restore.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-v22-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-v22"),
        ),
    );
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    let restore_detail = serde_json::to_string(&restore_error.details).unwrap_or_default();
    assert!(
        restore_detail.contains("transfer_receipts rows"),
        "{restore_error:?}"
    );

    let restored_target = ws._tmp.path().join("restored-v22");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restored_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v22"),
        )
        .expect("restore v22");
    assert_eq!(restored.library_schema_version, 23);
    let restored_db = Connection::open(restored_target.join("catalog.db")).unwrap();
    let count: i64 = restored_db
        .query_row("SELECT COUNT(*) FROM transfer_receipts", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1, "restore must preserve transfer receipts");
}

#[test]
fn transfer_export_import_finalize_preserves_asset_and_restores_source() {
    let mut source = Workspace::start();
    let mut target = Workspace::start();
    source.write("art/shared.png", &tiny_png(10));
    source.write("art/shared_v2.png", &tiny_png(20));
    source.write("art/other.png", &tiny_png(30));

    let (asset_id, v1) = import_one(
        &mut source,
        item_with_metadata(
            "art/shared.png",
            Some("/art/shared"),
            "Shared Asset",
            vec!["hero", "tag"],
        ),
    );
    let (related_id, _) = import_one(&mut source, item("art/other.png"));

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
