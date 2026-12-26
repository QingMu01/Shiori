use super::support::*;
use super::*;

fn assert_transfer_one_interrupt_resume_and_idempotency(
    hub_dir: &Path,
    source: &Core,
    target: &Core,
    one: &ImportedAsset,
    transfer_one: &str,
    package_one: &Path,
) {
    // Interrupt after export: target has no asset and no half package.
    let exported = hub_json(
        hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            transfer_one,
            "--stop-after",
            "export",
        ],
    );
    assert_eq!(exported["state"], json!("exported"), "{exported}");
    assert!(exported["exported_at"].is_string());
    assert!(exported["package_digest"].is_string());
    assert!(package_one.join("transfer.json").is_file());
    assert!(package_one.join("blobs").is_dir());
    let source_receipt = source
        .admin()
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_one.to_string(),
        })
        .unwrap()
        .export
        .expect("source export receipt");
    assert_eq!(source_receipt.state, "exported");
    let target_absent = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: one.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(target_absent.items[0].asset.is_none());
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: one.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );
    // Import is not performed after export-only stop.
    let target_status = target
        .admin()
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_one.to_string(),
        })
        .unwrap();
    assert!(target_status.import.is_none());

    // Simulate a crash where the export succeeded on Core but hub state was
    // not saved; resume must reconcile from the source receipt.
    edit_hub_transfer(hub_dir, transfer_one, |record| {
        record.insert("state".to_string(), json!("planned"));
        record.remove("exported_at");
        record.remove("package_digest");
        record.insert("steps".to_string(), json!([]));
    });

    // Resume completes the interrupted transfer and verifies both sides.
    let resumed_one = hub_json(
        hub_dir,
        &["transfer", "resume", "--transfer-id", transfer_one],
    );
    assert_eq!(resumed_one["state"], json!("completed"), "{resumed_one}");
    assert_eq!(resumed_one["verified"], json!(true), "{resumed_one}");
    assert_eq!(resumed_one["verification"].as_array().unwrap().len(), 0);
    assert!(resumed_one["finalized_at"].is_string());
    assert_eq!(resumed_one["source_receipt"]["state"], json!("finalized"));
    assert_eq!(resumed_one["target_receipt"]["state"], json!("imported"));
    assert_eq!(resumed_one["source_asset"]["lifecycle"], json!("trashed"));
    assert_eq!(resumed_one["target_asset"]["lifecycle"], json!("active"));
    assert_eq!(
        resumed_one["target_asset"]["current_version_id"],
        json!(one.version_id)
    );
    assert_eq!(
        resumed_one["source_receipt"]["package_digest"],
        resumed_one["package_digest"]
    );
    assert_eq!(
        resumed_one["target_receipt"]["package_digest"],
        resumed_one["package_digest"]
    );
    let target_asset = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: one.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(target_asset.current_version_id, one.version_id);
    assert_eq!(
        target_asset.metadata.fields.title.as_deref(),
        Some("Move One")
    );
    let source_asset = source
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: one.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(source_asset.lifecycle.status, LifecycleState::Trashed);
    assert_eq!(source_asset.current_version_id, one.version_id);

    // Idempotent resume and duplicate commit do not re-apply side effects.
    let resumed_again = hub_json(
        hub_dir,
        &["transfer", "resume", "--transfer-id", transfer_one],
    );
    assert_eq!(resumed_again["state"], json!("completed"));
    assert_eq!(resumed_again["verified"], json!(true));
    let commit_again = hub_json(
        hub_dir,
        &["transfer", "commit", "--transfer-id", transfer_one],
    );
    assert_eq!(commit_again["state"], json!("completed"));
    let target_after = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: one.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(target_after.lifecycle.status, LifecycleState::Active);
    assert_eq!(target_after.current_version_id, one.version_id);
}

fn assert_transfer_target_offline_and_resume_all(
    hub_dir: &Path,
    source: &Core,
    target: &mut Core,
    two: &ImportedAsset,
) {
    // Target offline after export: commit fails at import and state is kept.
    let plan_two = hub_json(
        hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &two.asset_id,
        ],
    );
    let transfer_two = plan_two["transfer_id"].as_str().unwrap().to_string();
    target.stop();
    let offline_error = hub_failure(
        hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_two],
    );
    assert!(offline_error.contains("library_offline"), "{offline_error}");
    let state_two = hub_json(
        hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_two],
    );
    assert_eq!(state_two["state"], json!("exported"), "{state_two}");
    assert!(
        state_two["last_error"]["step"] == json!("import"),
        "{state_two}"
    );
    assert_eq!(state_two["target_online"], json!(false));
    assert_eq!(state_two["source_online"], json!(true));
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: two.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );
    target.restart();

    // resume --all completes pending transfers only.
    let resumed_all = hub_json(hub_dir, &["transfer", "resume", "--all"]);
    let resumed_items = resumed_all["items"].as_array().unwrap();
    assert_eq!(resumed_items.len(), 1, "{resumed_all}");
    assert_eq!(resumed_items[0]["transfer_id"], json!(transfer_two));
    assert_eq!(resumed_items[0]["result"]["state"], json!("completed"));
    assert_eq!(resumed_items[0]["result"]["verified"], json!(true));
    assert!(resumed_items[0]["error"].is_null());
    let target_two = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: two.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(target_two.lifecycle.status, LifecycleState::Active);
}

