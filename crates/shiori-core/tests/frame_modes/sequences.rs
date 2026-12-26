use super::support::*;
use super::*;

#[test]
fn multiple_named_sequences_and_same_sequence_filters() {
    let workspace = make_workspace();
    samples::write_sample_tree(&workspace.root).expect("write samples");
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(samples::grid_spec()),
        empty_keys: Some(vec![samples::ATLAS_EMPTY_KEY.to_string()]),
        frames: None,
        sequences: Some(vec![
            SequenceSpec {
                name: "default".to_string(),
                frames: (0..=6).map(|index| format!("f{index:02}")).collect(),
                fps: Some(24.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
            SequenceSpec {
                name: "dense".to_string(),
                frames: (0..=7).map(|index| format!("f{index:02}")).collect(),
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
        ]),
    };
    let item = ImportManifestItem {
        source: "a/upward_burst.png".to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("多序列测试".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(spec),
        placement: None,
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("multi sequence plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();

    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(asset.version.sequences.len(), 2);
    assert_eq!(asset.version.default_sequence.as_deref(), Some("default"));
    assert_eq!(asset.version.sequences[0].name, "default");
    assert_eq!(asset.version.sequences[0].fps, Some(24.0));
    assert_eq!(asset.version.sequences[1].name, "dense");
    assert_eq!(asset.version.sequences[1].fps, Some(12.0));
    let summary = &asset.version.frame_structure_summary;
    assert_eq!(summary.playback_frame_count, Some(7));
    assert_eq!(summary.fps, Some(24.0));
    assert_eq!(summary.loop_play, Some(false));
    assert_eq!(summary.total_duration_ms, Some(7.0 * 1000.0 / 24.0));
    assert_eq!(summary.default_sequence.as_deref(), Some("default"));

    let search = |admin: &mut ApiClient, filters: SearchFilters| {
        admin
            .assets_search(&SearchParams {
                query: None,
                filters,
                limit: None,
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("search")
    };
    // No single sequence has 7 frames at 12 FPS.
    let excluded = search(
        &mut admin,
        SearchFilters {
            playback_frame_count: Some(7),
            fps: Some(12.0),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
    );
    assert!(excluded.items.iter().all(|card| card.asset_id != asset_id));
    let combined = search(
        &mut admin,
        SearchFilters {
            playback_frame_count: Some(7),
            fps: Some(24.0),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
    );
    assert_eq!(combined.items.len(), 1);
    assert_eq!(combined.items[0].asset_id, asset_id);
    assert_eq!(
        combined.items[0].matched_sequence.as_deref(),
        Some("default")
    );
    assert_eq!(combined.items[0].facts.frame_durations_ms, None);
    assert_eq!(
        combined.items[0].facts.total_duration_ms,
        Some(7.0 * 1000.0 / 24.0)
    );
    let matched_dense = search(
        &mut admin,
        SearchFilters {
            playback_frame_count: Some(8),
            fps: Some(12.0),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
    );
    assert_eq!(matched_dense.items.len(), 1);
    assert_eq!(
        matched_dense.items[0].matched_sequence.as_deref(),
        Some("dense")
    );

    proc.stop();
}

#[test]
fn frame_durations_timing_fingerprint_and_replace_content() {
    let workspace = make_workspace();
    samples::write_sample_tree(&workspace.root).expect("write samples");
    let seq0_rgba = pattern_rgba(8, 8, 21);
    let seq1_rgba = pattern_rgba(8, 8, 22);
    write_png(&workspace.root, "seq/0.png", 8, 8, &seq0_rgba);
    write_png(&workspace.root, "seq/1.png", 8, 8, &seq1_rgba);
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    // Durations-only sequence: time_ms, summary and fingerprint.
    let spec = frame_structure(
        FrameStructureMode::Grid,
        None,
        Some(vec![sequence_spec(
            "timed",
            &["f00", "f01", "f02"],
            None,
            Some(vec![100, 250, 400]),
            true,
        )]),
    );
    let mut grid_spec = spec;
    grid_spec.grid = Some(samples::grid_spec());
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![manifest_item("a/upward_burst.png", None, grid_spec)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("timed plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(draft.sequences[0].fps, None);
    assert_eq!(
        draft.sequences[0].frame_durations_ms,
        Some(vec![100, 250, 400])
    );
    assert_eq!(draft.frame_structure_summary.fps, None);
    assert_eq!(
        draft.frame_structure_summary.frame_durations_ms,
        Some(vec![100, 250, 400])
    );
    assert_eq!(draft.frame_structure_summary.total_duration_ms, Some(750.0));
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit timed")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let timed_asset_id = result.items[0].asset_id.clone().unwrap();
    let timed_version_id = result.items[0].version_id.clone().unwrap();
    let timed_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: timed_asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get timed")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(
        timed_asset
            .version
            .frame_structure_summary
            .total_duration_ms,
        Some(750.0)
    );
    assert_eq!(
        timed_asset
            .version
            .frame_structure_summary
            .frame_durations_ms,
        Some(vec![100, 250, 400])
    );

    let filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: timed_asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("timed filmstrip");
    assert_eq!(filmstrip.sequence.as_deref(), Some("timed"));
    assert_eq!(filmstrip.frames.len(), 3);
    assert_eq!(filmstrip.frames[0].time_ms, Some(0.0));
    assert_eq!(filmstrip.frames[1].time_ms, Some(100.0));
    assert_eq!(filmstrip.frames[2].time_ms, Some(350.0));
    let blob_sha = &timed_asset.version.technical_facts.sha256;
    let fingerprint_text = format!(
        "shiori-frame-fingerprint-v1\n{blob_sha}\n{timed_version_id}\nf01\nx=64;y=0;width=64;height=64\ntimed\nf00,f01,f02\nms=100,250,400\ntrue"
    );
    let expected_fingerprint = format!(
        "fp1_{}",
        shiori_core::process::auth::sha256_hex(fingerprint_text.as_bytes())
    );
    assert_eq!(filmstrip.frames[1].fingerprint, expected_fingerprint);

    // Replace content with files mode, explicit duration sequence and dry_run.
    let base_item = manifest_item(
        "seq/0.png",
        None,
        frame_structure(FrameStructureMode::Single, None, None),
    );
    let base_plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![base_item],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("base plan");
    let base_job = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: base_plan.draft_id,
            },
            None,
        )
        .expect("base commit")
        .job_id;
    let base_job = wait_job(&mut admin, &base_job);
    let JobResult::ImportCommit(base_result) = base_job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let base_asset_id = base_result.items[0].asset_id.clone().unwrap();
    let base_version_id = base_result.items[0].version_id.clone().unwrap();

    let mut k0 = frame_spec("k0", None);
    k0.source_file = Some(FileRole::Primary);
    let mut k1 = frame_spec("k1", None);
    k1.source_file = Some(FileRole::Attachment);
    let replace_structure = frame_structure(
        FrameStructureMode::Files,
        Some(vec![k0, k1]),
        Some(vec![sequence_spec(
            "default",
            &["k0", "k1"],
            None,
            Some(vec![100, 200]),
            false,
        )]),
    );
    let replace_params = ReplaceContentParams {
        asset_id: base_asset_id.clone(),
        expected_version: base_version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "seq/0.png".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Attachment,
            source: "seq/1.png".to_string(),
            name: Some("second.png".to_string()),
        }]),
        frame_structure: Some(replace_structure.clone()),
        dry_run: Some(true),
        upload_id: None,
        reuse_frame_structure: None,
    };
    let dry = admin
        .assets_replace_content(&replace_params, None)
        .expect("replace dry run");
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(dry.current_version_id, base_version_id);
    let plan_version = dry.plan.as_ref().expect("dry run plan");
    assert_eq!(plan_version.file_refs.len(), 2);
    assert_eq!(plan_version.file_refs[1].role, FileRole::Attachment);
    assert_eq!(plan_version.file_refs[1].name, "second.png");
    assert_eq!(plan_version.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(
        plan_version.frame_structure_summary.total_duration_ms,
        Some(300.0)
    );

    let mut apply_params = replace_params;
    apply_params.dry_run = Some(false);
    let applied = admin
        .assets_replace_content(&apply_params, Some("replace-files-mode"))
        .expect("replace apply");
    assert!(applied.applied);
    assert_eq!(applied.previous_version_id, base_version_id);
    let new_version_id = applied.new_version_id.clone().unwrap();
    let version = applied.version.as_ref().expect("version");
    assert_eq!(version.version_number, 2);
    assert_eq!(version.file_refs.len(), 2);
    assert_eq!(version.file_refs[1].role, FileRole::Attachment);
    assert_eq!(version.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(
        version.sequences[0].frame_durations_ms,
        Some(vec![100, 200])
    );
    assert!(
        version
            .file_refs
            .iter()
            .all(|file_ref| file_ref.technical_facts.is_some())
    );

    let attachment_bytes = fs::read(workspace.root.join("seq/1.png")).unwrap();
    let content = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            asset_id: base_asset_id.clone(),
            version_id: Some(new_version_id.clone()),
            file_role: Some(FileRole::Attachment),
            offset: None,
            max_bytes: None,
        })
        .expect("content new attachment");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&content.data_base64)
            .unwrap(),
        attachment_bytes
    );
    let preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: base_asset_id.clone(),
            version_id: Some(new_version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("new version filmstrip");
    assert_eq!(preview.frames.len(), 2);
    assert_eq!(
        preview.frames[0].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq0_rgba)
    );
    assert_eq!(
        preview.frames[1].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq1_rgba)
    );
    // Old version remains readable.
    let old_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: base_asset_id.clone(),
                version_id: Some(base_version_id),
            }],
            include_suggestions: None,
        })
        .expect("old version get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(old_asset.version.version_number, 1);
    assert_eq!(old_asset.version.frame_map.mode, FrameStructureMode::Single);

    let invalid_files = expect_api_error(admin.assets_replace_content(
        &ReplaceContentParams {
            asset_id: base_asset_id,
            expected_version: new_version_id,
            root_id: Some(root_id),
            source: "seq/0.png".to_string(),
            files: Some(vec![FileSpec {
                role: FileRole::Primary,
                source: "seq/1.png".to_string(),
                name: None,
            }]),
            frame_structure: Some(replace_structure),
            dry_run: Some(true),
            upload_id: None,
            reuse_frame_structure: None,
        },
        None,
    ));
    assert_eq!(invalid_files.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_files.details["reason"], json!("invalid_file_role"));

    proc.stop();
}

