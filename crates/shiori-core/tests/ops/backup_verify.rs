use super::support::*;
use super::*;

#[test]
fn backup_create_verify_manifest_and_path_guards() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    let (_asset_d, version_d) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&[version_a, version_d]);
    let events_before = ws.admin.server_info().expect("info").event_seq;

    let destination = ws.tmp_path("backup-out").join("first");
    let info = ws.backup(&destination, None);
    assert!(uuid::Uuid::parse_str(&info.backup_id).is_ok());
    assert_eq!(info.library_id, ws.admin.server_info().unwrap().library_id);
    assert_eq!(info.library_schema_version, 23);
    let canonical_parent = fs::canonicalize(destination.parent().unwrap()).unwrap();
    assert_eq!(
        PathBuf::from(&info.path),
        canonical_parent.join(destination.file_name().unwrap())
    );
    assert_eq!(info.blob_count, 2);
    assert!(info.blob_bytes > 0);

    let backup_path = PathBuf::from(&info.path);
    let mut top_level: Vec<String> = fs::read_dir(&backup_path)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    top_level.sort();
    assert_eq!(
        top_level,
        vec!["backup.json", "blobs", "catalog.db", "library.json"]
    );

    let manifest_bytes = fs::read(backup_path.join("backup.json")).unwrap();
    let manifest_value: Value = serde_json::from_slice(&manifest_bytes).unwrap();
    assert_eq!(
        shiori_core::storage::canonical_json::canonical_json_bytes(&manifest_value).unwrap(),
        manifest_bytes
    );
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&manifest_bytes),
        info.snapshot_sha256
    );
    assert_eq!(manifest_value["schema"], json!("shiori-backup-manifest-v1"));
    assert_eq!(manifest_value["backup_id"], json!(info.backup_id));
    assert_eq!(
        manifest_value["catalog_sha256"],
        json!(shiori_core::process::auth::sha256_hex(
            fs::read(backup_path.join("catalog.db")).unwrap()
        ))
    );
    assert_eq!(
        manifest_value["library_meta_sha256"],
        json!(shiori_core::process::auth::sha256_hex(
            fs::read(backup_path.join("library.json")).unwrap()
        ))
    );
    assert_eq!(
        manifest_value["excludes"],
        json!(["backups", "core.lock", "derived", "tmp"])
    );
    let blobs = manifest_value["blobs"].as_array().unwrap();
    assert_eq!(blobs.len(), 2);
    assert_eq!(manifest_value["counts"]["assets"], json!(2));
    assert_eq!(manifest_value["counts"]["versions"], json!(2));
    assert_eq!(manifest_value["counts"]["file_refs"], json!(2));
    assert_eq!(manifest_value["counts"]["blobs"], json!(2));
    let blob_sha = blobs[0]["sha256"].as_str().unwrap().to_string();
    assert!(
        backup_path
            .join("blobs")
            .join(&blob_sha[..2])
            .join(&blob_sha[2..4])
            .join(&blob_sha)
            .is_file()
    );

    let audit_before = db_count(&open_db(&ws.library), "SELECT COUNT(*) FROM audit_events");
    let verify_params = BackupVerifyParams {
        path: info.path.clone(),
    };
    let verified = ws
        .admin
        .admin_backup_verify(&verify_params)
        .expect("verify");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.backup_id.as_deref(), Some(info.backup_id.as_str()));
    assert_eq!(verified.blob_count, Some(2));
    assert_eq!(
        verified.snapshot_sha256.as_deref(),
        Some(info.snapshot_sha256.as_str())
    );
    assert!(verified.issues.is_empty());
    assert_eq!(
        db_count(&open_db(&ws.library), "SELECT COUNT(*) FROM audit_events"),
        audit_before,
        "verify must be read-only"
    );
    let events_after = ws.admin.server_info().expect("info").event_seq;
    assert_eq!(events_before, events_after, "backup must not write events");

    // Audit record for create.
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(50),
            asset_id: None,
            session_id: None,
            command: Some("admin.backup.create".to_string()),
            result: None,
        })
        .expect("audit read");
    assert_eq!(audit.events.len(), 1);
    assert_eq!(
        audit.events[0].resource.as_deref(),
        Some(format!("backup:{}", info.backup_id).as_str())
    );
    assert_eq!(audit.events[0].detail["blob_count"], json!(2));

    // Path and destination guards.
    let relative = expect_api_error(ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: "relative/backup".to_string(),
        },
        None,
    ));
    assert_eq!(relative.code, ErrorCode::InvalidRequest);
    assert_eq!(relative.details["field"], json!("destination"));
    assert_eq!(relative.details["reason"], json!("path_not_allowed"));

    let inside_library = ws.library.join("inside-backup");
    let overlap = expect_api_error(ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: inside_library.to_string_lossy().into_owned(),
        },
        None,
    ));
    assert_eq!(overlap.code, ErrorCode::InvalidRequest);
    assert_eq!(overlap.details["reason"], json!("path_not_allowed"));

    let existing = expect_api_error(ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: info.path.clone(),
        },
        None,
    ));
    assert_eq!(existing.code, ErrorCode::Conflict);
    assert_eq!(
        existing.details["reason"],
        json!("backup_destination_exists")
    );

    let missing_parent = ws.tmp_path("no-such-parent").join("backup");
    let missing = expect_api_error(ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: missing_parent.to_string_lossy().into_owned(),
        },
        None,
    ));
    assert_eq!(missing.details["reason"], json!("parent_not_found"));

    // Idempotency replay works even after the destination disappears.
    let keyed_dest = ws.tmp_path("backup-out").join("keyed");
    let first = ws.backup(&keyed_dest, Some("backup-key-1"));
    let moved = ws.tmp_path("backup-out").join("keyed-moved");
    fs::rename(&keyed_dest, &moved).unwrap();
    let replayed = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: keyed_dest.to_string_lossy().into_owned(),
            },
            Some("backup-key-1"),
        )
        .expect("replay backup");
    assert_eq!(replayed, first);
    let conflict = expect_api_error(
        ws.admin.admin_backup_create(
            &BackupCreateParams {
                destination: ws
                    .tmp_path("backup-out")
                    .join("another")
                    .to_string_lossy()
                    .into_owned(),
            },
            Some("backup-key-1"),
        ),
    );
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    let _ = asset_a;
}

