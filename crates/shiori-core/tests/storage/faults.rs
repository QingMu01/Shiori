use super::support::*;
use super::*;

#[test]
fn fault_import_after_blob_staged_before_tx_leaves_orphan_for_gc() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let a_sha = "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d";
    let (mut proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "import.after_blob_staged_before_tx",
            ),
        ],
    );
    let _ = admin.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            asset_id: seeded.asset_id.clone(),
            expected_version: seeded.version_id.clone(),
            root_id: Some(root_id),
            source: "a/upward_burst.png".to_string(),
            frame_structure: None,
            dry_run: None,
            files: None,
            upload_id: None,
            reuse_frame_structure: None,
        },
        Some("blob-fault"),
    );
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());
    assert!(
        blob_path(&library, a_sha).exists(),
        "staged blob should remain on disk"
    );
    assert!(blob_path(&library, &seeded.blob_sha256).exists());

    let (proc2, mut admin2) = start_core(&library, &runtime, &log);
    let view = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get after restart");
    let asset = view.items[0].asset.as_ref().expect("asset");
    assert_eq!(asset.current_version_id, seeded.version_id);
    assert_eq!(asset.version.version_number, 1);

    // The worker retention GC automatically removes the orphaned blob.
    wait_until(Duration::from_secs(5), || {
        !blob_path(&library, a_sha).exists()
    });
    assert!(!blob_path(&library, a_sha).exists());
    assert!(blob_path(&library, &seeded.blob_sha256).exists());
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!("SELECT COUNT(*) FROM blobs WHERE sha256 = '{}'", a_sha)
            ),
            0
        );
    }
    let gc = admin2
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc orphan blob");
    assert_eq!(gc.removed_blob_hashes, Vec::<String>::new());
    assert_eq!(gc.removed_blobs, 0);
    stop_core(proc2);
}

// ---------------------------------------------------------------------------
// GC protection for in-flight staging and placed-but-uncommitted blobs
// ---------------------------------------------------------------------------

#[test]
fn running_staging_tmp_file_survives_admin_gc() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (_proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_BLOB_STAGING_DELAY_MS", "2000"),
        ],
    );
    let runtime_for_thread = runtime.clone();
    let params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let handle = std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime_for_thread).expect("admin connection");
        client.assets_replace_content(&params, None)
    });

    let tmp_dir = library.join("tmp");
    let mut staged_path = None;
    wait_until(Duration::from_secs(5), || {
        if let Ok(entries) = fs::read_dir(&tmp_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("stage-") && name.ends_with(".tmp"))
                {
                    staged_path = Some(path);
                    return true;
                }
            }
        }
        false
    });
    let staged_path = staged_path.expect("staged temp path");
    let gc = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc during staging");
    assert_eq!(
        gc.removed_tmp_files, 0,
        "in-flight staging temp file must be protected"
    );
    assert!(
        staged_path.exists(),
        "in-flight staging temp file must not be deleted by admin GC"
    );
    let replaced = handle
        .join()
        .expect("request thread")
        .expect("replace content succeeds");
    assert!(replaced.new_version_id.is_some());
    assert!(
        !staged_path.exists(),
        "staging temp file cleans up after success"
    );
}

