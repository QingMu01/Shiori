use super::support::*;
use super::*;

#[test]
fn import_roots_validation_crud_and_idempotency() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let ro = issue_session(&mut admin, "root-ro", CapabilityTier::ReadOnly);
    let mut ro_client = ApiClient::connect_data(&runtime, &ro.token).unwrap();

    // Relative path is rejected with the contract details.
    let relative = expect_api_error(admin.call_value(
        "admin.import_root.add",
        json!({"path": "samples"}),
        None,
    ));
    assert_eq!(relative.code, ErrorCode::InvalidRequest);
    assert_eq!(
        relative.details.get("field").and_then(Value::as_str),
        Some("path")
    );
    assert_eq!(
        relative.details.get("reason").and_then(Value::as_str),
        Some("not_absolute_or_missing")
    );
    // Library and runtime directories cannot be import roots.
    let inside = expect_api_error(admin.call_value(
        "admin.import_root.add",
        json!({"path": library.to_string_lossy()}),
        None,
    ));
    assert_eq!(inside.code, ErrorCode::InvalidRequest);

    let added = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            Some("root-key"),
        )
        .expect("add root");
    assert_eq!(added.root.label.as_deref(), Some("samples"));
    assert_eq!(
        added.root.path,
        fs::canonicalize(&samples_root).unwrap().to_string_lossy()
    );
    let replay = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            Some("root-key"),
        )
        .expect("replay root add");
    assert_eq!(replay, added);
    let conflict = expect_api_error(admin.call_value(
        "admin.import_root.add",
        json!({"path": samples_root.to_string_lossy(), "label": "other"}),
        Some("root-key"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );
    let duplicate = expect_api_error(admin.admin_import_root_add(
        &AddImportRootParams {
            path: samples_root.to_string_lossy().into_owned(),
            label: None,
        },
        None,
    ));
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert_eq!(
        duplicate.details.get("reason").and_then(Value::as_str),
        Some("import_root_exists")
    );
    let listed = admin.admin_import_root_list().expect("list roots");
    assert_eq!(listed.roots.len(), 1);
    assert_eq!(listed.roots[0].root_id, added.root.root_id);

    let denied = expect_api_error(ro_client.call_value("admin.import_root.list", json!({}), None));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);

    let removed = admin
        .admin_import_root_remove(
            &shiori_api::RemoveImportRootParams {
                root_id: added.root.root_id.clone(),
            },
            Some("remove-key"),
        )
        .expect("remove root");
    assert!(removed.removed);
    assert_eq!(removed.root_id, added.root.root_id);
    let removed_replay = admin
        .admin_import_root_remove(
            &shiori_api::RemoveImportRootParams {
                root_id: added.root.root_id.clone(),
            },
            Some("remove-key"),
        )
        .expect("replay remove");
    assert_eq!(removed_replay, removed);
    let missing = expect_api_error(admin.admin_import_root_remove(
        &shiori_api::RemoveImportRootParams {
            root_id: added.root.root_id.clone(),
        },
        None,
    ));
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert!(admin.admin_import_root_list().unwrap().roots.is_empty());

    stop_core(proc);
}

// ---------------------------------------------------------------------------
// Derived pause / resume
// ---------------------------------------------------------------------------

#[test]
fn derived_pause_and_resume_gate_outbox_consumer() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = start_core(&library, &runtime, &log);

    // Wait for the seed outbox entry to be processed before pausing.
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'version_stats'",
        ) >= 1
    });
    // The initial seed outbox may have been acknowledged already; create a fresh
    // pending entry while paused.
    let paused = admin
        .admin_maintenance_pause_derived(Some("pause-key"))
        .expect("pause derived");
    assert!(paused.derived_paused);
    assert!(admin.server_info().expect("server info").derived_paused);
    let replay_pause = admin
        .admin_maintenance_pause_derived(Some("pause-key"))
        .expect("pause replay");
    assert_eq!(replay_pause, paused);
    let replaced = admin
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
            None,
        )
        .expect("replace while paused");
    let new_version = replaced.new_version_id.expect("new version");
    let output_before = {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            ),
        )
    };
    std::thread::sleep(Duration::from_millis(300));
    let (output_after_pause, pending_after_pause) = {
        let db = open_db(&library);
        (
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                    new_version
                ),
            ),
            count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ),
        )
    };
    assert_eq!(output_before, 0);
    assert_eq!(output_after_pause, 0);
    assert!(pending_after_pause >= 1);
    // Authoritative commands and queries continue while paused.
    let current = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        current.items[0].asset.as_ref().unwrap().selected_version_id,
        new_version
    );

    let resumed = admin
        .admin_maintenance_resume_derived(Some("resume-key"))
        .expect("resume derived");
    assert!(!resumed.derived_paused);
    assert!(!admin.server_info().unwrap().derived_paused);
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
    let files = derived_files(&library);
    let stats_dir = library.join("derived").join("stats");
    assert!(files.iter().any(|path| path.starts_with(&stats_dir)));

    stop_core(proc);
}

