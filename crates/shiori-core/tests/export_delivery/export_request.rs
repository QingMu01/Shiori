use super::support::*;
use super::*;

#[test]
fn export_target_validation_read_only_session_and_no_output_root_grant() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "400"),
        ],
    );
    let import_root_id = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root_id, &[SampleCode::A]);
    let (asset_id, version_id) = imported.get("A").unwrap().clone();
    let out1 = workspace.out_roots.join("target1");
    let out2 = workspace.out_roots.join("target2");
    fs::create_dir_all(&out1).unwrap();
    fs::create_dir_all(&out2).unwrap();
    let out1 = fs::canonicalize(&out1).unwrap();
    let out2 = fs::canonicalize(&out2).unwrap();
    let out1_text = out1.to_string_lossy().into_owned();
    let library_id = admin.server_info().unwrap().library_id;

    // Output-root management and session output scopes no longer exist.
    for method in [
        "admin.output_root.add",
        "admin.output_root.list",
        "admin.output_root.remove",
        "admin.output_root.grant",
        "admin.output_root.revoke",
    ] {
        let error = expect_api_error(admin.call_value(method, json!({}), None));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{method}");
        assert_eq!(error.details["field"], json!("method"), "{method}");
        assert_eq!(error.details["reason"], json!("unknown_method"), "{method}");
    }
    let mut issue_value = serde_json::to_value(IssueSessionParams {
        principal: PrincipalRef {
            kind: PrincipalKind::Ai,
            id: "scope-bad".to_string(),
            display_name: None,
        },
        adapter: "mcp".to_string(),
        client_name: None,
        tier: Some(CapabilityTier::FullContentWrite),
        scope: Some(SessionScope {
            library_id: library_id.clone(),
        }),
        ttl_seconds: Some(3600),
        quota: None,
    })
    .unwrap();
    issue_value["scope"]["output_root_ids"] = json!([]);
    let error = expect_api_error(admin.call_value("admin.session.issue", issue_value, None));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("output_root_ids"));
    assert_eq!(error.details["reason"], json!("unknown_field"));

    // Read-only sessions can export directly; no root grant or approval applies.
    let session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "readonly-export".to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: Some(SessionScope {
                library_id: library_id.clone(),
            }),
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue read-only session");
    assert_eq!(session.session.tier, CapabilityTier::ReadOnly);
    assert_eq!(
        serde_json::to_value(&session.session.scope).unwrap(),
        json!({"library_id": library_id})
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, session.token.clone()).unwrap();

    let invalid_targets = [
        ("relative/path".to_string(), "not_absolute_or_missing"),
        ("   ".to_string(), "not_absolute_or_missing"),
        (
            workspace
                .out_roots
                .join("missing-target")
                .to_string_lossy()
                .into_owned(),
            "not_absolute_or_missing",
        ),
    ];
    for (bad_target, reason) in invalid_targets {
        let error = expect_api_error(admin.assets_export(
            &export_params(Path::new(bad_target.as_str()), None, &asset_id),
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad_target}");
        assert_eq!(error.details["field"], json!("target_dir"), "{bad_target}");
        assert_eq!(error.details["reason"], json!(reason), "{bad_target}");
    }
    let empty_target =
        expect_api_error(admin.assets_export(&export_params(Path::new(""), None, &asset_id), None));
    assert_eq!(empty_target.code, ErrorCode::InvalidRequest);
    assert_eq!(empty_target.details["field"], json!("target_dir"));
    assert_eq!(empty_target.details["reason"], json!("invalid_value"));
    let missing_target = expect_api_error(admin.call_value(
        "assets.export",
        json!({"items": [{"asset_id": asset_id}]}),
        None,
    ));
    assert_eq!(missing_target.code, ErrorCode::InvalidRequest);
    assert_eq!(missing_target.details["field"], json!("target_dir"));
    assert_eq!(missing_target.details["reason"], json!("missing_field"));
    let legacy_root = expect_api_error(admin.call_value(
        "assets.export",
        json!({
            "root_id": uuid::Uuid::new_v4().to_string(),
            "target_dir": out1_text,
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(legacy_root.code, ErrorCode::InvalidRequest);
    assert_eq!(legacy_root.details["field"], json!("root_id"));
    assert_eq!(legacy_root.details["reason"], json!("unknown_field"));

    let file_path = workspace.out_roots.join("a-file");
    fs::write(&file_path, b"x").unwrap();
    let library_inside = workspace.library.join("inside-target");
    fs::create_dir_all(&library_inside).unwrap();
    let runtime_inside = workspace.runtime.join("inside-target");
    fs::create_dir_all(&runtime_inside).unwrap();
    let mut forbidden_targets = Vec::new();
    forbidden_targets.extend([
        (
            file_path.to_string_lossy().into_owned(),
            "not_directory".to_string(),
        ),
        (
            workspace.library.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
        (
            library_inside.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
        (
            workspace._tmp.path().to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
        (
            workspace.runtime.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
        (
            runtime_inside.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
    ]);
    #[cfg(unix)]
    {
        let link = workspace.out_roots.join("target-link");
        std::os::unix::fs::symlink(&out1, &link).unwrap();
        forbidden_targets.push((
            link.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ));
        forbidden_targets.push(("/".to_string(), "path_not_allowed".to_string()));
    }
    for (bad_target, reason) in forbidden_targets {
        let error = expect_api_error(admin.assets_export(
            &export_params(Path::new(bad_target.as_str()), None, &asset_id),
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad_target}");
        assert_eq!(error.details["field"], json!("target_dir"), "{bad_target}");
        assert_eq!(error.details["reason"], json!(reason), "{bad_target}");
    }

    // Relative path grammar and target parent/symlink checks.
    for bad_dir in [
        "../escape",
        "a//b",
        "/absolute",
        "trailing/",
        "bad:name",
        ".shiori-internal",
        ".SHIORI-upper",
        "CON",
        "nul.txt",
        "Aux ",
        "COM1.any",
        "Trailing.",
        "Trailing ",
    ] {
        let error = expect_api_error(
            admin.assets_export(&export_params(&out1, Some(bad_dir), &asset_id), None),
        );
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad_dir}");
        assert_eq!(error.details["field"], json!("relative_dir"), "{bad_dir}");
        assert_eq!(
            error.details["reason"],
            json!("invalid_relative_dir"),
            "{bad_dir}"
        );
    }
    let long_segment = "a".repeat(65);
    let too_many_segments = vec!["a"; 17].join("/");
    for bad_dir in [long_segment, too_many_segments] {
        let error = expect_api_error(
            admin.assets_export(&export_params(&out1, Some(&bad_dir), &asset_id), None),
        );
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("relative_dir"));
        assert_eq!(error.details["reason"], json!("invalid_relative_dir"));
    }
    let error = expect_api_error(admin.assets_export(
        &export_params(&out1, Some("missing/child"), &asset_id),
        None,
    ));
    assert_eq!(error.details["reason"], json!("parent_not_found"));
    fs::write(out1.join("file.txt"), b"x").unwrap();
    let error = expect_api_error(admin.assets_export(
        &export_params(&out1, Some("file.txt/child"), &asset_id),
        None,
    ));
    assert_eq!(error.details["reason"], json!("parent_not_directory"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&out2, out1.join("link-dir")).unwrap();
        let error = expect_api_error(admin.assets_export(
            &export_params(&out1, Some("link-dir/child"), &asset_id),
            None,
        ));
        assert_eq!(error.details["reason"], json!("symlink_not_allowed"));
    }

    // Existing targets are never overwritten.
    let existing = out1.join("existing-target");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("marker.txt"), b"keep").unwrap();
    let error = expect_api_error(admin.assets_export(
        &export_params(&out1, Some("existing-target"), &asset_id),
        None,
    ));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("target_exists"));
    assert_eq!(fs::read(existing.join("marker.txt")).unwrap(), b"keep");
    assert!(!existing.join("manifest.json").exists());
    fs::write(out1.join("existing-file"), b"keep-file").unwrap();
    let error = expect_api_error(admin.assets_export(
        &export_params(&out1, Some("existing-file"), &asset_id),
        None,
    ));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("target_exists"));
    assert_eq!(fs::read(out1.join("existing-file")).unwrap(), b"keep-file");

    // Duplicate delivery targets conflict while the target does not yet exist.
    let readonly_params = export_params(&out1, Some("readonly-export"), &asset_id);
    let submit = data
        .assets_export(&readonly_params, Some("readonly-export-1"))
        .expect("read-only session export submit");
    assert_eq!(submit.status, JobStatus::Queued);
    let expected_target = out1.join("readonly-export");
    assert_eq!(PathBuf::from(&submit.target_path), expected_target);
    assert_eq!(submit.processor.id, "shiori-export-frames");
    assert_eq!(submit.items[0].version_id, version_id);
    let submit_value = serde_json::to_value(&submit).unwrap();
    assert!(submit_value.get("root_id").is_none());
    assert!(submit_value.get("target_relative_path").is_none());
    assert_eq!(
        PathBuf::from(submit_value["target_path"].as_str().unwrap()),
        expected_target
    );
    let duplicate = expect_api_error(admin.assets_export(&readonly_params, None));
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert_eq!(duplicate.details["reason"], json!("target_exists"));
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.expect("job result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    assert!(!result.aborted);
    assert_eq!(PathBuf::from(&result.target_path), expected_target);
    assert_eq!(result.success_count, 1);
    assert!(expected_target.join("manifest.json").is_file());
    assert!(expected_target.join("items/0000/frames/f00.png").is_file());
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .expect("delivery get");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(
        PathBuf::from(&delivery.delivery.target_path),
        expected_target
    );
    let delivery_value = serde_json::to_value(&delivery.delivery).unwrap();
    assert!(delivery_value.get("root_id").is_none());
    assert!(delivery_value.get("target_relative_path").is_none());
    let deliveries = admin
        .deliveries_list(&DeliveriesListParams::default())
        .expect("deliveries list");
    assert_eq!(deliveries.deliveries.len(), 1);
    let error = expect_api_error(admin.call_value(
        "deliveries.list",
        json!({"root_id": uuid::Uuid::new_v4().to_string()}),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("root_id"));
    assert_eq!(error.details["reason"], json!("unknown_field"));
    let _ = out2;
    proc.stop();
}

#[test]
fn export_frames_source_files_manifest_limits_and_validation() {
    let workspace = make_workspace();
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let import_root_id = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root_id, &[SampleCode::A]);
    let (asset_id, version_id) = imported.get("A").unwrap().clone();
    let out1 = workspace.out_roots.join("export-out");
    fs::create_dir_all(&out1).unwrap();
    let out1 = fs::canonicalize(&out1).unwrap();
    let out1_text = out1.to_string_lossy().into_owned();
    let session = issue_session(&mut admin, "export-user", CapabilityTier::FullContentWrite);
    let mut data = ApiClient::connect_data(&workspace.runtime, session.token.clone()).unwrap();
    // Pause derived outbox consumption so unrelated background derivation does
    // not change index_generation during the export assertions.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let generation_before = admin.server_info().unwrap().index_generation;

    let params = ExportParams {
        target_dir: out1_text.clone(),
        relative_dir: None,
        spec: None,
        items: vec![ExportItemRequest {
            asset_id: asset_id.clone(),
            version_id: None,
        }],
    };
    let submit = data
        .assets_export(&params, Some("export-frames-1"))
        .expect("submit frames export");
    assert_eq!(submit.status, JobStatus::Queued);
    let expected_default = out1.join(format!("shiori-export-{}", submit.delivery_id));
    assert_eq!(PathBuf::from(&submit.target_path), expected_default);
    assert_eq!(submit.processor.id, "shiori-export-frames");
    assert_eq!(submit.processor.version, "1");
    assert_eq!(submit.items.len(), 1);
    assert_eq!(submit.items[0].asset_id, asset_id);
    assert_eq!(submit.items[0].version_id, version_id);
    assert_eq!(submit.items[0].asset_class, AssetClass::FrameSequence);
    assert_eq!(submit.items[0].output_count, 7);
    assert_eq!(submit.items[0].output_bytes, None);
    let submit_value = serde_json::to_value(&submit).unwrap();
    assert!(submit_value.get("root_id").is_none());
    assert!(submit_value.get("target_relative_path").is_none());
    assert_eq!(
        admin.server_info().unwrap().index_generation,
        generation_before
    );

    // Idempotent replay returns the same job and delivery.
    let replayed = data
        .assets_export(&params, Some("export-frames-1"))
        .expect("replay export");
    assert_eq!(replayed.job_id, submit.job_id);
    assert_eq!(replayed.delivery_id, submit.delivery_id);
    let mut other_params = params.clone();
    other_params.relative_dir = Some("different-dir".to_string());
    let error = expect_api_error(data.assets_export(&other_params, Some("export-frames-1")));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );

    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(job.kind, JobKind::ExportAssets);
    let result = match job.result.expect("result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(!result.aborted);
    assert_eq!(result.delivery_id, submit.delivery_id);
    assert_eq!(PathBuf::from(&result.target_path), expected_default);
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 0);
    assert_eq!(result.items.len(), 1);
    assert!(result.items[0].ok);
    assert_eq!(result.items[0].output_count, 7);
    assert!(result.items[0].output_bytes > 0);
    assert!(result.manifest_sha256.len() == 64);
    assert!(result.manifest_size_bytes > 0);
    assert_eq!(
        admin.server_info().unwrap().index_generation,
        generation_before
    );

    assert_export_delivery_and_manifest(&mut data, &submit, &result, &asset_id, &version_id);

    run_scope_all_export(
        &mut data,
        &mut admin,
        &out1,
        &out1_text,
        &asset_id,
        &version_id,
    );
    run_subset_export(&mut data, &mut admin, &out1_text, &asset_id);
    run_source_files_export(
        &mut data, &mut admin, &workspace, &out1, &out1_text, &asset_id,
    );
    run_target_validation_errors(&mut data, &out1, &out1_text, &asset_id);
    run_spec_validation_errors(&mut data, &out1_text, &asset_id);

    // Trashed assets are rejected per item.
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash asset");
    let error = expect_api_error(data.assets_export(&params, None));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("asset_not_active"));
    assert_eq!(error.details["item_index"], json!(0));
    assert_eq!(error.details["asset_id"], json!(asset_id));

    assert_export_audit_and_events(&mut admin, &submit, &result, expected_default);

    proc.stop();
}

fn assert_export_delivery_and_manifest(
    data: &mut ApiClient,
    submit: &ExportSubmitResult,
    result: &ExportJobResult,
    asset_id: &str,
    version_id: &str,
) {
    let expected_default = PathBuf::from(&submit.target_path);
    let delivery = data
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("delivery get");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(delivery.delivery.job_id, submit.job_id);
    assert_eq!(
        PathBuf::from(&delivery.delivery.target_path),
        expected_default
    );
    assert_eq!(delivery.delivery.item_count, 1);
    assert_eq!(delivery.delivery.output_count, 7);
    assert_eq!(delivery.delivery.total_bytes, result.items[0].output_bytes);
    assert_eq!(
        delivery.delivery.manifest_schema.as_deref(),
        Some("shiori-export-manifest-v1")
    );
    assert_eq!(
        delivery.delivery.manifest_sha256.as_deref(),
        Some(result.manifest_sha256.as_str())
    );
    assert_eq!(
        delivery.delivery.manifest_size_bytes,
        Some(result.manifest_size_bytes)
    );
    let delivery_value = serde_json::to_value(&delivery.delivery).unwrap();
    assert!(delivery_value.get("root_id").is_none());
    assert!(delivery_value.get("target_relative_path").is_none());
    let manifest_json = delivery.manifest_json.clone().expect("manifest_json");
    assert!(!manifest_json.contains('\n'));
    assert!(manifest_json.starts_with("{\"items\":["));
    assert_eq!(sha256_hex(manifest_json.as_bytes()), result.manifest_sha256);
    assert_eq!(manifest_json.len() as u64, result.manifest_size_bytes);
    let manifest: Value = serde_json::from_str(&manifest_json).unwrap();
    assert_eq!(manifest["schema"], json!("shiori-export-manifest-v1"));
    let item = &manifest["items"][0];
    assert_eq!(item["index"], json!(0));
    assert_eq!(item["source"]["asset_id"], json!(asset_id));
    assert_eq!(item["source"]["version_id"], json!(version_id));
    assert_eq!(item["source"]["version_number"], json!(1));
    assert_eq!(item["source"]["asset_class"], json!("frame_sequence"));
    assert_eq!(item["source"]["default_sequence"], json!("default"));
    assert_eq!(item["source_files"].as_array().unwrap().len(), 1);
    assert_eq!(item["source_files"][0]["role"], json!("primary"));
    assert_eq!(item["source_files"][0]["name"], json!("upward_burst.png"));
    assert_eq!(
        item["source_files"][0]["blob_sha256"],
        json!("04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d")
    );
    assert_eq!(item["frame_map"]["mode"], json!("grid"));
    assert_eq!(item["frame_map"]["grid"]["columns"], json!(4));
    assert_eq!(item["frame_map"]["grid"]["rows"], json!(2));
    let manifest_frames = item["frame_map"]["frames"].as_array().unwrap();
    assert_eq!(manifest_frames.len(), 8);
    for (index, frame) in manifest_frames.iter().enumerate() {
        assert_eq!(frame["key"], json!(format!("f{index:02}")));
        assert_eq!(frame["index"], json!(index));
        assert_eq!(frame["source_file"], json!("primary"));
        assert_eq!(frame["display_size"], json!({"width": 64, "height": 64}));
        assert_eq!(frame["pixel_sha256"], json!(SAMPLE_PIXEL_HASHES[index]));
        let fingerprint = frame["fingerprint"].as_str().unwrap();
        assert!(fingerprint.starts_with("fp1_"));
        assert_eq!(fingerprint.len(), 68);
    }
    assert_eq!(manifest_frames[7]["empty"], json!(true));
    let sequences = item["sequences"].as_array().unwrap();
    assert_eq!(sequences.len(), 1);
    assert_eq!(sequences[0]["name"], json!("default"));
    assert_eq!(
        sequences[0]["frames"],
        json!(["f00", "f01", "f02", "f03", "f04", "f05", "f06"])
    );
    assert_eq!(sequences[0]["fps"].as_f64(), Some(12.0));
    assert_eq!(sequences[0]["loop"], json!(false));
    assert!(manifest_json.contains("\"fps\":12,"));
    assert!(!manifest_json.contains("\"fps\":12.0"));
    let playback = sequences[0]["playback"].as_array().unwrap();
    assert_eq!(playback.len(), 7);
    assert_eq!(playback[0]["position"], json!(0));
    assert_eq!(playback[0]["frame_key"], json!("f00"));
    assert_eq!(playback[0]["frame_index"], json!(0));
    assert_eq!(playback[0]["time_ms"].as_f64(), Some(0.0));
    assert_eq!(playback[1]["time_ms"].as_f64(), Some(83.33333333333333));
    assert_eq!(playback[1]["duration_ms"].as_f64(), Some(83.33333333333333));
    assert_eq!(item["processor"]["id"], json!("shiori-export-frames"));
    assert_eq!(item["processor"]["version"], json!("1"));
    assert_eq!(
        item["processor"]["params"],
        json!({
            "format": "png",
            "mode": "frames",
            "selection": { "scope": "sequence", "sequence": "default" }
        })
    );
    let outputs = item["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 7);
    for (position, output) in outputs.iter().enumerate() {
        assert_eq!(output["index"], json!(position));
        assert_eq!(
            output["path"],
            json!(format!("items/0000/frames/f{position:02}.png"))
        );
        assert_eq!(output["mime"], json!("image/png"));
        assert_eq!(output["frame_key"], json!(format!("f{position:02}")));
        assert_eq!(output["sequence"], json!("default"));
        assert_eq!(output["position"], json!(position));
        assert_eq!(output["source_file"], json!({"role": "primary"}));
    }

    let target = PathBuf::from(&submit.target_path);
    let manifest_bytes = fs::read(target.join("manifest.json")).unwrap();
    assert_eq!(String::from_utf8(manifest_bytes).unwrap(), manifest_json);
    assert_eq!(sha256_hex(&manifest_json), result.manifest_sha256);
    for output in outputs {
        let path = target.join(output["path"].as_str().unwrap());
        let bytes = fs::read(&path).expect("output file exists");
        assert_eq!(bytes.len() as u64, output["size_bytes"].as_u64().unwrap());
        assert_eq!(sha256_hex(&bytes), output["sha256"].as_str().unwrap());
        shiori_core::export::manifest::verify_png_no_ancillary(&bytes)
            .expect("no ancillary chunks");
        let decoded = decode_png_bytes(&bytes).expect("decode png");
        assert_eq!(decoded.width, 64);
        assert_eq!(decoded.height, 64);
        let frame_key = output["frame_key"].as_str().unwrap();
        let frame = manifest_frames
            .iter()
            .find(|frame| frame["key"] == json!(frame_key))
            .unwrap();
        assert_eq!(
            sha256_hex(&decoded.rgba),
            frame["pixel_sha256"].as_str().unwrap()
        );
    }
}

fn run_scope_all_export(
    data: &mut ApiClient,
    admin: &mut ApiClient,
    out1: &Path,
    out1_text: &str,
    asset_id: &str,
    version_id: &str,
) {
    // Scope all outputs include the empty f07 slot as a transparent PNG.
    let all_submit = data
        .assets_export(
            &ExportParams {
                target_dir: out1_text.to_owned(),
                relative_dir: Some("all-frames".to_string()),
                spec: Some(export_spec(
                    ExportMode::Frames,
                    Some(ExportSelection {
                        scope: Some(ExportSelectionScope::All),
                        sequence: None,
                        frame_keys: None,
                    }),
                )),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.to_owned(),
                    version_id: Some(version_id.to_owned()),
                }],
            },
            None,
        )
        .expect("scope all submit");
    assert_eq!(all_submit.items[0].output_count, 8);
    let all_job = wait_job(admin, &all_submit.job_id);
    assert_eq!(all_job.status, JobStatus::Succeeded, "{all_job:?}");
    let all_manifest = data
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: all_submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap()
        .manifest_json
        .unwrap();
    let all_manifest: Value = serde_json::from_str(&all_manifest).unwrap();
    let all_outputs = all_manifest["items"][0]["outputs"].as_array().unwrap();
    assert_eq!(all_outputs.len(), 8);
    assert_eq!(all_outputs[7]["frame_key"], json!("f07"));
    assert!(all_outputs[7].get("sequence").is_none());
    assert!(all_outputs[7].get("position").is_none());
    let empty_bytes = fs::read(
        out1.join("all-frames")
            .join(all_outputs[7]["path"].as_str().unwrap()),
    )
    .unwrap();
    let empty_decoded = decode_png_bytes(&empty_bytes).unwrap();
    assert!(empty_decoded.rgba.iter().all(|byte| *byte == 0));
    assert_eq!(sha256_hex(&empty_decoded.rgba), SAMPLE_PIXEL_HASHES[7]);
}

fn run_subset_export(data: &mut ApiClient, admin: &mut ApiClient, out1_text: &str, asset_id: &str) {
    // Explicit frame selection uses request order and requested paths.
    let subset = data
        .assets_export(
            &ExportParams {
                target_dir: out1_text.to_owned(),
                relative_dir: Some("subset".to_string()),
                spec: Some(export_spec(
                    ExportMode::Frames,
                    Some(ExportSelection {
                        scope: Some(ExportSelectionScope::Frames),
                        sequence: None,
                        frame_keys: Some(vec!["f02".to_string(), "f00".to_string()]),
                    }),
                )),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.to_owned(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("subset submit");
    assert_eq!(subset.items[0].output_count, 2);
    let subset_job = wait_job(admin, &subset.job_id);
    assert_eq!(subset_job.status, JobStatus::Succeeded, "{subset_job:?}");
    let subset_manifest: Value = serde_json::from_str(
        &data
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: subset.delivery_id.clone(),
                include_manifest: Some(true),
            })
            .unwrap()
            .manifest_json
            .unwrap(),
    )
    .unwrap();
    let subset_outputs = subset_manifest["items"][0]["outputs"].as_array().unwrap();
    assert_eq!(
        subset_outputs[0]["path"],
        json!("items/0000/frames/f00.png")
    );
    assert_eq!(subset_outputs[0]["frame_key"], json!("f02"));
    assert_eq!(
        subset_outputs[1]["path"],
        json!("items/0000/frames/f01.png")
    );
    assert_eq!(subset_outputs[1]["frame_key"], json!("f00"));
    assert!(subset_outputs[0].get("sequence").is_none());
    let subset_frame = find_manifest_output(&subset_manifest, "f02");
    assert_eq!(
        subset_manifest["items"][0]["outputs"].as_array().unwrap()[0]["sha256"],
        subset_frame["sha256"]
    );
}

fn run_source_files_export(
    data: &mut ApiClient,
    admin: &mut ApiClient,
    workspace: &Workspace,
    out1: &Path,
    out1_text: &str,
    asset_id: &str,
) {
    // Source files copy original blob bytes exactly.
    let source_bytes = fs::read(workspace.samples_root.join("a/upward_burst.png")).unwrap();
    let source_submit = data
        .assets_export(
            &ExportParams {
                target_dir: out1_text.to_owned(),
                relative_dir: Some("source-copy".to_string()),
                spec: Some(export_spec(ExportMode::SourceFiles, None)),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.to_owned(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("source_files submit");
    assert_eq!(source_submit.items[0].output_count, 1);
    assert_eq!(
        source_submit.items[0].output_bytes,
        Some(source_bytes.len() as u64)
    );
    let source_job = wait_job(admin, &source_submit.job_id);
    assert_eq!(source_job.status, JobStatus::Succeeded, "{source_job:?}");
    let source_manifest: Value = serde_json::from_str(
        &data
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: source_submit.delivery_id.clone(),
                include_manifest: Some(true),
            })
            .unwrap()
            .manifest_json
            .unwrap(),
    )
    .unwrap();
    let source_output = &source_manifest["items"][0]["outputs"][0];
    assert_eq!(
        source_output["path"],
        json!("items/0000/source/file-0000.png")
    );
    assert_eq!(source_output["sha256"], json!(sha256_hex(&source_bytes)));
    assert_eq!(source_output["source_file"], json!({"role": "primary"}));
    assert!(source_output.get("frame_key").is_none());
    assert_eq!(
        source_manifest["items"][0]["processor"]["params"],
        json!({"format": "png", "mode": "source_files"})
    );
    assert_eq!(
        source_manifest["items"][0]["frame_map"]["frames"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
    let copied = fs::read(
        out1.join("source-copy")
            .join(source_output["path"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(copied, source_bytes);
}

fn run_target_validation_errors(
    data: &mut ApiClient,
    out1: &Path,
    out1_text: &str,
    asset_id: &str,
) {
    // Target collision is rejected without creating another job or delivery.
    let error = expect_api_error(data.assets_export(
        &ExportParams {
            target_dir: out1_text.to_owned(),
            relative_dir: Some("source-copy".to_string()),
            spec: Some(export_spec(ExportMode::SourceFiles, None)),
            items: vec![ExportItemRequest {
                asset_id: asset_id.to_owned(),
                version_id: None,
            }],
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("target_exists"));
    fs::create_dir_all(out1.join("manual-dir")).unwrap();
    let error = expect_api_error(data.assets_export(
        &ExportParams {
            target_dir: out1_text.to_owned(),
            relative_dir: Some("manual-dir".to_string()),
            spec: None,
            items: vec![ExportItemRequest {
                asset_id: asset_id.to_owned(),
                version_id: None,
            }],
        },
        None,
    ));
    assert_eq!(error.details["reason"], json!("target_exists"));

    // Path grammar and safety validation.
    for bad_dir in [
        "../escape",
        "a//b",
        "/absolute",
        "trailing/",
        "bad:name",
        ".shiori-internal",
        ".SHIORI-upper",
        "CON",
        "nul.txt",
        "Aux ",
        "COM1.any",
        "Trailing.",
        "Trailing ",
    ] {
        let error = expect_api_error(data.assets_export(
            &ExportParams {
                target_dir: out1_text.to_owned(),
                relative_dir: Some(bad_dir.to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.to_owned(),
                    version_id: None,
                }],
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad_dir}");
        assert_eq!(error.details["field"], json!("relative_dir"), "{bad_dir}");
        assert_eq!(
            error.details["reason"],
            json!("invalid_relative_dir"),
            "{bad_dir}"
        );
    }
    let long_segment = "a".repeat(65);
    let too_many_segments = vec!["a"; 17].join("/");
    for bad_dir in [long_segment, too_many_segments] {
        let error = expect_api_error(data.assets_export(
            &ExportParams {
                target_dir: out1_text.to_owned(),
                relative_dir: Some(bad_dir.clone()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.to_owned(),
                    version_id: None,
                }],
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("relative_dir"));
        assert_eq!(error.details["reason"], json!("invalid_relative_dir"));
    }
    let error = expect_api_error(data.assets_export(
        &ExportParams {
            target_dir: out1_text.to_owned(),
            relative_dir: Some("missing/child".to_string()),
            spec: None,
            items: vec![ExportItemRequest {
                asset_id: asset_id.to_owned(),
                version_id: None,
            }],
        },
        None,
    ));
    assert_eq!(error.details["reason"], json!("parent_not_found"));
    fs::write(out1.join("file.txt"), b"x").unwrap();
    let error = expect_api_error(data.assets_export(
        &ExportParams {
            target_dir: out1_text.to_owned(),
            relative_dir: Some("file.txt/child".to_string()),
            spec: None,
            items: vec![ExportItemRequest {
                asset_id: asset_id.to_owned(),
                version_id: None,
            }],
        },
        None,
    ));
    assert_eq!(error.details["reason"], json!("parent_not_directory"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(out1, out1.join("link-dir")).unwrap();
        let error = expect_api_error(data.assets_export(
            &ExportParams {
                target_dir: out1_text.to_owned(),
                relative_dir: Some("link-dir/child".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.to_owned(),
                    version_id: None,
                }],
            },
            None,
        ));
        assert_eq!(error.details["reason"], json!("symlink_not_allowed"));
    }
}

fn run_spec_validation_errors(data: &mut ApiClient, out1_text: &str, asset_id: &str) {
    // Spec and selection validation.
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.to_owned(),
            "spec": {"format": "jpeg"},
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(error.details["field"], json!("spec.format"));
    assert_eq!(error.details["reason"], json!("unsupported_format"));
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.to_owned(),
            "spec": {"mode": "video"},
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(error.details["field"], json!("spec.mode"));
    assert_eq!(error.details["reason"], json!("invalid_value"));
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.to_owned(),
            "spec": {"mode": "source_files", "selection": {}},
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(error.details["field"], json!("spec.selection"));
    assert_eq!(error.details["reason"], json!("not_allowed_for_mode"));
    for (selection, reason, field) in [
        (
            json!({"scope": "frames", "frame_keys": []}),
            "empty_frame_keys",
            "spec.selection.frame_keys",
        ),
        (
            json!({"scope": "frames", "frame_keys": ["f00", "f00"]}),
            "duplicate_frame_key",
            "spec.selection.frame_keys",
        ),
        (
            json!({"scope": "frames", "frame_keys": ["nope"]}),
            "unknown_frame_key",
            "spec.selection.frame_keys",
        ),
        (
            json!({"scope": "frames", "frame_keys": ["f00"], "sequence": "default"}),
            "field_not_allowed",
            "spec.selection.sequence",
        ),
        (
            json!({"scope": "all", "sequence": "default"}),
            "field_not_allowed",
            "spec.selection.sequence",
        ),
        (
            json!({"scope": "sequence", "sequence": "missing"}),
            "sequence_not_found",
            "",
        ),
    ] {
        let error = expect_api_error(data.call_value(
            "assets.export",
            json!({
                "target_dir": out1_text.to_owned(),
                "spec": {"mode": "frames", "selection": selection},
                "items": [{"asset_id": asset_id}]
            }),
            None,
        ));
        if reason == "sequence_not_found" {
            assert_eq!(error.code, ErrorCode::NotFound);
            assert_eq!(error.details["reason"], json!(reason));
        } else {
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{selection}");
            assert_eq!(error.details["reason"], json!(reason), "{selection}");
            assert_eq!(error.details["field"], json!(field), "{selection}");
        }
    }
    let too_many_frames: Vec<String> = (0..=shiori_api::MAX_EXPORT_FRAMES_PER_ITEM)
        .map(|_| "f00".to_string())
        .collect();
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.to_owned(),
            "spec": {
                "mode": "frames",
                "selection": {"scope": "frames", "frame_keys": too_many_frames}
            },
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("spec.selection.frame_keys"));
    assert_eq!(error.details["reason"], json!("item_frame_limit_exceeded"));
    assert_eq!(
        error.details["max_frames"],
        json!(shiori_api::MAX_EXPORT_FRAMES_PER_ITEM)
    );
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.to_owned(),
            "items": [{"asset_id": "018f4c2a-0000-7000-8000-000000000099"}]
        }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details["item_index"], json!(0));
}

fn assert_export_audit_and_events(
    admin: &mut ApiClient,
    submit: &ExportSubmitResult,
    result: &ExportJobResult,
    expected_default: PathBuf,
) {
    // Audit and events for exported deliveries.
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.export.publish".to_string()),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(audit.events.len(), 4);
    assert!(
        audit
            .events
            .iter()
            .all(|event| event.result == AuditOutcome::Ok)
    );
    let export_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.export".to_string()),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert!(!export_audit.events.is_empty());
    let delivery_resource = format!("delivery:{}", submit.delivery_id);
    let export_audit_event = export_audit
        .events
        .iter()
        .find(|event| event.resource.as_deref() == Some(delivery_resource.as_str()))
        .expect("submit audit event");
    assert_eq!(
        PathBuf::from(export_audit_event.detail["target_path"].as_str().unwrap()),
        expected_default
    );
    assert!(export_audit_event.detail.get("root_id").is_none());
    assert!(
        export_audit_event
            .detail
            .get("target_relative_path")
            .is_none()
    );
    let publish_audit_event = audit
        .events
        .iter()
        .find(|event| event.detail["delivery_id"] == json!(submit.delivery_id))
        .expect("publish audit event");
    assert_eq!(
        PathBuf::from(publish_audit_event.detail["target_path"].as_str().unwrap()),
        expected_default
    );
    assert!(publish_audit_event.detail.get("root_id").is_none());
    assert!(
        publish_audit_event
            .detail
            .get("target_relative_path")
            .is_none()
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .unwrap()
        .events;
    let delivered_event = events
        .iter()
        .find(|event| {
            event.event_type == "export.delivered"
                && event.data["delivery_id"] == json!(submit.delivery_id)
        })
        .expect("export.delivered event");
    assert_eq!(
        delivered_event.data["manifest_sha256"],
        json!(result.manifest_sha256)
    );
    assert_eq!(delivered_event.data["actor"]["adapter"], json!("mcp"));
    assert_eq!(
        delivered_event.data["actor"]["principal_id"],
        json!("export-user")
    );
    assert!(delivered_event.data.get("token").is_none());
    assert_eq!(delivered_event.data["output_count"], json!(7));
    assert_eq!(
        PathBuf::from(delivered_event.data["target_path"].as_str().unwrap()),
        expected_default
    );
    assert!(delivered_event.data.get("root_id").is_none());
    assert!(delivered_event.data.get("target_relative_path").is_none());
}