#[test]
fn placed_uncommitted_blob_survives_admin_and_automatic_gc() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let a_sha = "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d";
    let (_proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_BLOB_FINALIZE_DELAY_MS", "8000"),
        ],
    );
    let runtime_for_thread = runtime.clone();
    let params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let handle = std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime_for_thread).expect("admin connection");
        client.assets_replace_content(&params, None)
    });

    wait_until(Duration::from_secs(5), || {
        blob_path(&library, a_sha).exists()
    });
    let gc = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc during placed blob delay");
    assert_eq!(gc.removed_blobs, 0);
    assert!(gc.removed_blob_hashes.is_empty());
    assert!(
        blob_path(&library, a_sha).exists(),
        "placed but uncommitted blob must survive admin GC"
    );

    // Automatic retention GC runs periodically in the worker; an orphan tmp
    // file proves it ran while the placed blob remained protected.
    let orphan = library
        .join("tmp")
        .join(format!("auto-gc-orphan-{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&orphan, b"orphan").unwrap();
    wait_until(Duration::from_secs(10), || !orphan.exists());
    assert!(
        !handle.is_finished(),
        "placed blob delay should still be in flight when automatic GC ran"
    );
    assert!(
        blob_path(&library, a_sha).exists(),
        "placed but uncommitted blob must survive automatic GC"
    );

    let replaced = handle
        .join()
        .expect("request thread")
        .expect("replace content succeeds");
    assert!(replaced.new_version_id.is_some());
    assert!(blob_path(&library, a_sha).exists());
}

// ---------------------------------------------------------------------------
// Fault injection: transaction rollback before commit
// ---------------------------------------------------------------------------

#[test]
fn fault_tx_after_authority_writes_before_commit_rolls_back_everything() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (mut proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "tx.after_authority_writes_before_commit",
            ),
        ],
    );
    let _ = admin.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            asset_id: seeded.asset_id.clone(),
            expected_version: seeded.version_id.clone(),
            root_id: Some(root_id.clone()),
            source: "a/upward_burst.png".to_string(),
            frame_structure: None,
            dry_run: None,
            files: None,
            upload_id: None,
            reuse_frame_structure: None,
        },
        Some("tx-fault"),
    );
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());

    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM asset_versions WHERE asset_id = '{}'",
                    seeded.asset_id
                )
            ),
            1
        );
        let (current, version_count): (String, i64) = db
            .query_row(
                "SELECT current_version_id, (SELECT COUNT(*) FROM asset_versions) FROM assets WHERE asset_id = ?1",
                [&seeded.asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(current, seeded.version_id);
        assert_eq!(version_count, 1);
        assert_eq!(audit_count(&db, "assets.replace_content"), 0);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM events WHERE event_type = 'asset.version_created'"
            ),
            0
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'tx-fault'"
            ),
            0
        );
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM outbox WHERE payload_json LIKE '%\"version_id\":\"%' AND payload_json NOT LIKE '%{}%'",
                    seeded.version_id
                )
            ),
            0
        );
    }

    let (proc2, mut admin2) = start_core(&library, &runtime, &log);
    let view = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get after restart");
    let asset = view.items[0].asset.as_ref().unwrap();
    assert_eq!(asset.current_version_id, seeded.version_id);
    assert_eq!(asset.version.version_number, 1);
    // The previous request's key is still unconsumed on a fresh retry.
    let retried = admin2
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            Some("tx-fault"),
        )
        .expect("retry after rollback");
    assert!(retried.applied);
    assert_eq!(retried.version.as_ref().unwrap().version_number, 2);
    stop_core(proc2);
}

// ---------------------------------------------------------------------------
// Fault injection: committed response lost
// ---------------------------------------------------------------------------

#[test]
fn fault_response_after_commit_before_send_replays_same_version() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (mut proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "response.after_commit_before_send",
            ),
        ],
    );
    let params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let _ = admin.assets_replace_content(&params, Some("resp-key"));
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());

    let committed_version = {
        let db = open_db(&library);
        let version: String = db
            .query_row(
                "SELECT current_version_id FROM assets WHERE asset_id = ?1",
                [&seeded.asset_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_ne!(version, seeded.version_id);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM asset_versions WHERE asset_id = '{}'",
                    seeded.asset_id
                )
            ),
            2
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM events WHERE event_type = 'asset.version_created'"
            ),
            1
        );
        assert_eq!(audit_count(&db, "assets.replace_content"), 1);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'resp-key'"
            ),
            1
        );
        version
    };

    let (proc2, mut admin2) = start_core(&library, &runtime, &log);
    let replay = admin2
        .assets_replace_content(&params, Some("resp-key"))
        .expect("idempotent replay");
    assert!(replay.applied);
    assert_eq!(
        replay.new_version_id.as_deref(),
        Some(committed_version.as_str())
    );
    assert_eq!(replay.current_version_id, committed_version);
    assert_eq!(
        replay.version.as_ref().unwrap().version_id,
        committed_version
    );
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM asset_versions WHERE asset_id = '{}'",
                    seeded.asset_id
                )
            ),
            2
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM events WHERE event_type = 'asset.version_created'"
            ),
            1
        );
        assert_eq!(audit_count(&db, "assets.replace_content"), 1);
    }
    let different_params = expect_api_error(admin2.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            source: "b/upward_burst.png".to_string(),
            upload_id: None,
            reuse_frame_structure: None,
            ..params.clone()
        },
        Some("resp-key"),
    ));
    assert_eq!(different_params.code, ErrorCode::Conflict);
    assert_eq!(
        different_params
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );
    stop_core(proc2);
}

