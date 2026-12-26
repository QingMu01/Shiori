use super::support::*;
use super::*;

#[test]
fn export_stage_verification_failures_record_item_errors_and_publish_nothing() {
    // 1. Candidate bytes replaced after per-item verification: item 0 fails
    // with a structured verification error while item 1 keeps its result.
    let workspace = make_workspace();
    let gate_dir = workspace._tmp.path().join("export-gate");
    let (mut proc, mut admin) = start_export_gated_core(&workspace, &gate_dir);
    let (asset_a, asset_c, out_dir) = prepare_pair_export(&workspace, &mut admin, "tamper-stage");
    let submit = admin
        .assets_export(&pair_export_params(&asset_a, &asset_c, &out_dir), None)
        .expect("submit");
    let derived = workspace
        .library
        .join("derived/jobs/export")
        .join(&submit.job_id);
    let derived_thread = derived.clone();
    let gate_thread = gate_dir.clone();
    let job_thread = submit.job_id.clone();
    let tamper = std::thread::spawn(move || {
        wait_export_stage_ready(&gate_thread, &job_thread, 1);
        let target = derived_thread.join("outputs/items/0000/frames/f00.png");
        let replacement = derived_thread.join("outputs/items/0000/frames/f01.png");
        let bytes = fs::read(&replacement).expect("replacement frame");
        fs::write(&target, &bytes).expect("replace candidate");
        release_export_stage_gate(&gate_thread, &job_thread, 1);
    });
    let job = wait_job(&mut admin, &submit.job_id);
    tamper.join().expect("tamper thread");
    assert_eq!(job.attempts, 1);
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_aborted_pair_result(&job, &delivery.delivery, &asset_a, "sha256");
    assert!(!out_dir.join("delivery").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    assert!(!derived.exists());
    {
        let db = open_db(&workspace.library);
        let error_json: Option<String> = db
            .query_row(
                "SELECT error_json FROM export_delivery_items
                 WHERE delivery_id = ?1 AND item_index = 0",
                rusqlite::params![submit.delivery_id],
                |row| row.get(0),
            )
            .unwrap();
        let item_error: ApiError =
            serde_json::from_str(error_json.as_deref().expect("item error row")).unwrap();
        assert_eq!(
            item_error.details["reason"],
            json!("output_verification_failed")
        );
        assert_eq!(item_error.details["field"], json!("sha256"));
        assert_eq!(
            item_error.details["path"],
            json!("items/0000/frames/f00.png")
        );
    }
    proc.stop();

    // 2. Continuous candidate loss exhausts the 3 attempts; the final failure
    // must mark the affected item failed with a locatable verification error.
    let workspace = make_workspace();
    let gate_dir = workspace._tmp.path().join("export-gate");
    let (mut proc, mut admin) = start_export_gated_core(&workspace, &gate_dir);
    let (asset_a, asset_c, out_dir) = prepare_pair_export(&workspace, &mut admin, "missing-stage");
    let submit = admin
        .assets_export(&pair_export_params(&asset_a, &asset_c, &out_dir), None)
        .expect("submit");
    let derived = workspace
        .library
        .join("derived/jobs/export")
        .join(&submit.job_id);
    let derived_thread = derived.clone();
    let gate_thread = gate_dir.clone();
    let job_thread = submit.job_id.clone();
    let remover = std::thread::spawn(move || {
        let target = derived_thread.join("outputs/items/0000/frames/f00.png");
        let mut removed = 0usize;
        for attempt in 1..=3 {
            wait_export_stage_ready(&gate_thread, &job_thread, attempt);
            fs::remove_file(&target)
                .unwrap_or_else(|error| panic!("remove candidate attempt {attempt}: {error}"));
            removed += 1;
            release_export_stage_gate(&gate_thread, &job_thread, attempt);
        }
        removed
    });
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(remover.join().unwrap(), 3, "each attempt removes frame 0");
    assert_eq!(job.attempts, 3);
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_aborted_pair_result(&job, &delivery.delivery, &asset_a, "exists");
    assert!(!out_dir.join("delivery").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    assert!(!derived.exists());
    proc.stop();

    // 3. A transient candidate loss still recovers on retry and publishes all
    // verified outputs.
    let workspace = make_workspace();
    let gate_dir = workspace._tmp.path().join("export-gate");
    let (mut proc, mut admin) = start_export_gated_core(&workspace, &gate_dir);
    let (asset_a, asset_c, out_dir) =
        prepare_pair_export(&workspace, &mut admin, "transient-stage");
    let submit = admin
        .assets_export(&pair_export_params(&asset_a, &asset_c, &out_dir), None)
        .expect("submit");
    let derived = workspace
        .library
        .join("derived/jobs/export")
        .join(&submit.job_id);
    let derived_thread = derived.clone();
    let gate_thread = gate_dir.clone();
    let job_thread = submit.job_id.clone();
    let once = std::thread::spawn(move || {
        let target = derived_thread.join("outputs/items/0000/frames/f00.png");
        wait_export_stage_ready(&gate_thread, &job_thread, 1);
        fs::remove_file(&target).expect("remove candidate attempt 1");
        release_export_stage_gate(&gate_thread, &job_thread, 1);
        wait_export_stage_ready(&gate_thread, &job_thread, 2);
        release_export_stage_gate(&gate_thread, &job_thread, 2);
        1usize
    });
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(once.join().unwrap(), 1, "first attempt loses frame 0");
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(job.attempts, 2);
    let result = match job.result.expect("job result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    assert!(!result.aborted);
    assert_eq!(result.success_count, 2);
    assert_eq!(result.failure_count, 0);
    assert!(
        result
            .items
            .iter()
            .all(|item| item.ok && item.output_count == 7)
    );
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(delivery.delivery.output_count, 14);
    let manifest: Value =
        serde_json::from_str(delivery.manifest_json.as_deref().expect("manifest json")).unwrap();
    let outputs: Vec<&Value> = manifest["items"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|item| item["outputs"].as_array().unwrap())
        .collect();
    assert_eq!(outputs.len(), 14);
    for output in outputs {
        let bytes = fs::read(
            out_dir
                .join("delivery")
                .join(output["path"].as_str().unwrap()),
        )
        .unwrap();
        assert_eq!(sha256_hex(&bytes), output["sha256"].as_str().unwrap());
    }
    assert!(!derived.exists());
    proc.stop();
}

#[test]
fn export_stage_verification_reports_every_invalid_item() {
    for (scenario, field) in [("different", "sha256"), ("missing", "exists")] {
        let workspace = make_workspace();
        let gate_dir = workspace._tmp.path().join("export-gate");
        let (mut proc, mut admin) = start_export_gated_core(&workspace, &gate_dir);
        let (asset_ids, out_dir) =
            prepare_quad_export(&workspace, &mut admin, &format!("batch-{scenario}"));
        let params = ExportParams {
            target_dir: out_dir.to_string_lossy().into_owned(),
            relative_dir: Some("delivery".to_string()),
            spec: None,
            items: asset_ids
                .iter()
                .map(|asset_id| ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                })
                .collect(),
        };
        let submit = admin.assets_export(&params, None).expect("submit");
        let derived = workspace
            .library
            .join("derived/jobs/export")
            .join(&submit.job_id);
        let derived_thread = derived.clone();
        let gate_thread = gate_dir.clone();
        let job_thread = submit.job_id.clone();
        let scenario_owned = scenario.to_string();
        let tamper = std::thread::spawn(move || {
            let targets = [
                derived_thread.join("outputs/items/0003/frames/f00.png"),
                derived_thread.join("outputs/items/0000/frames/f00.png"),
            ];
            let attempts = if scenario_owned == "missing" { 3 } else { 1 };
            for attempt in 1..=attempts {
                wait_export_stage_ready(&gate_thread, &job_thread, attempt);
                for target in &targets {
                    if scenario_owned == "missing" {
                        fs::remove_file(target).unwrap_or_else(|error| {
                            panic!("remove candidate attempt {attempt}: {error}")
                        });
                    } else {
                        let replacement = target.parent().unwrap().join("f01.png");
                        let bytes = fs::read(&replacement).expect("replacement frame");
                        fs::write(target, &bytes).expect("replace candidate");
                    }
                }
                release_export_stage_gate(&gate_thread, &job_thread, attempt);
            }
            attempts
        });
        let job = wait_job(&mut admin, &submit.job_id);
        let injections = tamper.join().unwrap();
        assert_eq!(injections, if scenario == "missing" { 3 } else { 1 });
        assert_eq!(job.status, JobStatus::Failed, "{scenario}: {job:?}");
        assert_eq!(job.attempts, if scenario == "missing" { 3 } else { 1 });
        let job_error = job.error.expect("job error");
        assert_eq!(job_error.details["reason"], json!("item_failed"));
        let result = match job.result.expect("job result") {
            JobResult::ExportAssets(result) => result,
            other => panic!("unexpected job result {other:?}"),
        };
        assert!(result.aborted);
        assert_eq!(result.manifest_sha256, "");
        assert_eq!(result.success_count, 2);
        assert_eq!(result.failure_count, 2);
        let failed: Vec<u32> = result
            .items
            .iter()
            .filter(|item| !item.ok)
            .map(|item| item.index)
            .collect();
        assert_eq!(failed, vec![0, 3], "{scenario}");
        for failed_index in [0u32, 3u32] {
            let item = &result.items[failed_index as usize];
            assert_eq!(item.status, ExportItemStatus::Failed);
            assert_eq!(item.output_count, 0);
            assert_eq!(item.output_bytes, 0);
            let item_error = item.error.as_ref().expect("item error");
            assert_eq!(item_error.code, ErrorCode::InvalidRequest);
            assert_eq!(
                item_error.details["reason"],
                json!("output_verification_failed")
            );
            assert_eq!(item_error.details["item_index"], json!(failed_index));
            assert_eq!(
                item_error.details["asset_id"],
                json!(asset_ids[failed_index as usize])
            );
            assert_eq!(
                item_error.details["path"],
                json!(format!("items/{failed_index:04}/frames/f00.png"))
            );
            assert_eq!(item_error.details["field"], json!(field));
        }
        for normal_index in [1usize, 2usize] {
            let item = &result.items[normal_index];
            assert!(item.ok, "{scenario}");
            assert_eq!(item.output_count, 7);
            assert!(item.output_bytes > 0);
            assert!(item.error.is_none());
        }
        let delivery = admin
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: submit.delivery_id.clone(),
                include_manifest: None,
            })
            .unwrap();
        assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
        assert_eq!(delivery.delivery.output_count, 0);
        assert_eq!(delivery.delivery.total_bytes, 0);
        assert_eq!(
            delivery.delivery.error.expect("delivery error").details["reason"],
            json!("item_failed")
        );
        assert!(!out_dir.join("delivery").exists());
        assert!(
            !out_dir
                .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
                .exists()
        );
        assert!(!derived.exists());
        {
            let db = open_db(&workspace.library);
            for failed_index in [0i64, 3i64] {
                let status: String = db
                    .query_row(
                        "SELECT status FROM export_delivery_items
                         WHERE delivery_id = ?1 AND item_index = ?2",
                        rusqlite::params![submit.delivery_id, failed_index],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(status, "failed", "{scenario}");
            }
        }
        proc.stop();
    }
}

#[test]
fn export_processor_timeout_aborts_without_publishing() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_PROCESSOR_DELAY_MS", "600"),
            ("SHIORI_TEST_EXPORT_PROCESSOR_TIMEOUT_MS", "150"),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "processor-timeout");
    let marker = out_dir.join("before.txt");
    fs::write(&marker, b"unchanged").unwrap();
    let submit = admin
        .assets_export(&export_params(&out_dir, Some("timed-out"), &asset_id), None)
        .expect("submit");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    assert_eq!(job.attempts, 1);
    let job_error = job.error.expect("job error");
    assert_eq!(job_error.code, ErrorCode::JobFailed);
    assert_eq!(job_error.details["reason"], json!("processor_timeout"));
    let result = match job.result.expect("job result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    assert!(result.aborted);
    assert_eq!(result.manifest_sha256, "");
    assert_eq!(result.success_count, 0);
    assert_eq!(result.failure_count, 1);
    let item = &result.items[0];
    assert!(!item.ok);
    assert_eq!(item.status, ExportItemStatus::Failed);
    assert_eq!(item.output_count, 0);
    assert_eq!(item.output_bytes, 0);
    let item_error = item.error.as_ref().expect("item error");
    assert_eq!(item_error.details["reason"], json!("processor_timeout"));
    assert_eq!(item_error.details["item_index"], json!(0));
    assert_eq!(item_error.details["asset_id"], json!(asset_id));
    assert_eq!(item_error.details["timeout_ms"], json!(150));
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(delivery.delivery.output_count, 0);
    assert_eq!(delivery.delivery.total_bytes, 0);
    assert_eq!(
        delivery.delivery.error.expect("delivery error").details["reason"],
        json!("processor_timeout")
    );
    assert_eq!(fs::read(&marker).unwrap(), b"unchanged");
    assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 1);
    assert!(!out_dir.join("timed-out").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    assert!(
        !workspace
            .library
            .join("derived/jobs/export")
            .join(&submit.job_id)
            .exists()
    );
    proc.stop();
}