// ---------------------------------------------------------------------------
// assets.replace_content dry-run, permissions, validation and versioning
// ---------------------------------------------------------------------------

#[test]
fn replace_content_dry_run_warnings_and_permissions() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    // A symlink escaping the root and a missing source for per-source errors.
    #[cfg(unix)]
    {
        let outside = samples_root.parent().unwrap().join("outside.png");
        fs::copy(samples_root.join("d/upward_burst.png"), &outside).unwrap();
        std::os::unix::fs::symlink(&outside, samples_root.join("escape.png")).unwrap();
    }
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let ro = issue_session(&mut admin, "rc-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut admin, "rc-mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(&mut admin, "rc-fw", CapabilityTier::FullContentWrite);
    let mut ro_client = ApiClient::connect_data(&runtime, &ro.token).unwrap();
    let mut mw_client = ApiClient::connect_data(&runtime, &mw.token).unwrap();
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    let base_params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let denied_ro = expect_api_error(ro_client.assets_replace_content(&base_params, None));
    assert_eq!(denied_ro.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied_ro
            .details
            .get("required_tier")
            .and_then(Value::as_str),
        Some("full_content_write")
    );
    let denied_mw = expect_api_error(mw_client.assets_replace_content(&base_params, None));
    assert_eq!(denied_mw.code, ErrorCode::CapabilityRequired);

    // Dry-run grid replacement plans a frame sequence and writes nothing.
    let grid_params = shiori_api::ReplaceContentParams {
        frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
        dry_run: Some(true),
        upload_id: None,
        reuse_frame_structure: None,
        ..base_params.clone()
    };
    let dry = fw_client
        .assets_replace_content(&grid_params, Some("rc-dry-key"))
        .expect("dry replace");
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(dry.previous_version_id, seeded.version_id);
    assert_eq!(dry.current_version_id, seeded.version_id);
    assert!(dry.new_version_id.is_none());
    assert!(dry.version.is_none());
    let plan = dry.plan.expect("plan");
    assert_eq!(plan.asset_class, shiori_api::AssetClass::FrameSequence);
    assert_eq!(plan.technical_facts.source_width, 256);
    assert_eq!(plan.technical_facts.source_height, 128);
    assert_eq!(plan.technical_facts.transparent_pixel_count, 30402);
    assert!(plan.technical_facts.has_alpha_channel);
    assert_eq!(plan.frame_map.frames.len(), 8);
    assert_eq!(plan.frame_structure_summary.playback_frame_count, Some(7));
    assert_eq!(plan.frame_structure_summary.fps, Some(12.0));
    assert_eq!(plan.frame_structure_summary.loop_play, Some(false));
    assert_eq!(plan.sequences.len(), 1);
    assert!(
        dry.warnings
            .iter()
            .any(|warning: &ImportWarning| warning.code == "empty_slot_not_in_sequence")
    );
    {
        let db = open_db(&library);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM asset_versions"), 1);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'rc-dry-key'"
            ),
            0
        );
        assert_eq!(audit_count(&db, "assets.replace_content"), 0);
        assert!(
            !blob_path(
                &library,
                "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
            )
            .exists()
        );
        let tmp_entries = fs::read_dir(library.join("tmp")).unwrap().count();
        assert_eq!(tmp_entries, 0);
    }

    // The dry-run key was not consumed: a formal request can use it.
    let formal = fw_client
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
                ..grid_params.clone()
            },
            Some("rc-dry-key"),
        )
        .expect("formal replace with dry key");
    assert!(formal.applied);
    assert!(!formal.dry_run);
    let new_version_id = formal.new_version_id.clone().expect("new version id");
    assert_eq!(formal.current_version_id, new_version_id);
    assert_eq!(formal.previous_version_id, seeded.version_id);
    let version = formal.version.as_ref().expect("version view");
    assert_eq!(version.version_number, 2);
    assert_eq!(version.origin, shiori_api::VersionOrigin::ReplaceContent);
    assert_eq!(version.file_refs.len(), 1);
    assert_eq!(version.file_refs[0].role, shiori_api::FileRole::Primary);
    assert_eq!(version.file_refs[0].name, "upward_burst.png");
    assert_eq!(version.frame_map.mode, FrameStructureMode::Grid);
    assert_eq!(version.frame_map.frames.len(), 8);
    assert_eq!(
        version.frame_structure_summary.playback_frame_count,
        Some(7)
    );
    assert!(
        formal
            .warnings
            .iter()
            .any(|w| w.code == "empty_slot_not_in_sequence")
    );
    let replay = fw_client
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
                ..grid_params.clone()
            },
            Some("rc-dry-key"),
        )
        .expect("replay formal");
    assert_eq!(replay, formal);

    // Asset metadata stays untouched by content replacement.
    let view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(view.asset_class, shiori_api::AssetClass::FrameSequence);
    assert_eq!(view.metadata_revision, 1);
    assert_eq!(view.metadata.history.len(), 1);
    assert_eq!(view.selected_version_id, new_version_id);

    // Old version remains readable with its original single frame map.
    let old_view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: Some(seeded.version_id.clone()),
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(old_view.version.frame_map.mode, FrameStructureMode::Single);
    assert_eq!(old_view.version.version_number, 1);

    // Validation errors do not alter state or leave blobs behind.
    let stale = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            expected_version: seeded.version_id.clone(),
            upload_id: None,
            reuse_frame_structure: None,
            ..base_params.clone()
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);
    assert_eq!(
        stale.details["current"]["current_version_id"],
        json!(new_version_id)
    );
    assert_eq!(stale.details["current"]["version_number"], json!(2));

    let generic_bad = fw_client.call_value(
        "assets.replace_content",
        json!({
            "asset_id": seeded.asset_id,
            "expected_version": new_version_id,
            "root_id": root_id,
            "source": "d/upward_burst.png",
            "frame_structure": {"mode":"explicit"}
        }),
        None,
    );
    let err = expect_api_error(generic_bad);
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("missing_field")
    );

    let out_of_bounds = fw_client.call_value(
        "assets.replace_content",
        json!({
            "asset_id": seeded.asset_id,
            "expected_version": new_version_id,
            "root_id": root_id,
            "source": "d/upward_burst.png",
            "frame_structure": samples::sample_frame_structure(SampleCode::A)
        }),
        None,
    );
    let err = expect_api_error(out_of_bounds);
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
    assert_eq!(
        err.details.get("slot_index").and_then(Value::as_u64),
        Some(1)
    );

    let current_params = shiori_api::ReplaceContentParams {
        expected_version: new_version_id.clone(),
        upload_id: None,
        reuse_frame_structure: None,
        ..base_params.clone()
    };
    let missing = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            source: "a/does_not_exist.png".to_string(),
            upload_id: None,
            reuse_frame_structure: None,
            ..current_params.clone()
        },
        None,
    ));
    assert_eq!(missing.code, ErrorCode::NotFound);
    for bad_source in ["../outside.png", "/etc/passwd", "a/../../outside.png"] {
        let rejected = expect_api_error(fw_client.assets_replace_content(
            &shiori_api::ReplaceContentParams {
                source: bad_source.to_string(),
                upload_id: None,
                reuse_frame_structure: None,
                ..current_params.clone()
            },
            None,
        ));
        assert_eq!(rejected.code, ErrorCode::OutOfScope, "source {bad_source}");
        assert_eq!(
            rejected.details.get("reason").and_then(Value::as_str),
            Some("source_outside_root"),
            "source {bad_source}"
        );
    }
    #[cfg(unix)]
    {
        let escape = expect_api_error(fw_client.assets_replace_content(
            &shiori_api::ReplaceContentParams {
                source: "escape.png".to_string(),
                upload_id: None,
                reuse_frame_structure: None,
                ..current_params.clone()
            },
            None,
        ));
        assert_eq!(escape.code, ErrorCode::OutOfScope);
        assert_eq!(
            escape.details.get("reason").and_then(Value::as_str),
            Some("source_outside_root")
        );
    }
    let bad_root = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            root_id: Some(uuid::Uuid::new_v4().to_string()),
            upload_id: None,
            reuse_frame_structure: None,
            ..current_params.clone()
        },
        None,
    ));
    assert_eq!(bad_root.code, ErrorCode::NotFound);

    // Idempotency reuse with different params conflicts.
    let conflict = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            source: "b/upward_burst.png".to_string(),
            dry_run: None,
            upload_id: None,
            reuse_frame_structure: None,
            ..base_params.clone()
        },
        Some("rc-dry-key"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );

    // Trashed assets reject content replacement.
    fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    let inactive = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            expected_version: new_version_id.clone(),
            upload_id: None,
            reuse_frame_structure: None,
            ..base_params.clone()
        },
        None,
    ));
    assert_eq!(inactive.code, ErrorCode::Conflict);
    assert_eq!(
        inactive.details.get("reason").and_then(Value::as_str),
        Some("asset_not_active")
    );

    stop_core(proc);
}

