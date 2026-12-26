use super::support::*;
use super::*;

#[test]
fn hub_transfer_package_validation_failure_and_source_restore() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut source = Core::start(tmp.path(), "source");
    let mut target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    add_root(&target, &target_root);

    let original = make_png(61);
    write_file(&source_root, "tamper.png", &original);
    let asset = import_asset(
        &source,
        &source_root_id,
        "tamper.png",
        "Tamper Target",
        "/art/tamper",
    );
    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);

    let plan = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset.asset_id,
        ],
    );
    assert_eq!(plan["ready"], json!(true), "{plan}");
    let transfer_id = plan["transfer_id"].as_str().unwrap().to_string();
    let package_dir = PathBuf::from(plan["package_dir"].as_str().unwrap());

    let exported = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_id,
            "--stop-after",
            "export",
        ],
    );
    assert_eq!(exported["state"], json!("exported"), "{exported}");
    let original_manifest: Value =
        serde_json::from_slice(&fs::read(package_dir.join("transfer.json")).expect("manifest"))
            .expect("manifest json");
    let original_exported_at = original_manifest["exported_at"].clone();
    let original_digest = original_manifest["package_digest"].clone();
    assert!(original_exported_at.is_string());
    let first_blob = fs::read_dir(package_dir.join("blobs"))
        .expect("blobs dir")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.is_file())
        .expect("one exported blob");
    let mut corrupted = fs::read(&first_blob).expect("read blob");
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    fs::write(&first_blob, &corrupted).expect("corrupt blob");

    // A tampered package fails import validation without creating a target
    // asset or changing the active source, while keeping the exported state.
    let corrupt_error = hub_failure(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_id],
    );
    assert!(
        corrupt_error.contains("blob_digest_mismatch"),
        "{corrupt_error}"
    );
    let corrupt_status = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_id],
    );
    assert_eq!(
        corrupt_status["state"],
        json!("exported"),
        "{corrupt_status}"
    );
    assert_eq!(
        corrupt_status["last_error"]["step"],
        json!("import"),
        "{corrupt_status}"
    );
    assert_eq!(corrupt_status["source_asset"]["lifecycle"], json!("active"));
    assert!(corrupt_status["verified"].is_null());
    let target_absent = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(target_absent.items[0].asset.is_none());

    // Removing the corrupt directory lets the existing export receipt rebuild
    // the package and complete the transfer idempotently.
    fs::remove_dir_all(&package_dir).expect("remove corrupt package");
    let completed = hub_json(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_id],
    );
    assert_eq!(completed["state"], json!("completed"), "{completed}");
    assert_eq!(completed["verified"], json!(true), "{completed}");
    assert_eq!(
        completed["source_asset"]["lifecycle"],
        json!("trashed"),
        "{completed}"
    );
    assert_eq!(
        completed["target_asset"]["lifecycle"],
        json!("active"),
        "{completed}"
    );
    assert_eq!(
        completed["target_asset"]["current_version_id"],
        json!(asset.version_id)
    );
    assert!(package_dir.join("transfer.json").is_file());
    let rebuilt_manifest: Value =
        serde_json::from_slice(&fs::read(package_dir.join("transfer.json")).expect("manifest"))
            .expect("manifest json");
    assert_eq!(
        rebuilt_manifest["exported_at"], original_exported_at,
        "receipt rebuild must preserve the original export timestamp and digest"
    );
    assert_eq!(rebuilt_manifest["package_digest"], original_digest);
    let replay = hub_json(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_id],
    );
    assert_eq!(replay["state"], json!("completed"));
    assert_eq!(replay["verified"], json!(true));

    // Source versions and blobs stay recoverable after finalize.
    let source_runtime = source.runtime.to_string_lossy().into_owned();
    let restored = parse_json(&run_raw(&[
        "--runtime-dir",
        &source_runtime,
        "--json",
        "asset",
        "restore",
        "--asset-id",
        &asset.asset_id,
    ]));
    assert_eq!(restored["success_count"], json!(1), "{restored}");
    assert_eq!(
        restored["items"][0]["status"],
        json!("restored"),
        "{restored}"
    );
    let source_asset = source
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(source_asset.lifecycle.status, LifecycleState::Active);
    assert_eq!(source_asset.current_version_id, asset.version_id);
    let restored_path = tmp.path().join("restored-source.png");
    let restored_read = hub_json(
        &hub_dir,
        &[
            "content",
            "read",
            "--library",
            "source",
            "--asset-id",
            &asset.asset_id,
            "--output",
            &restored_path.to_string_lossy(),
        ],
    );
    assert_eq!(restored_read["library_alias"], json!("source"));
    assert_eq!(
        fs::read(&restored_path).expect("restored bytes"),
        original,
        "restored source must still serve the original blob"
    );
    let target_still_active = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(target_still_active.lifecycle.status, LifecycleState::Active);

    source.stop();
    target.stop();
}