#[test]
fn backup_verify_detects_corruption() {
    let mut ws = Workspace::start();
    let (_asset, version) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(&[version]);
    let source = ws.tmp_path("backup-out").join("source");
    let info = ws.backup(&source, None);
    let backup_path = PathBuf::from(&info.path);
    let verify = |admin: &mut ApiClient, path: &Path| {
        admin
            .admin_backup_verify(&BackupVerifyParams {
                path: path.to_string_lossy().into_owned(),
            })
            .expect("verify")
    };
    let assert_issue = |result: &BackupVerifyResult, code: &str| {
        assert!(!result.valid, "{result:?}");
        assert!(
            result.issues.iter().any(|issue| issue.code == code),
            "missing issue {code}: {result:?}"
        );
    };

    // Missing path and non-directory path are API errors.
    let missing = expect_api_error(ws.admin.admin_backup_verify(&BackupVerifyParams {
        path: ws.tmp_path("does-not-exist").to_string_lossy().into_owned(),
    }));
    assert_eq!(missing.code, ErrorCode::NotFound);
    let file_path = ws.tmp_path("plain-file");
    fs::write(&file_path, b"x").unwrap();
    let not_dir = expect_api_error(ws.admin.admin_backup_verify(&BackupVerifyParams {
        path: file_path.to_string_lossy().into_owned(),
    }));
    assert_eq!(not_dir.code, ErrorCode::InvalidRequest);
    assert_eq!(not_dir.details["reason"], json!("not_directory"));

    // Non-canonical manifest.
    let copy = ws.tmp_path("corrupt").join("noncanonical");
    copy_dir_recursive(&backup_path, &copy);
    let mut bytes = fs::read(copy.join("backup.json")).unwrap();
    bytes.push(b'\n');
    fs::write(copy.join("backup.json"), bytes).unwrap();
    assert_issue(&verify(&mut ws.admin, &copy), "manifest_not_canonical");
    let restore_error = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: copy.to_string_lossy().into_owned(),
            target_path: ws.tmp_path("restore-fail-1").to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("backup_path"));
    assert_eq!(restore_error.details["reason"], json!("backup_invalid"));
    assert!(!ws.tmp_path("restore-fail-1").exists());

    // Missing blob.
    let copy = ws.tmp_path("corrupt").join("missing-blob");
    copy_dir_recursive(&backup_path, &copy);
    let manifest: Value =
        serde_json::from_slice(&fs::read(copy.join("backup.json")).unwrap()).unwrap();
    let sha = manifest["blobs"][0]["sha256"].as_str().unwrap().to_string();
    fs::remove_file(
        copy.join("blobs")
            .join(&sha[..2])
            .join(&sha[2..4])
            .join(&sha),
    )
    .unwrap();
    assert_issue(&verify(&mut ws.admin, &copy), "blob_missing");

    // Extra blob file.
    let copy = ws.tmp_path("corrupt").join("extra-blob");
    copy_dir_recursive(&backup_path, &copy);
    let extra = "ff".repeat(32);
    let extra_path = copy
        .join("blobs")
        .join(&extra[..2])
        .join(&extra[2..4])
        .join(&extra);
    fs::create_dir_all(extra_path.parent().unwrap()).unwrap();
    fs::write(&extra_path, b"extra").unwrap();
    assert_issue(&verify(&mut ws.admin, &copy), "blob_list_mismatch");

    // Blob content mismatch.
    let copy = ws.tmp_path("corrupt").join("bad-blob");
    copy_dir_recursive(&backup_path, &copy);
    let blob_path = copy
        .join("blobs")
        .join(&sha[..2])
        .join(&sha[2..4])
        .join(&sha);
    let len = fs::metadata(&blob_path).unwrap().len() as usize;
    let mut corrupted = fs::read(&blob_path).unwrap();
    corrupted[0] ^= 0xff;
    assert_eq!(corrupted.len(), len);
    fs::write(&blob_path, corrupted).unwrap();
    assert_issue(&verify(&mut ws.admin, &copy), "blob_sha256_mismatch");

    // Catalog mismatch.
    let copy = ws.tmp_path("corrupt").join("bad-catalog");
    copy_dir_recursive(&backup_path, &copy);
    let mut catalog_bytes = fs::read(copy.join("catalog.db")).unwrap();
    catalog_bytes.push(0);
    fs::write(copy.join("catalog.db"), catalog_bytes).unwrap();
    let result = verify(&mut ws.admin, &copy);
    assert_issue(&result, "catalog_sha256_mismatch");

    // Count mismatch.
    let copy = ws.tmp_path("corrupt").join("bad-count");
    copy_dir_recursive(&backup_path, &copy);
    rehash_manifest(&copy, |value| {
        value["counts"]["assets"] = json!(999);
    });
    assert_issue(&verify(&mut ws.admin, &copy), "count_mismatch");

    // library.json mismatch.
    let copy = ws.tmp_path("corrupt").join("bad-meta");
    copy_dir_recursive(&backup_path, &copy);
    let mut meta: Value =
        serde_json::from_slice(&fs::read(copy.join("library.json")).unwrap()).unwrap();
    meta["schema_version"] = json!(13);
    fs::write(
        copy.join("library.json"),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();
    let meta_sha =
        shiori_core::process::auth::sha256_hex(fs::read(copy.join("library.json")).unwrap());
    rehash_manifest(&copy, |value| {
        value["library_meta_sha256"] = json!(meta_sha);
    });
    let result = verify(&mut ws.admin, &copy);
    assert_issue(&result, "library_meta_mismatch");

    // Schema newer than supported.
    let copy = ws.tmp_path("corrupt").join("future-schema");
    copy_dir_recursive(&backup_path, &copy);
    let mut meta: Value =
        serde_json::from_slice(&fs::read(copy.join("library.json")).unwrap()).unwrap();
    meta["schema_version"] = json!(99);
    fs::write(
        copy.join("library.json"),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();
    let meta_sha =
        shiori_core::process::auth::sha256_hex(fs::read(copy.join("library.json")).unwrap());
    rehash_manifest(&copy, |value| {
        value["library_schema_version"] = json!(99);
        value["library_meta_sha256"] = json!(meta_sha);
    });
    let result = verify(&mut ws.admin, &copy);
    assert_issue(&result, "schema_newer_than_supported");
    let restore_future = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: copy.to_string_lossy().into_owned(),
                target_path: ws
                    .tmp_path("restore-fail-future")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ),
    );
    assert_eq!(restore_future.code, ErrorCode::InvalidRequest);
    assert_eq!(
        restore_future.details["reason"],
        json!("backup_schema_too_new")
    );
}