#[test]
fn hold_duplicate_empty_frame_playback_and_search_semantics() {
    let workspace = make_workspace();
    let rgba = pattern_rgba(16, 16, 77);
    write_png(&workspace.root, "hold/source.png", 16, 16, &rgba);
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let h0 = frame_spec(
        "h0",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    // Empty frame points at opaque source pixels to prove source pixels are ignored.
    let mut h1 = frame_spec(
        "h1",
        Some(Rect {
            x: 8,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    h1.empty = Some(true);
    let spec = frame_structure(
        FrameStructureMode::Explicit,
        Some(vec![h0, h1]),
        Some(vec![sequence_spec(
            "default",
            &["h0", "h1", "h0"],
            None,
            Some(vec![100, 150, 200]),
            false,
        )]),
    );
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![manifest_item("hold/source.png", None, spec)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("hold plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(draft.frame_structure_summary.slot_count, 2);
    assert_eq!(draft.frame_structure_summary.empty_slot_count, 1);
    assert_eq!(draft.frame_structure_summary.playback_frame_count, Some(3));
    assert_eq!(
        draft.frame_structure_summary.frame_durations_ms,
        Some(vec![100, 150, 200])
    );
    assert_eq!(draft.frame_structure_summary.total_duration_ms, Some(450.0));
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("hold commit")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(
        asset.version.frame_structure_summary.playback_frame_count,
        Some(3)
    );

    let manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("hold filmstrip");
    assert_eq!(manifest.frames.len(), 3);
    assert_eq!(manifest.frames[0].label, 1);
    assert_eq!(manifest.frames[1].label, 2);
    assert_eq!(manifest.frames[2].label, 3);
    assert_eq!(manifest.frames[0].frame_key, "h0");
    assert_eq!(manifest.frames[1].frame_key, "h1");
    assert_eq!(manifest.frames[2].frame_key, "h0");
    assert_eq!(manifest.frames[0].time_ms, Some(0.0));
    assert_eq!(manifest.frames[1].time_ms, Some(100.0));
    assert_eq!(manifest.frames[2].time_ms, Some(250.0));
    assert!(!manifest.frames[0].empty);
    assert!(manifest.frames[1].empty);
    assert!(!manifest.frames[2].empty);

    let h0_pixels = raw_crop_rgba(
        &rgba,
        16,
        Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        },
    );
    let h0_hash = shiori_core::process::auth::sha256_hex(&h0_pixels);
    assert_eq!(manifest.frames[0].pixel_sha256, h0_hash);
    assert_eq!(manifest.frames[2].pixel_sha256, h0_hash);
    assert_eq!(
        manifest.frames[0].fingerprint,
        manifest.frames[2].fingerprint
    );
    assert_ne!(
        manifest.frames[0].fingerprint,
        manifest.frames[1].fingerprint
    );

    // Empty frame digest is over the fully transparent display canvas.
    let transparent_canvas = vec![0u8; 8 * 8 * 4];
    let empty_hash = shiori_core::process::auth::sha256_hex(&transparent_canvas);
    assert_eq!(manifest.frames[1].pixel_sha256, empty_hash);
    assert_ne!(
        manifest.frames[1].pixel_sha256,
        raw_crop_sha256(
            &rgba,
            16,
            Rect {
                x: 8,
                y: 0,
                width: 8,
                height: 8,
            }
        )
    );
    for frame in &manifest.frames {
        assert_eq!(frame.preview_rect.width, 8);
        assert_eq!(frame.preview_rect.height, 8);
    }
    assert_ne!(
        manifest.frames[0].preview_rect.x,
        manifest.frames[1].preview_rect.x
    );
    assert_ne!(
        manifest.frames[1].preview_rect.x,
        manifest.frames[2].preview_rect.x
    );

    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read hold filmstrip");
    let png = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    let (width, _height, png_rgba) = decode_png_rgba(&png);
    let h0_rect = manifest.frames[0].preview_rect;
    assert_eq!(
        pixel_at(&png_rgba, width, h0_rect.x, h0_rect.y),
        pixel_at(&rgba, 16, 0, 0)
    );
    // The empty cell contains only the dark background (no opaque source pixels).
    let empty_rect = manifest.frames[1].preview_rect;
    for y in 0..empty_rect.height {
        for x in 0..empty_rect.width {
            assert_eq!(
                pixel_at(&png_rgba, width, empty_rect.x + x, empty_rect.y + y),
                [0x20, 0x20, 0x20, 255],
                "empty cell ({x},{y}) must stay background"
            );
        }
    }

    // Search playback filters include the empty frame in playback_frame_count.
    let deadline = Instant::now() + Duration::from_secs(10);
    let card = loop {
        let found = admin
            .assets_search(&SearchParams {
                query: None,
                filters: SearchFilters {
                    playback_frame_count: Some(3),
                    ..SearchFilters::default()
                },
                limit: None,
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("search")
            .items
            .into_iter()
            .find(|card| card.asset_id == asset_id);
        if let Some(card) = found {
            break card;
        }
        assert!(Instant::now() < deadline, "search index did not update");
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(card.matched_sequence.as_deref(), Some("default"));
    assert_eq!(card.facts.slot_count, 2);
    assert_eq!(card.facts.empty_slot_count, 1);
    assert_eq!(card.facts.playback_frame_count, Some(3));
    assert_eq!(card.facts.frame_durations_ms, Some(vec![100, 150, 200]));
    assert_eq!(card.facts.total_duration_ms, Some(450.0));
    let excluded = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                playback_frame_count: Some(2),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search 2 frames");
    assert!(excluded.items.iter().all(|item| item.asset_id != asset_id));

    proc.stop();
}

#[test]
fn same_frame_map_sequences_reverse_and_interleaved_are_independent() {
    let workspace = make_workspace();
    samples::write_sample_tree(&workspace.root).expect("write samples");
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(samples::grid_spec()),
        empty_keys: Some(vec![samples::ATLAS_EMPTY_KEY.to_string()]),
        frames: None,
        sequences: Some(vec![
            SequenceSpec {
                name: "default".to_string(),
                frames: vec![
                    "f04".to_string(),
                    "f00".to_string(),
                    "f05".to_string(),
                    "f01".to_string(),
                ],
                fps: Some(10.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
            SequenceSpec {
                name: "reverse".to_string(),
                frames: vec![
                    "f06".to_string(),
                    "f05".to_string(),
                    "f04".to_string(),
                    "f03".to_string(),
                    "f02".to_string(),
                    "f01".to_string(),
                    "f00".to_string(),
                ],
                fps: None,
                frame_durations_ms: Some(vec![100, 150, 200, 250, 300, 350, 400]),
                loop_play: true,
                pivot: None,
            },
        ]),
    };
    let item = ImportManifestItem {
        source: "a/upward_burst.png".to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("序列方向测试".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(spec),
        placement: None,
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("sequence plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    let version_id = asset.version.version_id.clone();
    let blob_sha = asset.version.technical_facts.sha256.clone();
    assert_eq!(asset.version.sequences.len(), 2);
    assert_eq!(asset.version.default_sequence.as_deref(), Some("default"));
    assert_eq!(asset.version.frame_map.frames.len(), 8);

    let atlas = samples::source_rgba(samples::SampleCode::A);
    let frame_rect = |key: &str| -> Rect {
        let index: u32 = key[1..].parse().expect("frame index");
        Rect {
            x: (index % 4) * 64,
            y: (index / 4) * 64,
            width: 64,
            height: 64,
        }
    };
    let frame_pixels = |key: &str| -> String { raw_crop_sha256(&atlas, 256, frame_rect(key)) };
    let expected_fingerprint = |key: &str,
                                sequence: &str,
                                sequence_frames: &str,
                                timing: &str,
                                loop_text: &str|
     -> String {
        let rect = frame_rect(key);
        let text = format!(
            "shiori-frame-fingerprint-v1\n{blob_sha}\n{version_id}\n{key}\nx={};y={};width={};height={}\n{sequence}\n{sequence_frames}\n{timing}\n{loop_text}",
            rect.x, rect.y, rect.width, rect.height
        );
        format!(
            "fp1_{}",
            shiori_core::process::auth::sha256_hex(text.as_bytes())
        )
    };

    let default_filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("default interleaved filmstrip");
    assert_eq!(default_filmstrip.sequence.as_deref(), Some("default"));
    let default_order = ["f04", "f00", "f05", "f01"];
    assert_eq!(default_filmstrip.frames.len(), default_order.len());
    for (position, frame) in default_filmstrip.frames.iter().enumerate() {
        let key = default_order[position];
        assert_eq!(frame.index, position as u32);
        assert_eq!(frame.label, position as u32 + 1);
        assert_eq!(frame.frame_key, key);
        assert_eq!(frame.source_rect, frame_rect(key));
        assert_eq!(frame.time_ms, Some(position as f64 * 100.0));
        assert_eq!(frame.pixel_sha256, frame_pixels(key));
        assert_eq!(
            frame.fingerprint,
            expected_fingerprint(key, "default", "f04,f00,f05,f01", "10.000", "false"),
            "fingerprint for default/{key}"
        );
    }
    assert!(
        default_filmstrip
            .frames
            .iter()
            .all(|frame| !frame.empty && frame.source_file == Some(FileRole::Primary))
    );
    let default_explicit_param = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: Some("default".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("explicit default sequence filmstrip");
    assert_eq!(
        default_explicit_param.preview_id, default_filmstrip.preview_id,
        "cache key must be identical for omitted and explicit default sequence"
    );
    assert_eq!(default_explicit_param.frames, default_filmstrip.frames);

    let reverse_filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: Some("reverse".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("reverse filmstrip");
    assert_eq!(reverse_filmstrip.sequence.as_deref(), Some("reverse"));
    assert_ne!(
        reverse_filmstrip.preview_id, default_filmstrip.preview_id,
        "sequence definition must be part of the cache key"
    );
    let reverse_order = ["f06", "f05", "f04", "f03", "f02", "f01", "f00"];
    let reverse_times = [0.0, 100.0, 250.0, 450.0, 700.0, 1000.0, 1350.0];
    assert_eq!(reverse_filmstrip.frames.len(), reverse_order.len());
    for (position, frame) in reverse_filmstrip.frames.iter().enumerate() {
        let key = reverse_order[position];
        assert_eq!(frame.index, position as u32);
        assert_eq!(frame.label, position as u32 + 1);
        assert_eq!(frame.frame_key, key);
        assert_eq!(frame.time_ms, Some(reverse_times[position]));
        assert_eq!(frame.pixel_sha256, frame_pixels(key));
        assert_eq!(
            frame.fingerprint,
            expected_fingerprint(
                key,
                "reverse",
                "f06,f05,f04,f03,f02,f01,f00",
                "ms=100,150,200,250,300,350,400",
                "true"
            ),
            "fingerprint for reverse/{key}"
        );
    }
    // Same frame key f04 shares pixels but not sequence fingerprint across sequences.
    let default_f04 = default_filmstrip
        .frames
        .iter()
        .find(|frame| frame.frame_key == "f04")
        .expect("default f04");
    let reverse_f04 = reverse_filmstrip
        .frames
        .iter()
        .find(|frame| frame.frame_key == "f04")
        .expect("reverse f04");
    assert_eq!(default_f04.pixel_sha256, reverse_f04.pixel_sha256);
    assert_ne!(default_f04.fingerprint, reverse_f04.fingerprint);
    let reverse_again = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: Some("reverse".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("reverse filmstrip again");
    assert_eq!(reverse_again.preview_id, reverse_filmstrip.preview_id);
    assert_eq!(reverse_again.frames, reverse_filmstrip.frames);
    let default_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: default_filmstrip.preview_id.clone(),
            max_size: None,
        })
        .expect("read default filmstrip");
    let reverse_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: reverse_filmstrip.preview_id.clone(),
            max_size: None,
        })
        .expect("read reverse filmstrip");
    assert_eq!(default_read.preview.sequence.as_deref(), Some("default"));
    assert_eq!(reverse_read.preview.sequence.as_deref(), Some("reverse"));
    assert_ne!(default_read.image_sha256, reverse_read.image_sha256);

    // Frame-level search uses the selected sequence to drive playback position.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reverse_search = admin
            .assets_search(&SearchParams {
                query: None,
                filters: SearchFilters {
                    playback_frame_count: Some(7),
                    loop_play: Some(true),
                    ..SearchFilters::default()
                },
                limit: Some(50),
                cursor: None,
                preview: Some(shiori_api::SearchPreviewRequest {
                    kind: PreviewKind::Filmstrip,
                    background: Some(PreviewBackground::Dark),
                    inline: Some(true),
                    columns: None,
                    max_size: None,
                }),
                result_level: Some(shiori_api::SearchResultLevel::Frame),
            })
            .expect("reverse frame search");
        if reverse_search.retrieval.coverage.derived_features_indexed == 1
            && reverse_search
                .items
                .iter()
                .any(|card| card.asset_id == asset_id)
        {
            assert_eq!(reverse_search.items.len(), 4, "{reverse_search:?}");
            let expected_keys = ["f06", "f04", "f02", "f00"];
            let expected_times = [0.0, 250.0, 700.0, 1350.0];
            let expected_indices = [6u32, 4, 2, 0];
            for (position, card) in reverse_search.items.iter().enumerate() {
                assert_eq!(card.asset_id, asset_id);
                assert_eq!(card.sequence.as_deref(), Some("reverse"));
                assert_eq!(card.matched_sequence.as_deref(), Some("reverse"));
                assert_eq!(
                    card.result_level,
                    Some(shiori_api::SearchResultLevel::Frame)
                );
                assert_eq!(card.frame_key.as_deref(), Some(expected_keys[position]));
                assert_eq!(
                    card.time_ms,
                    Some(expected_times[position]),
                    "playback time for {}",
                    expected_keys[position]
                );
                assert_eq!(card.frame_index, Some(expected_indices[position]));
                let preview = &card.inline_preview.as_ref().expect("inline").preview;
                assert_eq!(preview.preview_id, reverse_filmstrip.preview_id);
                let frame = &preview.frames[2 * position];
                assert_eq!(card.frame_key.as_ref(), Some(&frame.frame_key));
                assert_eq!(card.frame_label, Some(frame.label));
            }
            break;
        }
        assert!(Instant::now() < deadline, "search index did not update");
        std::thread::sleep(Duration::from_millis(30));
    }
    let default_search = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                playback_frame_count: Some(4),
                fps: Some(10.0),
                loop_play: Some(false),
                ..SearchFilters::default()
            },
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: Some(shiori_api::SearchResultLevel::Frame),
        })
        .expect("default frame search");
    assert_eq!(default_search.items.len(), 2, "{default_search:?}");
    let expected_keys = ["f04", "f05"];
    let expected_times = [0.0, 200.0];
    let expected_indices = [4u32, 5];
    for (position, card) in default_search.items.iter().enumerate() {
        assert_eq!(card.asset_id, asset_id);
        assert_eq!(card.sequence.as_deref(), Some("default"));
        assert_eq!(card.matched_sequence.as_deref(), Some("default"));
        assert_eq!(card.frame_key.as_deref(), Some(expected_keys[position]));
        assert_eq!(card.time_ms, Some(expected_times[position]));
        assert_eq!(card.frame_index, Some(expected_indices[position]));
        assert_eq!(
            card.frame_label,
            Some(default_filmstrip.frames[2 * position].label)
        );
    }

    for (query, expected) in [("序列方向测试 起始", "f06"), ("序列方向测试 消散", "f00")]
    {
        let search = admin
            .assets_search(&SearchParams {
                query: Some(query.to_string()),
                filters: SearchFilters {
                    loop_play: Some(true),
                    ..SearchFilters::default()
                },
                ..SearchParams::default()
            })
            .expect("stage search");
        let card = &search.items[0];
        assert_eq!(card.matched_sequence.as_deref(), Some("reverse"));
        assert_eq!(card.matched_frame_key.as_deref(), Some(expected));
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.field == "derived.features"
                    && reason.detail.contains("motion_direction=down"))
        );
    }

    proc.stop();
}