#[test]
fn hub_transfer_finalize_requires_verified_receipts_on_both_sides() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let source = Core::start(tmp.path(), "source");
    let mut target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    add_root(&target, &target_root);
    write_file(&source_root, "offline-a.png", &make_png(74));
    write_file(&source_root, "offline-b.png", &make_png(75));
    let asset_a = import_asset(
        &source,
        &source_root_id,
        "offline-a.png",
        "Offline Target A",
        "/art/offline-a",
    );
    let asset_b = import_asset(
        &source,
        &source_root_id,
        "offline-b.png",
        "Missing Receipt B",
        "/art/offline-b",
    );
    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);
    let target_library_id = target.library_id();

    // Case A: hub recorded imported_at but target is offline. Resume must not
    // finalize until the target is back and its receipt can be verified.
    let plan_a = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset_a.asset_id,
        ],
    );
    let transfer_a = plan_a["transfer_id"].as_str().unwrap().to_string();
    let imported_a = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_a,
            "--stop-after",
            "import",
        ],
    );
    assert_eq!(imported_a["state"], json!("imported"), "{imported_a}");
    target.stop();
    let offline_resume = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_a],
    );
    assert!(
        offline_resume.contains("library_offline"),
        "{offline_resume}"
    );
    let status_a = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_a],
    );
    assert_eq!(status_a["state"], json!("imported"), "{status_a}");
    assert_eq!(
        status_a["source_asset"]["lifecycle"],
        json!("active"),
        "{status_a}"
    );
    assert_eq!(status_a["source_receipt"]["state"], json!("exported"));
    assert!(status_a["verified"].is_null(), "{status_a}");
    target.restart();
    let resumed_a = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_a],
    );
    assert_eq!(resumed_a["state"], json!("completed"), "{resumed_a}");
    assert_eq!(resumed_a["verified"], json!(true), "{resumed_a}");
    assert_eq!(resumed_a["source_asset"]["lifecycle"], json!("trashed"));

    // Case B: source export receipt is finalized but the target import receipt
    // is missing. Neither commit nor resume may mark the transfer completed.
    let plan_b = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset_b.asset_id,
        ],
    );
    let transfer_b = plan_b["transfer_id"].as_str().unwrap().to_string();
    let imported_b = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_b,
            "--stop-after",
            "import",
        ],
    );
    assert_eq!(imported_b["state"], json!("imported"), "{imported_b}");
    let digest_b = imported_b["package_digest"]
        .as_str()
        .expect("package digest")
        .to_string();
    delete_transfer_receipt(&mut target, &transfer_b);
    source
        .admin()
        .admin_transfer_finalize(
            &TransferFinalizeParams {
                transfer_id: transfer_b.clone(),
                target_library_id: target_library_id.clone(),
                package_digest: digest_b,
            },
            None,
        )
        .expect("source finalize directly");
    let source_b = source
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_b.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(source_b.lifecycle.status, LifecycleState::Trashed);
    let commit_b = hub_failure(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_b],
    );
    assert!(commit_b.contains("target_receipt_missing"), "{commit_b}");
    let status_b = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_b],
    );
    assert_ne!(status_b["state"], json!("completed"), "{status_b}");
    assert_eq!(status_b["state"], json!("imported"), "{status_b}");
    assert!(status_b["target_receipt"].is_null(), "{status_b}");
    assert!(status_b["verified"].is_null(), "{status_b}");
    let resume_b = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_b],
    );
    assert!(resume_b.contains("target_receipt_missing"), "{resume_b}");
    let status_b_again = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_b],
    );
    assert_ne!(status_b_again["state"], json!("completed"));
}