fn assert_transfer_placement_conflict(
    hub_dir: &Path,
    source: &Core,
    target: &Core,
    three: &ImportedAsset,
    occupant: &ImportedAsset,
) {
    // Placement conflict: plan not ready, commit rejected, no side effects.
    let blocked_plan = hub_json(
        hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &three.asset_id,
        ],
    );
    assert_eq!(blocked_plan["ready"], json!(false), "{blocked_plan}");
    assert!(
        blocked_plan["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "placement_conflict")
    );
    let blocked_commit = hub_failure(
        hub_dir,
        &[
            "transfer",
            "commit",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &three.asset_id,
        ],
    );
    assert!(blocked_commit.contains("plan_blocked"), "{blocked_commit}");
    let occupant_after = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: occupant.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(occupant_after.lifecycle.status, LifecycleState::Active);
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: three.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );
}

fn assert_transfer_override_interrupt_and_source_offline(
    hub_dir: &Path,
    source: &mut Core,
    three: &ImportedAsset,
) {
    // Override resolves placement; interrupt after import then resume finalizes.
    let override_plan = hub_json(
        hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &three.asset_id,
            "--placement",
            "/art/free",
        ],
    );
    assert_eq!(override_plan["ready"], json!(true), "{override_plan}");
    let transfer_three = override_plan["transfer_id"].as_str().unwrap().to_string();
    let imported_only = hub_json(
        hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_three,
            "--stop-after",
            "import",
        ],
    );
    assert_eq!(imported_only["state"], json!("imported"), "{imported_only}");
    assert_eq!(imported_only["imported_placement"], json!("/art/free"));
    assert_eq!(imported_only["source_asset"]["lifecycle"], json!("active"));
    assert_eq!(imported_only["target_asset"]["lifecycle"], json!("active"));
    assert_eq!(imported_only["source_receipt"]["state"], json!("exported"));
    assert_eq!(imported_only["target_receipt"]["state"], json!("imported"));
    // Shared history/version marker: both libraries carry the same version id
    // and identical content, so the merged card keeps duplicate provenance.
    let shared_version_search = hub_json(hub_dir, &["search", "three.png"]);
    let shared_items = shared_version_search["items"].as_array().unwrap();
    assert_eq!(shared_items.len(), 1, "{shared_version_search}");
    assert_eq!(shared_items[0]["version_id"], json!(three.version_id));
    assert_eq!(shared_items[0]["shared_version_id"], json!(true));
    assert_eq!(
        shared_items[0]["duplicate_sources"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        shared_items[0]["duplicate_sources"][0]["version_id"],
        json!(three.version_id)
    );
    // Simulate hub state lost right after target import; resume reconciles the
    // target receipt without calling import again.
    edit_hub_transfer(hub_dir, &transfer_three, |record| {
        record.insert("state".to_string(), json!("exported"));
        record.remove("imported_at");
        record.remove("imported_placement");
        record.remove("version_ids");
        record.remove("current_version_id");
        if let Some(steps) = record.get_mut("steps").and_then(Value::as_array_mut) {
            steps.retain(|step| step["step"] != json!("import"));
        }
    });
    // Source offline during resume keeps state; restart completes finalize.
    source.stop();
    let source_offline = hub_failure(
        hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_three],
    );
    assert!(
        source_offline.contains("library_offline"),
        "{source_offline}"
    );
    let offline_three = hub_json(
        hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_three],
    );
    assert_eq!(offline_three["state"], json!("imported"), "{offline_three}");
    assert_eq!(offline_three["source_online"], json!(false));
    assert_eq!(offline_three["last_error"]["step"], json!("finalize"));
    source.restart();
    let resumed_three = hub_json(
        hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_three],
    );
    assert_eq!(
        resumed_three["state"],
        json!("completed"),
        "{resumed_three}"
    );
    assert_eq!(resumed_three["verified"], json!(true));
    assert_eq!(resumed_three["source_asset"]["lifecycle"], json!("trashed"));
    assert_eq!(resumed_three["imported_placement"], json!("/art/free"));
}

