use super::support::*;
use super::*;

#[test]
fn rotated_false_normalizes_to_omitted() {
    use shiori_core::assets::frames::{SourceFileInfo, normalize_frame_structure_with_files};
    use shiori_core::preview::media;
    use shiori_core::preview::{
        PreviewFileInfo, PreviewFilePixels, PreviewIdentityInput, PreviewInput, SelectedFrame,
        frame_fingerprint, plan_preview, preview_identity,
    };

    let spec = |rotated: Option<bool>| FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(vec![FrameSpec {
            key: "f00".to_string(),
            source_file: Some(FileRole::Primary),
            source_file_ordinal: None,
            rect: Some(Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }),
            rotated,
            trim: None,
            source_size: None,
            pivot: None,
            empty: None,
        }]),
        sequences: Some(vec![sequence_spec(
            "default",
            &["f00"],
            Some(12.0),
            None,
            false,
        )]),
    };
    let files_info = [SourceFileInfo {
        role: FileRole::Primary,
        ordinal: 0,
        width: 16,
        height: 16,
    }];
    let omitted = normalize_frame_structure_with_files(&spec(None), &files_info).expect("omitted");
    let explicit_false =
        normalize_frame_structure_with_files(&spec(Some(false)), &files_info).expect("false");
    assert_eq!(omitted.frame_map.frames[0].rotated, None);
    assert_eq!(explicit_false.frame_map.frames[0].rotated, None);
    assert_eq!(
        serde_json::to_value(&omitted.frame_map).unwrap(),
        serde_json::to_value(&explicit_false.frame_map).unwrap()
    );

    let rgba = pattern_rgba(16, 16, 5);
    let png = encode_png(16, 16, &rgba);
    let pixels = media::decode_png_bytes(&png).expect("decode");
    let file_info = PreviewFileInfo {
        role: FileRole::Primary,
        ordinal: 0,
        blob_sha256: shiori_core::process::auth::sha256_hex(&png),
        width: 16,
        height: 16,
    };
    let files = [PreviewFilePixels {
        info: file_info.clone(),
        pixels: pixels.into(),
    }];
    let processor =
        shiori_core::preview::processor::selected_processor(PreviewKind::Frame).expect("proc");
    let make_selected = |rotated: Option<bool>| SelectedFrame {
        frame_key: "f00".to_string(),
        empty: false,
        source_file: FileRole::Primary,
        source_file_ordinal: 0,
        source_rect: Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        },
        rotated,
        trim: None,
        source_size: None,
        pivot: None,
        time_ms: None,
    };
    let selected_omitted = make_selected(None);
    let selected_false = make_selected(Some(false));
    assert_eq!(
        frame_fingerprint(&file_info.blob_sha256, "version-1", &selected_omitted, None),
        frame_fingerprint(&file_info.blob_sha256, "version-1", &selected_false, None)
    );

    let identity = |frame: &SelectedFrame| {
        preview_identity(&PreviewIdentityInput {
            asset_id: "asset-1",
            version_id: "version-1",
            kind: PreviewKind::Frame,
            background: PreviewBackground::Light,
            sequence: None,
            frames: std::slice::from_ref(frame),
            columns: 1,
            processor: &processor,
            draft: None,
            files: std::slice::from_ref(&file_info),
        })
        .expect("identity")
    };
    let id_omitted = identity(&selected_omitted);
    let id_false = identity(&selected_false);
    assert_eq!(id_omitted.preview_id, id_false.preview_id);
    assert_eq!(id_omitted.width, id_false.width);
    assert_eq!(id_omitted.height, id_false.height);

    let plan = |frame: SelectedFrame| {
        plan_preview(&PreviewInput {
            asset_id: "asset-1".to_string(),
            version_id: "version-1".to_string(),
            kind: PreviewKind::Frame,
            background: PreviewBackground::Light,
            sequence: None,
            manifest_sequence: None,
            frames: vec![frame],
            columns: 1,
            processor: processor.clone(),
            draft: None,
            files: &files,
        })
        .expect("plan")
    };
    let plan_omitted = plan(selected_omitted);
    let plan_false = plan(selected_false);
    assert_eq!(plan_omitted.manifest, plan_false.manifest);
    let manifest_json = serde_json::to_value(&plan_omitted.manifest).unwrap();
    assert!(manifest_json["frames"][0].get("rotated").is_none());
}