// ---------------------------------------------------------------------------
// Concurrency, versions and same-blob versions
// ---------------------------------------------------------------------------

#[test]
fn concurrent_replace_conflicts_and_versions_preserve_history() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let s1 = issue_session(&mut admin, "race-1", CapabilityTier::FullContentWrite);
    let s2 = issue_session(&mut admin, "race-2", CapabilityTier::FullContentWrite);

    let params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = [s1.token.clone(), s2.token.clone()]
            .into_iter()
            .map(|token| {
                let runtime = runtime.clone();
                let params = params.clone();
                scope.spawn(move || {
                    let mut client = ApiClient::connect_data(&runtime, &token).unwrap();
                    client.assets_replace_content(&params, None)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let successes: Vec<_> = results.iter().filter(|result| result.is_ok()).collect();
    let errors: Vec<_> = results.iter().filter(|result| result.is_err()).collect();
    assert_eq!(
        successes.len(),
        1,
        "exactly one concurrent replacement must win"
    );
    assert_eq!(errors.len(), 1);
    let winner = successes[0].as_ref().unwrap().clone();
    let new_version = winner.new_version_id.clone().unwrap();
    let error = match errors[0] {
        Err(ClientError::Api(error)) => error.clone(),
        other => panic!("unexpected loser result: {other:?}"),
    };
    assert_eq!(error.code, ErrorCode::StaleVersion);
    assert_eq!(
        error.details["current"]["current_version_id"],
        json!(new_version)
    );
    assert_eq!(error.details["current"]["version_number"], json!(2));

    // Same blob again still creates a new immutable version.
    let second_replace = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                expected_version: new_version.clone(),
                upload_id: None,
                reuse_frame_structure: None,
                ..params.clone()
            },
            None,
        )
        .expect("same blob replace");
    let third_version = second_replace.new_version_id.clone().unwrap();
    assert_ne!(third_version, new_version);
    assert_eq!(second_replace.version.as_ref().unwrap().version_number, 3);
    assert_eq!(
        second_replace
            .version
            .as_ref()
            .unwrap()
            .technical_facts
            .sha256,
        winner.version.as_ref().unwrap().technical_facts.sha256
    );

    // Frame structure change (single -> grid) creates another version while
    // old versions keep their frame maps.
    let grid_replace = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                expected_version: third_version.clone(),
                frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
                upload_id: None,
                reuse_frame_structure: None,
                ..params.clone()
            },
            None,
        )
        .expect("grid replace");
    let fourth_version = grid_replace.new_version_id.clone().unwrap();
    assert_eq!(grid_replace.version.as_ref().unwrap().version_number, 4);
    assert_eq!(
        grid_replace.version.as_ref().unwrap().frame_map.mode,
        FrameStructureMode::Grid
    );
    let views = admin
        .assets_get(&AssetsGetParams {
            items: vec![
                AssetGetRequest {
                    asset_id: seeded.asset_id.clone(),
                    version_id: Some(seeded.version_id.clone()),
                },
                AssetGetRequest {
                    asset_id: seeded.asset_id.clone(),
                    version_id: Some(new_version.clone()),
                },
                AssetGetRequest {
                    asset_id: seeded.asset_id.clone(),
                    version_id: Some(fourth_version.clone()),
                },
                AssetGetRequest {
                    asset_id: uuid::Uuid::new_v4().to_string(),
                    version_id: None,
                },
            ],
            include_suggestions: None,
        })
        .expect("get versions");
    assert_eq!(views.success_count, 3);
    assert_eq!(views.failure_count, 1);
    assert_eq!(views.status, shiori_api::BatchStatus::Partial);
    assert_eq!(
        views.items[3].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let v1 = views.items[0].asset.as_ref().unwrap();
    let v2 = views.items[1].asset.as_ref().unwrap();
    let v4 = views.items[2].asset.as_ref().unwrap();
    assert_eq!(v1.version.frame_map.mode, FrameStructureMode::Single);
    assert_eq!(v2.version.frame_map.mode, FrameStructureMode::Single);
    assert_eq!(v4.version.frame_map.mode, FrameStructureMode::Grid);
    assert_eq!(v1.current_version_id, fourth_version);
    assert_eq!(v1.selected_version_id, seeded.version_id);
    assert_eq!(v4.asset_class, shiori_api::AssetClass::FrameSequence);

    // Selecting a different asset's version reports not_found.
    let other = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let wrong_version = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: Some(other.version_id),
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        wrong_version.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    // Empty and oversized batches are request-level errors.
    let empty = expect_api_error(admin.assets_get(&AssetsGetParams {
        items: vec![],
        include_suggestions: None,
    }));
    assert_eq!(empty.code, ErrorCode::InvalidRequest);
    assert_eq!(
        empty.details.get("reason").and_then(Value::as_str),
        Some("empty_batch")
    );
    let too_many = vec![
        AssetGetRequest {
            asset_id: seeded.asset_id.clone(),
            version_id: None,
        };
        101
    ];
    let large = expect_api_error(admin.assets_get(&AssetsGetParams {
        items: too_many,
        include_suggestions: None,
    }));
    assert_eq!(
        large.details.get("reason").and_then(Value::as_str),
        Some("batch_too_large")
    );
    assert_eq!(
        large.details.get("max_items").and_then(Value::as_u64),
        Some(100)
    );

    stop_core(proc);
}