fn assert_transfer_source_changed(hub_dir: &Path, source: &Core, four: &ImportedAsset) {
    // Source changed after export: finalize refuses and keeps recoverable state.
    let plan_four = hub_json(
        hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &four.asset_id,
        ],
    );
    let transfer_four = plan_four["transfer_id"].as_str().unwrap().to_string();
    let export_four = hub_json(
        hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_four,
            "--stop-after",
            "export",
        ],
    );
    assert_eq!(export_four["state"], json!("exported"));
    {
        let mut admin = source.admin();
        let view = admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: four.asset_id.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .clone()
            .unwrap();
        admin
            .assets_update_metadata(
                &UpdateMetadataParams {
                    dry_run: None,
                    atomic: None,
                    approval_id: None,
                    items: vec![UpdateMetadataItem {
                        asset_id: four.asset_id.clone(),
                        expected_metadata_revision: view.metadata_revision,
                        expected_version: Some(view.current_version_id.clone()),
                        mode: None,
                        patch: MetadataPatch {
                            summary: Some("changed before finalize".to_string()),
                            ..MetadataPatch::default()
                        },
                    }],
                },
                None,
            )
            .expect("modify source after export");
    }
    let changed_error = hub_failure(
        hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_four],
    );
    assert!(changed_error.contains("source_changed"), "{changed_error}");
    let changed_status = hub_json(
        hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_four],
    );
    assert_eq!(
        changed_status["state"],
        json!("imported"),
        "{changed_status}"
    );
    assert_eq!(changed_status["last_error"]["step"], json!("finalize"));
    assert_eq!(changed_status["last_error"]["code"], json!("conflict"));
    assert_eq!(
        changed_status["last_error"]["details"]["reason"],
        json!("source_changed")
    );
    assert_eq!(changed_status["source_asset"]["lifecycle"], json!("active"));
    assert_eq!(changed_status["target_asset"]["lifecycle"], json!("active"));
    assert!(changed_status["verified"].is_null());
    let resume_four = hub_failure(
        hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_four],
    );
    assert!(resume_four.contains("source_changed"), "{resume_four}");
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: four.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );
}

#[test]
fn hub_transfer_plan_commit_interrupt_resume_conflicts_and_audits() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut source = Core::start(tmp.path(), "source");
    let mut target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    let target_root_id = add_root(&target, &target_root);

    write_file(&source_root, "one.png", &make_png(51));
    write_file(&source_root, "two.png", &make_png(52));
    write_file(&source_root, "three.png", &make_png(53));
    write_file(&source_root, "four.png", &make_png(54));
    write_file(&target_root, "occupant.png", &make_png(55));
    let one = import_asset(&source, &source_root_id, "one.png", "Move One", "/art/one");
    let two = import_asset(&source, &source_root_id, "two.png", "Move Two", "/art/two");
    let three = import_asset(
        &source,
        &source_root_id,
        "three.png",
        "Move Three",
        "/art/blocked",
    );
    let four = import_asset(
        &source,
        &source_root_id,
        "four.png",
        "Move Four",
        "/art/changed",
    );
    let occupant = import_asset(
        &target,
        &target_root_id,
        "occupant.png",
        "Occupant",
        "/art/blocked",
    );

    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);

    // Plan is side-effect free: no receipts and no package directory.
    let plan_one = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &one.asset_id,
        ],
    );
    assert_eq!(plan_one["ready"], json!(true), "{plan_one}");
    assert_eq!(plan_one["source_version_id"], json!(one.version_id));
    assert_eq!(plan_one["placement"]["path"], json!("/art/one"));
    assert_eq!(plan_one["steps"], json!(["export", "import", "finalize"]));
    let transfer_one = plan_one["transfer_id"].as_str().unwrap().to_string();
    let package_one = PathBuf::from(plan_one["package_dir"].as_str().unwrap());
    assert!(!package_one.exists(), "plan must not write the package");
    assert!(
        package_one
            .to_string_lossy()
            .starts_with(&hub_dir.to_string_lossy().to_string())
    );
    let source_status_after_plan = source
        .admin()
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_one.clone(),
        })
        .expect("source status");
    assert!(source_status_after_plan.receipts.is_empty());
    let target_status_after_plan = target
        .admin()
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_one.clone(),
        })
        .expect("target status");
    assert!(target_status_after_plan.receipts.is_empty());
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: one.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );

    assert_transfer_one_interrupt_resume_and_idempotency(
        &hub_dir,
        &source,
        &target,
        &one,
        &transfer_one,
        &package_one,
    );

    assert_transfer_target_offline_and_resume_all(&hub_dir, &source, &mut target, &two);

    assert_transfer_placement_conflict(&hub_dir, &source, &target, &three, &occupant);

    assert_transfer_override_interrupt_and_source_offline(&hub_dir, &mut source, &three);

    assert_transfer_source_changed(&hub_dir, &source, &four);

    // Status/list and hub + Core audits remain inspectable.
    let list = hub_json(&hub_dir, &["transfer", "list"]);
    assert!(list["transfers"].as_array().unwrap().len() >= 4);
    let state_doc: Value =
        serde_json::from_slice(&fs::read(hub_dir.join("hub.json")).expect("hub state"))
            .expect("state json");
    let ops: Vec<String> = state_doc["audit"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["op"].as_str().map(str::to_string))
        .collect();
    for expected in [
        "library.add",
        "transfer.plan",
        "transfer.export",
        "transfer.import",
        "transfer.finalize",
    ] {
        assert!(
            ops.iter().any(|op| op == expected),
            "missing hub audit {expected}: {ops:?}"
        );
    }
    let source_audits = source
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.transfer.export".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(source_audits.events.len(), 4);
    let target_audits = target
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.transfer.import".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(target_audits.events.len(), 4);
    let finalize_audits = source
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.transfer.finalize".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert!(finalize_audits.events.len() >= 3);

    // Completed status survives source going offline with verification unknown.
    source.stop();
    let offline_status = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_one],
    );
    assert_eq!(offline_status["state"], json!("completed"));
    assert_eq!(offline_status["source_online"], json!(false));
    assert!(offline_status["verified"].is_null());

    // Restart target -> source can be restarted cleanly for cleanup.
    source.restart();
    let final_status = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_one],
    );
    assert_eq!(final_status["verified"], json!(true));
}

