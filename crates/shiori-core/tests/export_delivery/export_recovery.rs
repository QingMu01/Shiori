use super::support::*;
use super::*;

#[test]
fn export_crash_after_rename_recovers_delivery_and_detects_target_mismatch() {
    // Crash after atomic rename but before the delivery commit: restart
    // verifies the published target and records delivery.
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_rename_before_delivery_commit",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "recover-rename");
    let submit = admin
        .assets_export(&export_params(&out_dir, Some("published"), &asset_id), None)
        .expect("submit");
    assert!(
        proc.wait_exit(Duration::from_secs(10)).is_some(),
        "core should abort at export.after_rename_before_delivery_commit; log: {}",
        fs::read_to_string(&workspace.log).unwrap_or_default()
    );
    let target = out_dir.join("published");
    let manifest_bytes = fs::read(target.join("manifest.json")).expect("manifest published");
    let manifest_sha = sha256_hex(&manifest_bytes);
    let (status, saved_sha, saved_json) =
        delivery_status_db(&workspace.library, &submit.delivery_id);
    assert_eq!(status, "running");
    assert_eq!(saved_sha.as_deref(), Some(manifest_sha.as_str()));
    assert!(saved_json.is_some());

    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.expect("result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(!result.aborted);
    assert_eq!(PathBuf::from(&result.target_path), target);
    assert_eq!(result.manifest_sha256, manifest_sha);
    assert_eq!(result.manifest_size_bytes as usize, manifest_bytes.len());
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(PathBuf::from(&delivery.delivery.target_path), target);
    assert_eq!(
        delivery.delivery.manifest_sha256.as_deref(),
        Some(manifest_sha.as_str())
    );
    assert_eq!(delivery.manifest_json.unwrap().into_bytes(), manifest_bytes);
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    proc.stop();

    // Tampering with a published artifact before recovery yields target_mismatch.
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_rename_before_delivery_commit",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "tamper-target");
    let submit = admin
        .assets_export(&export_params(&out_dir, Some("tampered"), &asset_id), None)
        .expect("submit");
    assert!(
        proc.wait_exit(Duration::from_secs(10)).is_some(),
        "core should abort after rename"
    );
    let target = out_dir.join("tampered");
    let output_path = target.join("items/0000/frames/f00.png");
    let mut altered = fs::read(&output_path).unwrap();
    altered.push(0);
    fs::write(&output_path, &altered).unwrap();
    let manifest_before = fs::read(target.join("manifest.json")).unwrap();

    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.code, ErrorCode::JobFailed);
    assert_eq!(error.details["job_id"], json!(submit.job_id));
    assert_eq!(error.details["reason"], json!("target_mismatch"));
    let result = match job.result.expect("result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(result.aborted);
    assert_eq!(result.manifest_sha256, "");
    assert_eq!(result.manifest_size_bytes, 0);
    assert_eq!(result.items.len(), 1);
    assert!(result.items[0].ok);
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert!(delivery.delivery.manifest_schema.is_none());
    assert!(delivery.delivery.manifest_sha256.is_none());
    assert!(delivery.manifest_json.is_none());
    let delivery_error = delivery.delivery.error.expect("delivery error");
    assert_eq!(delivery_error.details["reason"], json!("target_mismatch"));
    assert_eq!(
        fs::read(&output_path).unwrap(),
        altered,
        "target must not be modified"
    );
    assert_eq!(
        fs::read(target.join("manifest.json")).unwrap(),
        manifest_before
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .unwrap()
        .events;
    let failed_event = events
        .iter()
        .find(|event| {
            event.event_type == "export.failed"
                && event.data["delivery_id"] == json!(submit.delivery_id)
        })
        .expect("export.failed event");
    assert_eq!(failed_event.data["reason"], json!("target_mismatch"));
    assert_eq!(
        PathBuf::from(failed_event.data["target_path"].as_str().unwrap()),
        target
    );
    assert!(failed_event.data.get("root_id").is_none());
    assert!(failed_event.data.get("target_relative_path").is_none());
    proc.stop();
}

#[test]
fn export_crash_before_rename_rebuilds_and_rechecks_permissions_target_and_version() {
    // 1. Staging crash with target absent rebuilds on restart.
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "rebuild");
    let submit = admin
        .assets_export(&export_params(&out_dir, Some("rebuilt"), &asset_id), None)
        .expect("submit");
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    let target = out_dir.join("rebuilt");
    assert!(!target.exists(), "target must not exist before rename");
    let staging = out_dir.join(format!(".shiori-export-{}.tmp", submit.delivery_id));
    assert!(
        staging.is_dir(),
        "staging directory should remain after crash"
    );
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert!(target.join("manifest.json").is_file());
    assert_eq!(PathBuf::from(&submit.target_path), target);
    assert!(!staging.exists());
    let derived = workspace
        .library
        .join("derived/jobs/export")
        .join(&submit.job_id);
    assert!(!derived.exists());
    proc.stop();

    // 2. Session revoked before publish fails the whole delivery.
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "revoked");
    let session = issue_session(
        &mut admin,
        "revoked-export",
        CapabilityTier::FullContentWrite,
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, session.token.clone()).unwrap();
    let submit = data
        .assets_export(
            &export_params(&out_dir, Some("revoked-target"), &asset_id),
            None,
        )
        .expect("submit");
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    drop(data);
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE sessions SET revoked_at = '2026-12-19T12:00:00Z' WHERE session_id = ?1",
            rusqlite::params![session.session.session_id],
        )
        .unwrap();
    }
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.code, ErrorCode::JobFailed);
    assert_eq!(error.details["reason"], json!("session_revoked"));
    assert!(!out_dir.join("revoked-target").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        PathBuf::from(&delivery.delivery.target_path),
        out_dir.join("revoked-target")
    );
    assert_eq!(
        delivery.delivery.error.unwrap().details["reason"],
        json!("session_revoked")
    );
    proc.stop();

    // 3. Current version change on a bind_current item fails before publish.
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "version-change");
    let submit = admin
        .assets_export(
            &export_params(&out_dir, Some("stale-target"), &asset_id),
            None,
        )
        .expect("submit");
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE assets SET current_version_id = ?1 WHERE asset_id = ?2",
            rusqlite::params![uuid::Uuid::new_v4().to_string(), asset_id],
        )
        .unwrap();
    }
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let result = match job.result.expect("result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(result.aborted);
    assert_eq!(result.manifest_sha256, "");
    assert_eq!(result.items.len(), 1);
    assert!(!result.items[0].ok);
    assert_eq!(result.items[0].output_count, 0);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleVersion
    );
    assert_eq!(job.error.unwrap().details["reason"], json!("item_failed"));
    assert!(!out_dir.join("stale-target").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    proc.stop();

    // 4. A replaced target parent fails with target_changed before publishing.
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "changed-target");
    let submit = admin
        .assets_export(
            &export_params(&out_dir, Some("changed-target"), &asset_id),
            None,
        )
        .expect("submit");
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    let moved = out_dir.with_extension("moved");
    fs::rename(&out_dir, &moved).unwrap();
    fs::write(&out_dir, b"not a directory").unwrap();
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.details["reason"], json!("target_changed"));
    assert!(!moved.join("changed-target").exists());
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id,
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.delivery.error.unwrap().details["reason"],
        json!("target_changed")
    );
    proc.stop();

    // 5. A target that appears before publish fails target_exists untouched.
    let workspace = make_workspace();
    let gate_dir = workspace._tmp.path().join("export-gate");
    let (mut proc, mut admin) = start_export_gated_core(&workspace, &gate_dir);
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "appeared");
    let submit = admin
        .assets_export(
            &export_params(&out_dir, Some("appeared-target"), &asset_id),
            None,
        )
        .expect("submit");
    let appeared = out_dir.join("appeared-target");
    wait_export_stage_ready(&gate_dir, &submit.job_id, 1);
    fs::create_dir_all(&appeared).unwrap();
    fs::write(appeared.join("marker.txt"), b"keep").unwrap();
    release_export_stage_gate(&gate_dir, &submit.job_id, 1);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.details["reason"], json!("target_exists"));
    assert_eq!(fs::read(appeared.join("marker.txt")).unwrap(), b"keep");
    assert!(!appeared.join("manifest.json").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id,
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.delivery.error.unwrap().details["reason"],
        json!("target_exists")
    );
    proc.stop();

    // 6. An expired session fails before publish.
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "expired");
    let session = issue_session(
        &mut admin,
        "expired-export",
        CapabilityTier::FullContentWrite,
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, session.token.clone()).unwrap();
    let submit = data
        .assets_export(
            &export_params(&out_dir, Some("expired-target"), &asset_id),
            None,
        )
        .expect("submit");
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    drop(data);
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE sessions SET expires_epoch = 0, expires_at = '2000-01-01T00:00:00Z'
             WHERE session_id = ?1",
            rusqlite::params![session.session.session_id],
        )
        .unwrap();
    }
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.details["reason"], json!("session_expired"));
    assert!(!out_dir.join("expired-target").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id,
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.delivery.error.unwrap().details["reason"],
        json!("session_expired")
    );
    proc.stop();

    // 7. A target redirected into the library or runtime fails target_not_allowed.
    for (label, inside_library) in [("library", true), ("runtime", false)] {
        let workspace = make_workspace();
        let (mut proc, mut admin) = start_core(
            &workspace.library,
            &workspace.runtime,
            &workspace.log,
            &[
                ("SHIORI_ALLOW_TEST_FAULTS", "1"),
                (
                    "SHIORI_TEST_FAULT_POINTS",
                    "export.after_staging_before_rename",
                ),
            ],
        );
        let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, label);
        let submit = admin
            .assets_export(
                &export_params(&out_dir, Some("redirected-target"), &asset_id),
                None,
            )
            .expect("submit");
        assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
        let forbidden_target = if inside_library {
            workspace.library.as_path()
        } else {
            workspace.runtime.as_path()
        };
        let forbidden_target = fs::canonicalize(forbidden_target)
            .expect("canonicalize forbidden target root")
            .join("redirected-target");
        {
            let db = open_db(&workspace.library);
            db.execute(
                "UPDATE export_deliveries SET target_path = ?1, target_relative_path = ?1
                 WHERE delivery_id = ?2",
                rusqlite::params![forbidden_target.to_string_lossy(), submit.delivery_id],
            )
            .unwrap();
        }
        let (mut proc, mut admin) =
            start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
        let job = wait_job(&mut admin, &submit.job_id);
        assert_eq!(job.status, JobStatus::Failed, "{label}: {job:?}");
        let error = job.error.expect("job error");
        assert_eq!(
            error.details["reason"],
            json!("target_not_allowed"),
            "{label}"
        );
        assert!(!forbidden_target.exists(), "{label}");
        let delivery = admin
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: submit.delivery_id,
                include_manifest: None,
            })
            .unwrap();
        assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
        assert_eq!(
            PathBuf::from(&delivery.delivery.target_path),
            forbidden_target
        );
        assert_eq!(
            delivery.delivery.error.unwrap().details["reason"],
            json!("target_not_allowed"),
            "{label}"
        );
        proc.stop();
    }
}