#[test]
fn hub_transfer_rechecks_source_visibility_before_export_and_finalize() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let source = Core::start(tmp.path(), "source");
    let target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    add_root(&target, &target_root);
    write_file(&source_root, "deny-export.png", &make_png(77));
    write_file(&source_root, "deny-finalize.png", &make_png(78));
    let deny_export = import_asset(
        &source,
        &source_root_id,
        "deny-export.png",
        "Deny Export",
        "/art/deny-export",
    );
    let deny_finalize = import_asset(
        &source,
        &source_root_id,
        "deny-finalize.png",
        "Deny Finalize",
        "/art/deny-finalize",
    );
    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);

    // Deny rule added after plan blocks commit and resume before export.
    let plan_export = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &deny_export.asset_id,
        ],
    );
    let transfer_export = plan_export["transfer_id"].as_str().unwrap().to_string();
    let package_export = PathBuf::from(plan_export["package_dir"].as_str().unwrap());
    let (rule_id, rule_revision) = deny_asset_rule(&source, &deny_export.asset_id);
    let commit_denied = hub_failure(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_export],
    );
    assert!(
        commit_denied.contains("not_found") || commit_denied.contains("out_of_scope"),
        "{commit_denied}"
    );
    assert!(!package_export.exists());
    let status_denied = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_export],
    );
    assert_eq!(
        status_denied["source_receipt"],
        Value::Null,
        "{status_denied}"
    );
    assert_eq!(
        status_denied["target_receipt"],
        Value::Null,
        "{status_denied}"
    );
    assert_eq!(status_denied["source_asset"]["lifecycle"], json!("active"));
    let resume_denied = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_export],
    );
    assert!(
        resume_denied.contains("not_found") || resume_denied.contains("out_of_scope"),
        "{resume_denied}"
    );
    assert!(!package_export.exists());
    delete_access_rule(&source, &rule_id, rule_revision);
    let resumed_export = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_export],
    );
    assert_eq!(resumed_export["state"], json!("completed"));
    assert_eq!(resumed_export["verified"], json!(true));
    assert_eq!(
        resumed_export["source_asset"]["lifecycle"],
        json!("trashed")
    );

    // Deny rule added after export blocks finalize while source stays active.
    let plan_finalize = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &deny_finalize.asset_id,
        ],
    );
    let transfer_finalize = plan_finalize["transfer_id"].as_str().unwrap().to_string();
    let exported_finalize = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_finalize,
            "--stop-after",
            "export",
        ],
    );
    assert_eq!(exported_finalize["state"], json!("exported"));
    let (rule_id, rule_revision) = deny_asset_rule(&source, &deny_finalize.asset_id);
    let resume_finalize_denied = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_finalize],
    );
    assert!(
        resume_finalize_denied.contains("not_found")
            || resume_finalize_denied.contains("out_of_scope"),
        "{resume_finalize_denied}"
    );
    let status_finalize = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_finalize],
    );
    assert_ne!(status_finalize["state"], json!("completed"));
    assert_eq!(
        status_finalize["source_asset"]["lifecycle"],
        json!("active")
    );
    assert_eq!(
        status_finalize["source_receipt"]["state"],
        json!("exported")
    );
    delete_access_rule(&source, &rule_id, rule_revision);
    let resumed_finalize = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_finalize],
    );
    assert_eq!(resumed_finalize["state"], json!("completed"));
    assert_eq!(resumed_finalize["verified"], json!(true));
    assert_eq!(
        resumed_finalize["source_asset"]["lifecycle"],
        json!("trashed")
    );
}

#[test]
fn hub_plan_rejects_package_dir_overlap_and_symlink() {
    let tmp = tempfile::tempdir().expect("tmp");
    let source = Core::start(tmp.path(), "source");
    let mut target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    fs::create_dir_all(&source_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    write_file(&source_root, "hubbad.png", &make_png(80));
    let asset = import_asset(
        &source,
        &source_root_id,
        "hubbad.png",
        "Hub Bad Path",
        "/art/hubbad",
    );

    // Hub directory inside the source library overlaps the package target.
    let overlapping_hub = source.library.join("hub-state");
    add_library(&overlapping_hub, "source", &source, None);
    add_library(&overlapping_hub, "target", &target, None);
    let overlap_plan = hub_json(
        &overlapping_hub,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset.asset_id,
        ],
    );
    assert_eq!(overlap_plan["ready"], json!(false), "{overlap_plan}");
    assert!(
        overlap_plan["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| {
                blocker["code"] == "package_dir_invalid"
                    && blocker["details"]["reason"] == "path_not_allowed"
            }),
        "{overlap_plan}"
    );

    #[cfg(unix)]
    {
        let real_hub = tmp.path().join("real-hub");
        fs::create_dir_all(&real_hub).unwrap();
        let link_hub = tmp.path().join("link-hub");
        std::os::unix::fs::symlink(&real_hub, &link_hub).unwrap();
        add_library(&link_hub, "source", &source, None);
        add_library(&link_hub, "target", &target, None);
        let symlink_plan = hub_json(
            &link_hub,
            &[
                "transfer",
                "plan",
                "--source",
                "source",
                "--target",
                "target",
                "--asset-id",
                &asset.asset_id,
            ],
        );
        assert_eq!(symlink_plan["ready"], json!(false), "{symlink_plan}");
        assert!(
            symlink_plan["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| {
                    blocker["code"] == "package_dir_invalid"
                        && blocker["details"]["reason"] == "symlink_not_allowed"
                }),
            "{symlink_plan}"
        );
    }
    target.stop();
}