#[test]
fn backup_protects_snapshot_blobs_from_purge_and_gc() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_BACKUP_DELAY_MS", "1200")]);
    let (asset_id, version_id) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(&[version_id]);
    let asset = ws.get_asset(&asset_id);
    let blob_sha = asset.version.file_refs[0].blob_sha256.clone();
    let blob_path = ws
        .library
        .join("blobs")
        .join(&blob_sha[..2])
        .join(&blob_sha[2..4])
        .join(&blob_sha);
    assert!(blob_path.is_file());

    let destination = ws.tmp_path("backup-out").join("concurrent");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    let runtime = ws.runtime.clone();
    let destination_string = destination.to_string_lossy().into_owned();
    let parent = destination.parent().unwrap().to_path_buf();
    let backup_thread = std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime).expect("connect admin");
        client
            .admin_backup_create(
                &BackupCreateParams {
                    destination: destination_string,
                },
                None,
            )
            .expect("backup create")
    });

    // Wait until the snapshot exists in the staging directory (protection is
    // installed during snapshot creation, before the artificial copy delay).
    wait_for("condition", Duration::from_secs(5), || {
        let Ok(entries) = fs::read_dir(&parent) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(".shiori-backup-")
                && name.ends_with(".tmp")
                && entry.path().join("catalog.db").is_file()
        })
    });
    std::thread::sleep(Duration::from_millis(150));

    let purge = ws
        .admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge during backup");
    assert_eq!(purge.status, BatchStatus::Succeeded);
    assert!(
        blob_path.is_file(),
        "purge GC must not delete a blob protected by an in-flight backup"
    );

    let info = backup_thread.join().expect("backup thread");
    assert_eq!(info.blob_count, 1);
    assert_eq!(info.blob_bytes, fs::metadata(&blob_path).unwrap().len());
    let backup_blob = PathBuf::from(&info.path)
        .join("blobs")
        .join(&blob_sha[..2])
        .join(&blob_sha[2..4])
        .join(&blob_sha);
    assert!(backup_blob.is_file());
    assert!(
        blob_path.is_file(),
        "protection releases only after backup finishes"
    );

    let gc = ws
        .admin
        .admin_maintenance_gc(&GcParams::default(), None)
        .expect("gc after backup");
    assert!(
        gc.removed_blob_hashes.contains(&blob_sha),
        "unreferenced blob should be collected after protection ends: {gc:?}"
    );
    assert!(!blob_path.exists());
    {
        let db = open_db(&ws.library);
        let rows: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM blobs WHERE sha256 = ?1",
                [&blob_sha],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0);
    }
    assert!(backup_blob.is_file());
}