// ---------------------------------------------------------------------------
// Idempotency scope, expiry and dry-run keys
// ---------------------------------------------------------------------------

#[test]
fn idempotency_scopes_expiry_and_dry_run_consumption() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let mw_a = issue_session(&mut admin, "idem-mw-a", CapabilityTier::MetadataWrite);
    let mw_b = issue_session(&mut admin, "idem-mw-b", CapabilityTier::MetadataWrite);
    let fw = issue_session(&mut admin, "idem-fw", CapabilityTier::FullContentWrite);
    let mut a_client = ApiClient::connect_data(&runtime, &mw_a.token).unwrap();
    let mut b_client = ApiClient::connect_data(&runtime, &mw_b.token).unwrap();
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    // Same key in different principals does not collide.
    let a_update = a_client.call_value(
        "assets.update_metadata",
        json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "A 标题"}}]}),
        Some("same-key"),
    ).expect("principal A update");
    assert_eq!(a_update["items"][0]["metadata_revision"], json!(2));
    let b_update = b_client.call_value(
        "assets.update_metadata",
        json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"title": "B 标题"}}]}),
        Some("same-key"),
    ).expect("principal B update with same key");
    assert_eq!(b_update["items"][0]["status"], json!("updated"));
    assert_eq!(b_update["items"][0]["metadata_revision"], json!(3));

    // Expired idempotency records are treated as a new request.
    let replace_params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let replaced = fw_client
        .assets_replace_content(&replace_params, Some("expire-key"))
        .expect("replace with key");
    let new_version = replaced.new_version_id.clone().unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE idempotency SET expires_epoch = 1 WHERE idempotency_key = 'expire-key'",
            [],
        )
        .unwrap();
    }
    let after_expiry =
        expect_api_error(fw_client.assets_replace_content(&replace_params, Some("expire-key")));
    assert_eq!(after_expiry.code, ErrorCode::StaleVersion);
    assert_eq!(
        after_expiry.details["current"]["current_version_id"],
        json!(new_version)
    );

    // Trash idempotency returns identical stored timestamps.
    let trash_params = shiori_api::LifecycleBatchParams {
        approval_id: None,
        dry_run: None,
        items: vec![shiori_api::LifecycleItemRequest {
            asset_id: seeded.asset_id.clone(),
            expected_version: None,
            placement: None,
        }],
    };
    let trashed = fw_client
        .assets_trash(&trash_params, Some("trash-idem"))
        .expect("trash");
    let trash_replay = fw_client
        .assets_trash(&trash_params, Some("trash-idem"))
        .expect("trash replay");
    assert_eq!(trash_replay, trashed);
    let restored = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            Some("restore-idem"),
        )
        .expect("restore");
    let restore_replay = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            Some("restore-idem"),
        )
        .expect("restore replay");
    assert_eq!(restore_replay, restored);

    // Metadata idempotency replay after revision advanced still returns the
    // original stored response.
    let replay_a = a_client
        .call_value(
            "assets.update_metadata",
            json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "A 标题"}}]}),
            Some("same-key"),
        )
        .expect("metadata replay");
    assert_eq!(replay_a, a_update);

    stop_core(proc);
}

