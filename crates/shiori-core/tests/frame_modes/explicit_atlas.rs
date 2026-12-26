use super::support::*;
use super::*;

#[test]
fn explicit_atlas_geometry_preview_and_validation() {
    let workspace = make_workspace();
    let atlas_width = 64u32;
    let atlas_height = 48u32;
    let atlas_rgba = pattern_rgba(atlas_width, atlas_height, 17);
    write_png(
        &workspace.root,
        "atlas.png",
        atlas_width,
        atlas_height,
        &atlas_rgba,
    );
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let mut f00 = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 8,
        }),
    );
    f00.source_file = Some(FileRole::Primary);
    let f01 = FrameSpec {
        source_file_ordinal: None,
        key: "f01".to_string(),
        source_file: Some(FileRole::Primary),
        rect: Some(Rect {
            x: 16,
            y: 0,
            width: 8,
            height: 12,
        }),
        rotated: Some(true),
        trim: Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8,
        }),
        source_size: Some(Size {
            width: 20,
            height: 16,
        }),
        pivot: Some(Point { x: 10, y: 8 }),
        empty: None,
    };
    let mut f02 = frame_spec(
        "f02",
        Some(Rect {
            x: 32,
            y: 0,
            width: 4,
            height: 4,
        }),
    );
    f02.empty = Some(true);
    let spec = frame_structure(
        FrameStructureMode::Explicit,
        Some(vec![f00, f01, f02]),
        Some(vec![sequence_spec(
            "default",
            &["f00", "f01"],
            Some(5.0),
            None,
            false,
        )]),
    );
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![manifest_item("atlas.png", None, spec)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("explicit plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    assert!(
        plan.items[0]
            .warnings
            .iter()
            .any(|warning| warning.code == "empty_slot_not_in_sequence")
    );
    let draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(draft.frame_map.mode, FrameStructureMode::Explicit);
    assert_eq!(draft.frame_map.frames.len(), 3);
    assert_eq!(draft.frame_map.frames[1].rotated, Some(true));
    assert_eq!(
        draft.frame_map.frames[1].trim,
        Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8
        })
    );
    assert_eq!(
        draft.frame_map.frames[1].source_size,
        Some(Size {
            width: 20,
            height: 16
        })
    );
    assert_eq!(draft.frame_map.frames[1].pivot, Some(Point { x: 10, y: 8 }));
    assert!(draft.frame_map.frames[2].empty);
    assert_eq!(draft.frame_structure_summary.cell_width, None);
    assert_eq!(draft.frame_structure_summary.cell_height, None);
    assert_eq!(draft.file_refs.len(), 1);
    assert!(draft.file_refs[0].technical_facts.is_some());

    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit")
        .job_id;
    let job = wait_job(&mut admin, &commit);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let version_id = result.items[0].version_id.clone().unwrap();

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
    assert_eq!(asset.version.version_id, version_id);
    assert_eq!(asset.version.frame_map.mode, FrameStructureMode::Explicit);
    assert_eq!(asset.version.frame_map.frames.len(), 3);
    assert_eq!(
        asset.version.frame_map.frames[0].rect,
        Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 8
        }
    );
    let frame = &asset.version.frame_map.frames[1];
    assert_eq!(frame.key, "f01");
    assert_eq!(frame.source_file, FileRole::Primary);
    assert_eq!(
        frame.rect,
        Rect {
            x: 16,
            y: 0,
            width: 8,
            height: 12
        }
    );
    assert_eq!(frame.rotated, Some(true));
    assert_eq!(
        frame.trim,
        Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8
        })
    );
    assert_eq!(
        frame.source_size,
        Some(Size {
            width: 20,
            height: 16
        })
    );
    assert_eq!(frame.pivot, Some(Point { x: 10, y: 8 }));
    assert!(!frame.empty);
    assert!(asset.version.frame_map.frames[2].empty);
    assert_eq!(asset.version.frame_structure_summary.slot_count, 3);
    assert_eq!(asset.version.frame_structure_summary.empty_slot_count, 1);
    assert_eq!(asset.version.frame_structure_summary.cell_width, None);
    assert_eq!(asset.version.frame_structure_summary.cell_height, None);
    assert_eq!(
        asset.version.file_refs[0]
            .technical_facts
            .as_ref()
            .unwrap()
            .source_width,
        64
    );

    let manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Light),
            columns: None,
        })
        .expect("explicit frame preview");
    assert_eq!(manifest.frames.len(), 1);
    let preview = &manifest.frames[0];
    assert_eq!(preview.frame_key, "f01");
    assert_eq!(
        preview.source_rect,
        Rect {
            x: 16,
            y: 0,
            width: 8,
            height: 12
        }
    );
    assert_eq!(preview.preview_rect.width, 20);
    assert_eq!(preview.preview_rect.height, 16);
    assert_eq!(preview.source_file, Some(FileRole::Primary));
    assert_eq!(preview.rotated, Some(true));
    assert_eq!(
        preview.trim,
        Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8
        })
    );
    assert_eq!(
        preview.source_size,
        Some(Size {
            width: 20,
            height: 16
        })
    );
    assert_eq!(preview.pivot, Some(Point { x: 10, y: 8 }));
    let expected_canvas = compose_expected_canvas(
        &atlas_rgba,
        atlas_width,
        Rect {
            x: 16,
            y: 0,
            width: 8,
            height: 12,
        },
        true,
        Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8,
        }),
        20,
        16,
    );
    assert_eq!(
        preview.pixel_sha256,
        shiori_core::process::auth::sha256_hex(&expected_canvas)
    );

    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read explicit preview");
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    let (png_width, png_height, png_rgba) = decode_png_rgba(&png_bytes);
    assert_eq!((png_width, png_height), (manifest.width, manifest.height));
    let rect = preview.preview_rect;
    // Untrimmed area stays the light background.
    assert_eq!(
        pixel_at(&png_rgba, png_width, rect.x, rect.y),
        [0xF5, 0xF5, 0xF5, 255]
    );
    assert_eq!(
        pixel_at(&png_rgba, png_width, rect.x + 19, rect.y + 15),
        [0xF5, 0xF5, 0xF5, 255]
    );
    // Content starts at the trim origin and was rotated 90 degrees clockwise.
    for (dx, dy) in [(0u32, 0u32), (11, 7), (5, 4)] {
        let source_x = 16 + dy;
        let source_y = 11 - dx;
        let expected = pixel_at(&atlas_rgba, atlas_width, source_x, source_y);
        let actual = pixel_at(&png_rgba, png_width, rect.x + 4 + dx, rect.y + 3 + dy);
        assert_eq!(actual, expected, "rotated content ({dx},{dy})");
    }
    // Empty slot is retained in slot_overlay.
    let overlay = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::SlotOverlay,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("slot overlay");
    assert_eq!(overlay.frames.len(), 3);
    assert!(overlay.frames[2].empty);

    assert_explicit_validation_errors(&mut admin, &root_id);
    proc.stop();
}