// ---------------------------------------------------------------------------
// Fault injection: derived output written before outbox ack
// ---------------------------------------------------------------------------

#[test]
fn fault_derived_after_output_write_before_ack_replays_single_output() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    // Start once without faults to drain the seeded outbox.
    let (proc0, _admin0) = start_core(&library, &runtime, &log);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(&db, "SELECT COUNT(*) FROM derived_outputs") >= 1
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    stop_core(proc0);
    let baseline_files = derived_files(&library).len();
    let baseline_outputs = {
        let db = open_db(&library);
        count(&db, "SELECT COUNT(*) FROM derived_outputs")
    };

    let (mut proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "derived.after_output_write_before_ack",
            ),
            ("SHIORI_TEST_DERIVED_DELAY_MS", "300"),
        ],
    );
    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace before derived crash");
    let new_version = replaced.new_version_id.clone().unwrap();
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                    new_version
                )
            ),
            0
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL"
            ),
            2
        );
    }
    let files_after_crash = derived_files(&library);
    assert_eq!(files_after_crash.len(), baseline_files + 1);

    let (proc2, mut admin2) = start_core(&library, &runtime, &log);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            ),
        ) == 2
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    let db = open_db(&library);
    assert_eq!(
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            )
        ),
        2
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM derived_outputs"),
        baseline_outputs + 2
    );
    let files_after_replay = derived_files(&library);
    assert_eq!(files_after_replay.len(), baseline_files + 2);
    // Verify the asset still resolves and the current version is intact.
    let view = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        view.items[0].asset.as_ref().unwrap().current_version_id,
        new_version
    );
    stop_core(proc2);
}

// ---------------------------------------------------------------------------
// Slow derived task runs outside database locks
// ---------------------------------------------------------------------------

#[test]
fn slow_derived_task_does_not_block_queries_or_short_commands() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    // Drain the seed outbox before enabling the artificial derived delay.
    let (proc0, _admin0) = start_core(&library, &runtime, &log);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(&db, "SELECT COUNT(*) FROM derived_outputs") >= 1
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    stop_core(proc0);

    let delay_ms = 1500u64;
    let (proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_DERIVED_DELAY_MS", &delay_ms.to_string()),
        ],
    );
    let fw = issue_session(&mut admin, "slow-fw", CapabilityTier::FullContentWrite);
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    let replace_started = Instant::now();
    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace");
    let new_version = replaced.new_version_id.clone().unwrap();

    // Give the worker time to enter its slow derived computation.
    std::thread::sleep(Duration::from_millis(250));

    let query_started = Instant::now();
    let view = fw_client
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("concurrent asset query");
    let query_elapsed = query_started.elapsed();
    assert_eq!(
        view.items[0].asset.as_ref().unwrap().current_version_id,
        new_version
    );
    assert!(
        query_elapsed < Duration::from_millis(500),
        "query took {query_elapsed:?} while derived task delayed {delay_ms}ms"
    );

    let command_started = Instant::now();
    let updated = fw_client
        .call_value(
            "assets.update_metadata",
            json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "并发短命令"}}]}),
            None,
        )
        .expect("short write while derived delayed");
    let command_elapsed = command_started.elapsed();
    assert_eq!(updated["items"][0]["status"], json!("updated"));
    assert!(
        command_elapsed < Duration::from_millis(500),
        "short command took {command_elapsed:?} while derived task delayed {delay_ms}ms"
    );
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                    new_version
                )
            ),
            0,
            "derived work should still be in flight"
        );
    }

    wait_until(Duration::from_secs(6), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            ),
        ) == 1
    });
    let total_elapsed = replace_started.elapsed();
    assert!(
        total_elapsed >= Duration::from_millis(delay_ms - 100),
        "derived task finished too early: {total_elapsed:?}"
    );
    stop_core(proc);
}

// ---------------------------------------------------------------------------
// jobs.get visibility and in-process worker recovery
// ---------------------------------------------------------------------------