#[test]
fn backup_verify_rejects_missing_required_catalog_tables() {
    let mut ws = Workspace::start();
    let (_asset, version) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let source = ws.tmp_path("backup-missing-tables").join("source");
    let info = ws.backup(&source, None);
    let backup_path = PathBuf::from(&info.path);
    let copy = ws.tmp_path("backup-missing-tables").join("copy");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE version_file_refs;")
            .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: copy.to_string_lossy().into_owned(),
        })
        .expect("verify");
    assert!(!verified.valid, "{verified:?}");
    assert!(
        verified
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                || issue.code == "reference_integrity_failed"),
        "{verified:?}"
    );
    let target = ws.tmp_path("backup-missing-tables").join("restore-target");
    let restore_error = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: copy.to_string_lossy().into_owned(),
            target_path: target.to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("backup_path"));
    assert_eq!(restore_error.details["reason"], json!("backup_invalid"));
    assert!(
        restore_error.details["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|code| code == "catalog_integrity_failed" || code == "reference_integrity_failed"),
        "{restore_error:?}"
    );
    assert!(!target.exists());
}

#[test]
fn backup_and_restore_paths_reject_portable_aliases() {
    let mut ws = Workspace::start();
    let parent = ws.tmp_path("portable-alias-parent");
    fs::create_dir_all(&parent).unwrap();
    for bad in [
        "CON",
        "nul.txt",
        "Aux ",
        "COM1.png",
        "Trailing.",
        "Trailing ",
        ".SHIORI-reserved",
    ] {
        let error = expect_api_error(ws.admin.admin_backup_create(
            &BackupCreateParams {
                destination: parent.join(bad).to_string_lossy().into_owned(),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad}");
        assert_eq!(error.details["field"], json!("destination"), "{bad}");
        assert_eq!(error.details["reason"], json!("path_not_allowed"), "{bad}");
    }
    let info = ws.backup(&parent.join("valid-backup"), None);
    for bad in ["CON", "lpt9.txt", "Target.", "Target ", ".shiori-target"] {
        let error = expect_api_error(ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: parent.join(bad).to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad}");
        assert_eq!(error.details["field"], json!("target_path"), "{bad}");
        assert_eq!(error.details["reason"], json!("invalid_path"), "{bad}");
    }
}

#[test]
fn backup_verify_and_restore_reject_missing_v16_schema_objects() {
    let mut ws = Workspace::start();
    let (_asset, version) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let source = ws.tmp_path("backup-missing-v16").join("source");
    let info = ws.backup(&source, None);
    let backup_path = PathBuf::from(&info.path);
    let cases = [
        (
            "missing-heads-table",
            "DROP TABLE analysis_index_heads;",
            "analysis_index_heads",
        ),
        (
            "missing-provider-deployment",
            "ALTER TABLE analysis_providers DROP COLUMN deployment;",
            "analysis_providers.deployment",
        ),
        (
            "missing-provider-local-capabilities",
            "ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;",
            "analysis_providers.local_capabilities_json",
        ),
        (
            "missing-provider-shared-space",
            "ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;",
            "analysis_providers.shared_image_text_space",
        ),
        (
            "missing-unit-pinned",
            "DROP INDEX idx_analysis_units_active_target;
             DROP INDEX idx_analysis_units_queued_scope;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;",
            "analysis_units.provider_pinned",
        ),
        (
            "missing-usage-external",
            "ALTER TABLE analysis_usage DROP COLUMN external;",
            "analysis_usage.external",
        ),
        (
            "missing-outbound-external",
            "ALTER TABLE analysis_outbound_log DROP COLUMN external;",
            "analysis_outbound_log.external",
        ),
    ];
    for (label, sql, expected_part) in cases {
        let copy = ws.tmp_path("backup-missing-v16").join(label);
        copy_dir_recursive(&backup_path, &copy);
        {
            let db = Connection::open(copy.join("catalog.db")).unwrap();
            db.execute_batch(&format!("PRAGMA foreign_keys = OFF; {sql}"))
                .unwrap_or_else(|error| panic!("{label}: {error}"));
        }
        rehash_manifest(&copy, |_| {});
        let verified = ws
            .admin
            .admin_backup_verify(&BackupVerifyParams {
                path: copy.to_string_lossy().into_owned(),
            })
            .expect("verify missing v16 object");
        assert!(!verified.valid, "{label}: {verified:?}");
        assert!(
            verified.issues.iter().any(|issue| {
                issue.code == "catalog_integrity_failed"
                    && issue
                        .detail
                        .as_deref()
                        .is_some_and(|detail| detail.contains(expected_part))
            }),
            "{label}: {verified:?}"
        );
        let target = ws
            .tmp_path("backup-missing-v16")
            .join(format!("restore-{label}"));
        let error = expect_api_error(ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: copy.to_string_lossy().into_owned(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{label}: {error:?}");
        assert_eq!(error.details["field"], json!("backup_path"), "{label}");
        assert_eq!(error.details["reason"], json!("backup_invalid"), "{label}");
        assert!(
            error.details["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|code| code == "catalog_integrity_failed"),
            "{label}: {error:?}"
        );
        assert!(
            !target.exists(),
            "{label}: failed restore must not leave target"
        );
    }
}