#[test]
fn validation_error_branches_include_exact_reasons_and_details() {
    let workspace = make_workspace();
    let rgba = pattern_rgba(32, 32, 9);
    write_png(&workspace.root, "valid.png", 32, 32, &rgba);
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let items = validation_error_items();

    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("validation plan");
    assert_eq!(plan.failure_count, 21, "{:?}", plan.items);
    let error = |index: usize| plan.items[index].error.as_ref().unwrap();

    let e = error(0);
    assert_eq!(e.code, ErrorCode::InvalidRequest);
    assert_eq!(e.details["reason"], json!("empty_frame_key"));
    assert_eq!(e.details["field"], json!("key"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["source_file_ordinal"], json!(0));

    let e = error(1);
    assert_eq!(e.details["reason"], json!("missing_frame_rect"));
    assert_eq!(e.details["field"], json!("rect"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));

    let e = error(2);
    assert_eq!(e.details["reason"], json!("invalid_frame_rect"));
    assert_eq!(e.details["field"], json!("rect"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));
    assert_eq!(
        e.details["rect"],
        json!({"x": 0, "y": 0, "width": 0, "height": 8})
    );

    let e = error(3);
    assert_eq!(e.details["reason"], json!("invalid_source_size"));
    assert_eq!(e.details["field"], json!("source_size"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));
    assert_eq!(e.details["source_size"], json!({"width": 0, "height": 8}));

    let e = error(4);
    assert_eq!(e.details["reason"], json!("invalid_trim"));
    assert_eq!(e.details["field"], json!("trim"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));
    assert_eq!(
        e.details["trim"],
        json!({"x": 0, "y": 0, "width": 0, "height": 8})
    );

    let e = error(5);
    assert_eq!(e.details["reason"], json!("trim_size_mismatch"));
    assert_eq!(e.details["field"], json!("trim"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(
        e.details["trim"],
        json!({"x": 0, "y": 0, "width": 4, "height": 4})
    );
    assert_eq!(e.details["content_width"], json!(8));
    assert_eq!(e.details["content_height"], json!(8));

    let e = error(6);
    assert_eq!(e.details["reason"], json!("trim_out_of_bounds"));
    assert_eq!(e.details["field"], json!("trim"));
    assert_eq!(
        e.details["trim"],
        json!({"x": 4, "y": 4, "width": 8, "height": 8})
    );
    assert_eq!(e.details["untrimmed_width"], json!(8));
    assert_eq!(e.details["untrimmed_height"], json!(8));

    let e = error(7);
    assert_eq!(e.details["reason"], json!("source_size_too_small"));
    assert_eq!(e.details["field"], json!("source_size"));
    assert_eq!(e.details["source_size"], json!({"width": 8, "height": 8}));
    assert_eq!(e.details["content_width"], json!(8));
    assert_eq!(e.details["content_height"], json!(12));

    let e = error(8);
    assert_eq!(e.details["reason"], json!("pivot_out_of_bounds"));
    assert_eq!(e.details["field"], json!("pivot"));
    assert_eq!(e.details["pivot"], json!({"x": 9, "y": 0}));
    assert_eq!(e.details["untrimmed_width"], json!(8));
    assert_eq!(e.details["untrimmed_height"], json!(8));

    let e = error(9);
    assert_eq!(e.details["reason"], json!("empty_frames"));
    assert_eq!(e.details["field"], json!("frames"));

    let e = error(10);
    assert_eq!(e.details["reason"], json!("missing_field"));
    assert_eq!(e.details["field"], json!("sequences"));

    let e = error(11);
    assert_eq!(e.details["reason"], json!("empty_sequences"));
    assert_eq!(e.details["field"], json!("sequences"));

    let e = error(12);
    assert_eq!(e.details["reason"], json!("not_allowed_in_explicit"));
    assert_eq!(e.details["field"], json!("grid"));

    let e = error(13);
    assert_eq!(e.details["reason"], json!("not_allowed_in_explicit"));
    assert_eq!(e.details["field"], json!("empty_keys"));

    let e = error(14);
    assert_eq!(e.details["reason"], json!("not_allowed_in_files"));
    assert_eq!(e.details["field"], json!("grid"));

    let e = error(15);
    assert_eq!(e.details["reason"], json!("not_allowed_in_files"));
    assert_eq!(e.details["field"], json!("empty_keys"));

    let e = error(16);
    assert_eq!(e.details["reason"], json!("duplicate_frame_key"));
    assert_eq!(e.details["field"], json!("key"));
    assert_eq!(e.details["slot_index"], json!(1));
    assert_eq!(e.details["frame_key"], json!("dup"));

    let e = error(17);
    assert_eq!(e.details["reason"], json!("unknown_source_file"));
    assert_eq!(e.details["field"], json!("source_file"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file"], json!("texture"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));

    let e = error(18);
    assert_eq!(e.details["reason"], json!("unknown_source_file"));
    assert_eq!(e.details["source_file"], json!("attachment"));
    assert_eq!(e.details["source_file_ordinal"], json!(1));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));

    let e = error(19);
    assert_eq!(e.details["reason"], json!("out_of_range"));
    assert_eq!(e.details["field"], json!("grid"));

    let e = error(20);
    assert_eq!(e.details["reason"], json!("out_of_range"));
    assert_eq!(e.details["field"], json!("grid"));

    proc.stop();
}

fn validation_error_items() -> Vec<ImportManifestItem> {
    let valid_rect = Rect {
        x: 0,
        y: 0,
        width: 8,
        height: 8,
    };
    let valid_seq = || {
        Some(vec![sequence_spec(
            "default",
            &["f00"],
            Some(5.0),
            None,
            false,
        )])
    };
    let mut items: Vec<ImportManifestItem> = Vec::new();

    // 0: empty_frame_key
    let mut empty_key = frame_spec("   ", Some(valid_rect));
    empty_key.key = "   ".to_string();
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![empty_key]),
            valid_seq(),
        ),
    ));
    // 1: missing_frame_rect
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec("f00", None)]),
            valid_seq(),
        ),
    ));
    // 2: invalid_frame_rect
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 8,
                }),
            )]),
            valid_seq(),
        ),
    ));
    // 3: invalid_source_size
    let mut bad_source_size = frame_spec("f00", Some(valid_rect));
    bad_source_size.source_size = Some(Size {
        width: 0,
        height: 8,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![bad_source_size]),
            valid_seq(),
        ),
    ));
    // 4: invalid_trim
    let mut bad_trim = frame_spec("f00", Some(valid_rect));
    bad_trim.trim = Some(Rect {
        x: 0,
        y: 0,
        width: 0,
        height: 8,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![bad_trim]),
            valid_seq(),
        ),
    ));
    // 5: trim_size_mismatch
    let mut trim_mismatch = frame_spec("f00", Some(valid_rect));
    trim_mismatch.trim = Some(Rect {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![trim_mismatch]),
            valid_seq(),
        ),
    ));
    // 6: trim_out_of_bounds
    let mut trim_bounds = frame_spec("f00", Some(valid_rect));
    trim_bounds.trim = Some(Rect {
        x: 4,
        y: 4,
        width: 8,
        height: 8,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![trim_bounds]),
            valid_seq(),
        ),
    ));
    // 7: source_size_too_small
    let mut small_source = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 12,
        }),
    );
    small_source.source_size = Some(Size {
        width: 8,
        height: 8,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![small_source]),
            valid_seq(),
        ),
    ));
    // 8: pivot_out_of_bounds
    let mut pivot_bounds = frame_spec("f00", Some(valid_rect));
    pivot_bounds.pivot = Some(Point { x: 9, y: 0 });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![pivot_bounds]),
            valid_seq(),
        ),
    ));
    // 9: empty_frames
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(FrameStructureMode::Explicit, Some(vec![]), valid_seq()),
    ));
    // 10: missing sequences (missing_field)
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec("f00", Some(valid_rect))]),
            None,
        ),
    ));
    // 11: empty_sequences
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec("f00", Some(valid_rect))]),
            Some(vec![]),
        ),
    ));
    // 12: not_allowed_in_explicit (grid)
    let mut with_grid = frame_structure(
        FrameStructureMode::Explicit,
        Some(vec![frame_spec("f00", Some(valid_rect))]),
        valid_seq(),
    );
    with_grid.grid = Some(samples::grid_spec());
    items.push(manifest_item("valid.png", None, with_grid));
    // 13: not_allowed_in_explicit (empty_keys)
    let mut with_empty_keys = frame_structure(
        FrameStructureMode::Explicit,
        Some(vec![frame_spec("f00", Some(valid_rect))]),
        valid_seq(),
    );
    with_empty_keys.empty_keys = Some(vec!["f00".to_string()]);
    items.push(manifest_item("valid.png", None, with_empty_keys));
    // 14: not_allowed_in_files (grid)
    let mut files_grid = frame_structure(
        FrameStructureMode::Files,
        Some(vec![frame_spec("f00", None)]),
        valid_seq(),
    );
    files_grid.grid = Some(samples::grid_spec());
    items.push(manifest_item("valid.png", None, files_grid));
    // 15: not_allowed_in_files (empty_keys)
    let mut files_empty_keys = frame_structure(
        FrameStructureMode::Files,
        Some(vec![frame_spec("f00", None)]),
        valid_seq(),
    );
    files_empty_keys.empty_keys = Some(vec!["f00".to_string()]);
    items.push(manifest_item("valid.png", None, files_empty_keys));
    // 16: duplicate_frame_key
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![
                frame_spec("dup", Some(valid_rect)),
                frame_spec("dup", Some(valid_rect)),
            ]),
            Some(vec![sequence_spec(
                "default",
                &["dup"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 17: unknown_source_file role
    let mut unknown_role = frame_spec("f00", Some(valid_rect));
    unknown_role.source_file = Some(FileRole::Texture);
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![unknown_role]),
            valid_seq(),
        ),
    ));
    // 18: unknown_source_file ordinal
    let mut unknown_ordinal = frame_spec("f00", Some(valid_rect));
    unknown_ordinal.source_file = Some(FileRole::Attachment);
    unknown_ordinal.source_file_ordinal = Some(1);
    items.push(manifest_item(
        "valid.png",
        Some(vec![FileSpec {
            role: FileRole::Attachment,
            source: "valid.png".to_string(),
            name: Some("a0.png".to_string()),
        }]),
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![unknown_ordinal]),
            valid_seq(),
        ),
    ));
    // 19: grid MAX_GRID_SLOTS
    let mut huge_grid = frame_structure(FrameStructureMode::Grid, None, valid_seq());
    huge_grid.grid = Some(shiori_api::GridSpec {
        columns: 1025,
        rows: 1024,
        origin: [0, 0],
        cell: [1, 1],
        gap: [0, 0],
        order: shiori_api::FrameOrder::RowMajor,
    });
    items.push(manifest_item("valid.png", None, huge_grid));
    // 20: grid overflow
    let mut overflow_grid = frame_structure(FrameStructureMode::Grid, None, valid_seq());
    overflow_grid.grid = Some(shiori_api::GridSpec {
        columns: u32::MAX,
        rows: u32::MAX,
        origin: [0, 0],
        cell: [1, 1],
        gap: [0, 0],
        order: shiori_api::FrameOrder::RowMajor,
    });
    items.push(manifest_item("valid.png", None, overflow_grid));
    items
}