fn assert_explicit_validation_errors(admin: &mut ApiClient, root_id: &str) {
    // Validation errors for explicit mode and sequence timing.
    let mut items = Vec::new();
    // 0: out-of-bounds rect
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 60,
                    y: 40,
                    width: 8,
                    height: 12,
                }),
            )]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 1: missing file role
    let mut missing_role = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        }),
    );
    missing_role.source_file = Some(FileRole::Attachment);
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![missing_role]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 2: duplicate key
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![
                frame_spec(
                    "dup",
                    Some(Rect {
                        x: 0,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                ),
                frame_spec(
                    "dup",
                    Some(Rect {
                        x: 4,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                ),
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
    // 3: duration length mismatch
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
            )]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                None,
                Some(vec![100, 200]),
                false,
            )]),
        ),
    ));
    // 4: zero duration
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![
                frame_spec(
                    "f00",
                    Some(Rect {
                        x: 0,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                ),
                frame_spec(
                    "f01",
                    Some(Rect {
                        x: 4,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                ),
            ]),
            Some(vec![sequence_spec(
                "default",
                &["f00", "f01"],
                None,
                Some(vec![100, 0]),
                false,
            )]),
        ),
    ));
    // 5: both timings
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
            )]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(10.0),
                Some(vec![100]),
                false,
            )]),
        ),
    ));
    // 6: neither timing
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
            )]),
            Some(vec![sequence_spec("default", &["f00"], None, None, false)]),
        ),
    ));
    // 7: trim size mismatch
    let mut trim_mismatch = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    trim_mismatch.trim = Some(Rect {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
    });
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![trim_mismatch]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 8: trim out of bounds
    let mut trim_bounds = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    trim_bounds.trim = Some(Rect {
        x: 4,
        y: 4,
        width: 8,
        height: 8,
    });
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![trim_bounds]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 9: pivot out of bounds
    let mut pivot_bounds = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    pivot_bounds.source_size = Some(Size {
        width: 10,
        height: 10,
    });
    pivot_bounds.pivot = Some(Point { x: 11, y: 0 });
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![pivot_bounds]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 10: invalid primary role in files
    items.push(manifest_item(
        "atlas.png",
        Some(vec![FileSpec {
            role: FileRole::Primary,
            source: "atlas.png".to_string(),
            name: None,
        }]),
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
            )]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 11: unknown source file ordinal (repeated roles are valid)
    let mut bad_ordinal = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        }),
    );
    bad_ordinal.source_file = Some(FileRole::Attachment);
    bad_ordinal.source_file_ordinal = Some(1);
    items.push(manifest_item(
        "atlas.png",
        Some(vec![FileSpec {
            role: FileRole::Attachment,
            source: "atlas.png".to_string(),
            name: None,
        }]),
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![bad_ordinal]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    let errors = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_owned()),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("invalid plan");
    assert_eq!(errors.failure_count, 12);
    let error = |index: usize| errors.items[index].error.as_ref().unwrap();

    let bounds = error(0);
    assert_eq!(bounds.code, ErrorCode::InvalidRequest);
    assert_eq!(bounds.details["reason"], json!("frame_out_of_bounds"));
    assert_eq!(bounds.details["slot_index"], json!(0));
    assert_eq!(bounds.details["frame_key"], json!("f00"));
    assert_eq!(bounds.details["source_file"], json!("primary"));
    assert_eq!(bounds.details["source_width"], json!(64));
    assert_eq!(bounds.details["source_height"], json!(48));

    let missing = error(1);
    assert_eq!(missing.details["reason"], json!("unknown_source_file"));
    assert_eq!(missing.details["source_file"], json!("attachment"));
    assert_eq!(missing.details["frame_key"], json!("f00"));

    let duplicate = error(2);
    assert_eq!(duplicate.details["reason"], json!("duplicate_frame_key"));
    assert_eq!(duplicate.details["frame_key"], json!("dup"));
    assert_eq!(duplicate.details["slot_index"], json!(1));

    let length = error(3);
    assert_eq!(
        length.details["reason"],
        json!("frame_durations_length_mismatch")
    );
    assert_eq!(length.details["expected"], json!(1));
    assert_eq!(length.details["actual"], json!(2));
    assert_eq!(length.details["sequence_index"], json!(0));

    let zero = error(4);
    assert_eq!(zero.details["reason"], json!("invalid_frame_duration"));
    assert_eq!(zero.details["position"], json!(1));

    assert_eq!(error(5).details["reason"], json!("timing_conflict"));
    assert_eq!(error(6).details["reason"], json!("timing_required"));
    assert_eq!(error(7).details["reason"], json!("trim_size_mismatch"));
    assert_eq!(error(8).details["reason"], json!("trim_out_of_bounds"));
    assert_eq!(error(9).details["reason"], json!("pivot_out_of_bounds"));
    assert_eq!(error(10).details["reason"], json!("invalid_file_role"));
    assert_eq!(error(11).details["reason"], json!("unknown_source_file"));
    assert_eq!(error(11).details["source_file"], json!("attachment"));
    assert_eq!(error(11).details["source_file_ordinal"], json!(1));
}