// ---------------------------------------------------------------------------
// Fault injection: blob staged before transaction
// ---------------------------------------------------------------------------

#[test]
fn replace_content_generates_default_preview_while_old_version_stays_readable() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs
                 WHERE version_id = '{}' AND output_kind = 'preview'",
                seeded.version_id
            ),
        ) == 1
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    let (old_preview_id, old_preview_path): (String, PathBuf) = {
        let db = open_db(&library);
        let manifest_json: String = db
            .query_row(
                "SELECT manifest_json FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&seeded.version_id],
                |row| row.get(0),
            )
            .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_json).unwrap();
        let relative: String = db
            .query_row(
                "SELECT relative_path FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&seeded.version_id],
                |row| row.get(0),
            )
            .unwrap();
        (
            manifest["preview_id"].as_str().unwrap().to_string(),
            library.join(relative),
        )
    };
    assert!(old_preview_path.exists());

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
        .expect("replace content");
    let new_version = replaced.new_version_id.clone().expect("new version");
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs
                 WHERE version_id = '{new_version}' AND output_kind = 'preview'"
            ),
        ) == 1
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    let (new_preview_id, new_preview_path, new_content_sha): (String, PathBuf, String) = {
        let db = open_db(&library);
        let manifest_json: String = db
            .query_row(
                "SELECT manifest_json FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&new_version],
                |row| row.get(0),
            )
            .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_json).unwrap();
        let relative: String = db
            .query_row(
                "SELECT relative_path FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&new_version],
                |row| row.get(0),
            )
            .unwrap();
        let content_sha: String = db
            .query_row(
                "SELECT content_sha256 FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&new_version],
                |row| row.get(0),
            )
            .unwrap();
        (
            manifest["preview_id"].as_str().unwrap().to_string(),
            library.join(relative),
            content_sha,
        )
    };
    assert_ne!(new_preview_id, old_preview_id);
    assert!(new_preview_path.exists());
    assert!(!new_content_sha.is_empty());
    assert!(old_preview_path.exists());

    let new_manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: seeded.asset_id.clone(),
            version_id: Some(new_version.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("new preview manifest");
    assert_eq!(new_manifest.preview_id, new_preview_id);
    let new_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: new_preview_id,
            max_size: None,
        })
        .expect("new preview readable");
    assert_eq!(new_read.preview.version_id, new_version);
    let old_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: old_preview_id,
            max_size: None,
        })
        .expect("old preview still readable");
    assert_eq!(old_read.preview.version_id, seeded.version_id);
    stop_core(proc);
}