#[test]
fn hub_transfer_resume_skips_uncommitted_plans() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let source = Core::start(tmp.path(), "source");
    let target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    let target_root_id = add_root(&target, &target_root);
    write_file(&source_root, "ready.png", &make_png(71));
    write_file(&source_root, "blocked.png", &make_png(72));
    write_file(&target_root, "occupant.png", &make_png(73));
    let ready = import_asset(
        &source,
        &source_root_id,
        "ready.png",
        "Ready Plan",
        "/art/ready",
    );
    let blocked = import_asset(
        &source,
        &source_root_id,
        "blocked.png",
        "Blocked Plan",
        "/art/blocked-plan",
    );
    let occupant = import_asset(
        &target,
        &target_root_id,
        "occupant.png",
        "Occupant Plan",
        "/art/blocked-plan",
    );
    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);

    // A pure ready plan is a no-op for both resume --all and single resume.
    let ready_plan = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &ready.asset_id,
        ],
    );
    assert_eq!(ready_plan["ready"], json!(true), "{ready_plan}");
    let ready_id = ready_plan["transfer_id"].as_str().unwrap().to_string();
    let ready_package = PathBuf::from(ready_plan["package_dir"].as_str().unwrap());
    let resumed_all = hub_json(&hub_dir, &["transfer", "resume", "--all"]);
    assert!(
        resumed_all["items"].as_array().unwrap().is_empty(),
        "{resumed_all}"
    );
    let resumed_ready = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &ready_id],
    );
    assert_eq!(resumed_ready["state"], json!("planned"), "{resumed_ready}");
    assert!(!ready_package.exists());
    assert!(
        source
            .admin()
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: ready_id.clone(),
            })
            .unwrap()
            .receipts
            .is_empty()
    );
    assert!(
        target
            .admin()
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: ready_id.clone(),
            })
            .unwrap()
            .receipts
            .is_empty()
    );
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: ready.asset_id.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );

    // A blocked plan is never exported by resume either.
    let blocked_plan = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &blocked.asset_id,
        ],
    );
    assert_eq!(blocked_plan["ready"], json!(false), "{blocked_plan}");
    let blocked_id = blocked_plan["transfer_id"].as_str().unwrap().to_string();
    let blocked_package = PathBuf::from(blocked_plan["package_dir"].as_str().unwrap());
    let resumed_all_blocked = hub_json(&hub_dir, &["transfer", "resume", "--all"]);
    assert!(
        resumed_all_blocked["items"].as_array().unwrap().is_empty(),
        "{resumed_all_blocked}"
    );
    let blocked_resume = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &blocked_id],
    );
    assert!(blocked_resume.contains("plan_blocked"), "{blocked_resume}");
    assert!(!blocked_package.exists());
    assert!(
        source
            .admin()
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: blocked_id.clone(),
            })
            .unwrap()
            .receipts
            .is_empty()
    );
    assert!(
        target
            .admin()
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: blocked_id.clone(),
            })
            .unwrap()
            .receipts
            .is_empty()
    );
    let occupant_after = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: occupant.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(occupant_after.lifecycle.status, LifecycleState::Active);
}