#[test]
fn export_processor_timeout_budget_persists_across_retries() {
    // Source-file export keeps processing light; the synthetic per-item step
    // makes the timeout boundary independent of runner filesystem speed.
    for (timeout_ms, expect_success) in [(1_000u64, true), (250u64, false)] {
        let timeout_text = timeout_ms.to_string();
        let workspace = make_workspace();
        let gate_dir = workspace._tmp.path().join("export-gate");
        let gate_env = gate_dir.to_string_lossy().into_owned();
        let (mut proc, mut admin) = start_core(
            &workspace.library,
            &workspace.runtime,
            &workspace.log,
            &[
                ("SHIORI_ALLOW_TEST_FAULTS", "1"),
                ("SHIORI_TEST_EXPORT_PROCESSOR_STEP_MS", "100"),
                (
                    "SHIORI_TEST_EXPORT_PROCESSOR_TIMEOUT_MS",
                    timeout_text.as_str(),
                ),
                ("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str()),
            ],
        );
        let (asset_a, asset_c, out_dir) = prepare_pair_export(
            &workspace,
            &mut admin,
            &format!("retry-budget-{timeout_ms}"),
        );
        let marker = out_dir.join("before.txt");
        fs::write(&marker, b"original").unwrap();
        let mut params = pair_export_params(&asset_a, &asset_c, &out_dir);
        params.spec = Some(export_spec(ExportMode::SourceFiles, None));
        let submit = admin.assets_export(&params, None).expect("submit");
        let derived = workspace
            .library
            .join("derived/jobs/export")
            .join(&submit.job_id);
        let derived_thread = derived.clone();
        let gate_thread = gate_dir.clone();
        let job_thread = submit.job_id.clone();
        let remover = std::thread::spawn(move || {
            let target = derived_thread.join("outputs/items/0000/source/file-0000.png");
            wait_export_stage_ready(&gate_thread, &job_thread, 1);
            fs::remove_file(&target).expect("first attempt loses file 0");
            release_export_stage_gate(&gate_thread, &job_thread, 1);
            if expect_success {
                wait_export_stage_ready(&gate_thread, &job_thread, 2);
                release_export_stage_gate(&gate_thread, &job_thread, 2);
            }
            1usize
        });
        let job = wait_job(&mut admin, &submit.job_id);
        assert_eq!(remover.join().unwrap(), 1, "first attempt loses file 0");
        assert_eq!(job.attempts, 2, "timeout={timeout_ms}");
        let delivery = admin
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: submit.delivery_id.clone(),
                include_manifest: None,
            })
            .unwrap();
        if expect_success {
            assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
            let result = match job.result.expect("job result") {
                JobResult::ExportAssets(result) => result,
                other => panic!("unexpected job result {other:?}"),
            };
            assert!(!result.aborted);
            assert_eq!(result.success_count, 2);
            assert_eq!(result.failure_count, 0);
            assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
            assert_eq!(delivery.delivery.output_count, 2);
            assert!(out_dir.join("delivery/manifest.json").is_file());
            assert_eq!(fs::read(&marker).unwrap(), b"original");
        } else {
            assert_eq!(job.status, JobStatus::Failed, "{job:?}");
            assert_eq!(
                job.error.expect("job error").details["reason"],
                json!("processor_timeout")
            );
            let result = match job.result.expect("job result") {
                JobResult::ExportAssets(result) => result,
                other => panic!("unexpected job result {other:?}"),
            };
            assert!(result.aborted);
            assert_eq!(result.success_count, 0);
            assert_eq!(result.failure_count, 2);
            for item in &result.items {
                assert!(!item.ok, "{timeout_ms}");
                assert_eq!(
                    item.error.as_ref().expect("item error").details["reason"],
                    json!("processor_timeout")
                );
            }
            assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
            assert_eq!(delivery.delivery.output_count, 0);
            assert_eq!(
                delivery.delivery.error.expect("delivery error").details["reason"],
                json!("processor_timeout")
            );
            assert_eq!(fs::read(&marker).unwrap(), b"original");
            assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 1);
            assert!(!out_dir.join("delivery").exists());
            assert!(
                !out_dir
                    .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
                    .exists()
            );
            assert!(!derived.exists());
        }
        proc.stop();
    }
}
