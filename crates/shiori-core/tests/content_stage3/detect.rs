use super::support::*;
use super::*;

#[test]
fn detect_sample_a_alpha_grid_and_single_fallback() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: SampleCode::A.relative_path().to_string(),
        })
        .expect("detect");
    assert_eq!(result.source, SampleCode::A.relative_path());
    assert_eq!(result.source_width, 256);
    assert_eq!(result.source_height, 128);
    assert_eq!(
        result.source_sha256,
        "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
    );
    assert!(result.candidates.len() >= 2);
    let last = result.candidates.last().unwrap();
    assert_eq!(last.candidate_id, "single");
    assert_eq!(last.source_kind, FrameStructureCandidateSource::Single);
    assert_eq!(last.confidence, 0.1);
    let detected: Vec<_> = result
        .candidates
        .iter()
        .filter(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .collect();
    assert!(
        !detected.is_empty(),
        "expected detected candidates, got {:?}",
        result.candidates
    );
    let first = detected[0];
    assert_eq!(first.candidate_id, "detected-1");
    let grid = detect_candidate_grid(first);
    assert_eq!(grid.columns, 4);
    assert_eq!(grid.rows, 2);
    assert_eq!(grid.cell, [64, 64]);
    assert_eq!(grid.gap, [0, 0]);
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(
        first.frame_structure.empty_keys.as_deref(),
        Some(&["f07".to_string()][..])
    );
    let sequence = &first.frame_structure.sequences.as_ref().unwrap()[0];
    assert_eq!(sequence.frames.len(), 7);
    assert_eq!(sequence.fps, Some(12.0));
    assert!(!sequence.loop_play);
    assert!(
        first
            .warnings
            .iter()
            .any(|warning| warning.code == "timing_assumed")
    );
    assert_eq!(first.frame_structure_summary.slot_count, 8);
    assert_eq!(first.frame_structure_summary.empty_slot_count, 1);

    // Fully opaque sample D has no transparent content: only single fallback.
    let d = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: SampleCode::D.relative_path().to_string(),
        })
        .expect("detect D");
    assert_eq!(d.candidates.len(), 1);
    assert_eq!(
        d.candidates[0].source_kind,
        FrameStructureCandidateSource::Single
    );
    workspace.stop_core();
}

#[test]
fn detect_atlas_description_and_synthetic_grids() {
    let mut workspace = make_workspace();
    // Synthetic 2x2 grid with transparent gaps and different cell content.
    let mut rgba = empty_rgba(72, 72);
    for row in 0..2u32 {
        for column in 0..2u32 {
            let x = 4 + column * 36;
            let y = 4 + row * 36;
            fill_rect(&mut rgba, 72, x, y, 28, 28, [240, 10, 10, 255]);
            // Distinct transparent notch per cell keeps patterns periodic but not identical.
            fill_rect(&mut rgba, 72, x + 2 + column * 3, y + 2, 6, 6, [0, 0, 0, 0]);
            if row == 1 {
                fill_rect(&mut rgba, 72, x + 16, y + 16, 10, 10, [0, 0, 0, 0]);
            }
        }
    }
    write_png(&workspace.samples_root, "synthetic/grid.png", 72, 72, &rgba);
    // Atlas description sibling for sample D path: create a custom atlas PNG + json.
    let atlas_png = encode_png(64, 32, &{
        let mut pixels = empty_rgba(64, 32);
        fill_rect(&mut pixels, 64, 0, 0, 30, 30, [255, 255, 255, 255]);
        fill_rect(&mut pixels, 64, 34, 0, 30, 30, [200, 200, 200, 255]);
        pixels
    });
    fs::create_dir_all(workspace.samples_root.join("atlas")).unwrap();
    fs::write(workspace.samples_root.join("atlas/desc.png"), &atlas_png).unwrap();
    let atlas_json = json!({
        "frames": [
            {
                "filename": "a",
                "frame": { "x": 0, "y": 0, "w": 30, "h": 30 },
                "rotated": false,
                "trimmed": false,
                "duration": 100
            },
            {
                "filename": "b",
                "frame": { "x": 34, "y": 0, "w": 30, "h": 30 },
                "rotated": false,
                "trimmed": false,
                "duration": 150
            }
        ],
        "meta": {
            "frameTags": [
                { "name": "default", "from": 0, "to": 1, "direction": "forward" }
            ],
            "size": { "w": 64, "h": 32 }
        }
    });
    fs::write(
        workspace.samples_root.join("atlas/desc.json"),
        serde_json::to_vec(&atlas_json).unwrap(),
    )
    .unwrap();
    // Malformed atlas description must be ignored.
    fs::write(
        workspace.samples_root.join("atlas/broken.json"),
        b"{not json",
    )
    .unwrap();
    let broken_png = encode_png(32, 16, &{
        let mut pixels = empty_rgba(32, 16);
        fill_rect(&mut pixels, 32, 0, 0, 10, 10, [1, 2, 3, 255]);
        pixels
    });
    fs::write(workspace.samples_root.join("atlas/broken.png"), &broken_png).unwrap();

    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);

    let desc = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "atlas/desc.png".to_string(),
        })
        .expect("detect desc");
    assert_eq!(desc.candidates[0].candidate_id, "description");
    assert_eq!(
        desc.candidates[0].source_kind,
        FrameStructureCandidateSource::AtlasDescription
    );
    assert_eq!(desc.candidates[0].confidence, 0.95);
    let explicit_frames = desc.candidates[0].frame_structure.frames.as_ref().unwrap();
    assert_eq!(explicit_frames.len(), 2);
    assert_eq!(explicit_frames[0].key, "f00");
    let sequences = desc.candidates[0]
        .frame_structure
        .sequences
        .as_ref()
        .unwrap();
    assert_eq!(sequences[0].name, "default");
    assert_eq!(sequences[0].frames, vec!["f00", "f01"]);
    assert_eq!(sequences[0].frame_durations_ms, Some(vec![100, 150]));
    assert_eq!(sequences[0].fps, None);

    let broken = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "atlas/broken.png".to_string(),
        })
        .expect("detect broken");
    assert!(
        broken
            .candidates
            .iter()
            .all(|candidate| candidate.source_kind
                != FrameStructureCandidateSource::AtlasDescription)
    );

    let grid = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: "synthetic/grid.png".to_string(),
        })
        .expect("detect synthetic");
    let detected = grid
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected synthetic grid");
    let spec = detect_candidate_grid(detected);
    assert_eq!(spec.columns, 2);
    assert_eq!(spec.rows, 2);
    assert_eq!(spec.origin, [0, 0]);
    assert_eq!(spec.cell, [36, 36]);
    assert_eq!(spec.gap, [0, 0]);
    assert!(
        detected
            .warnings
            .iter()
            .any(|warning| warning.code == "timing_assumed")
    );
    workspace.stop_core();
}

#[test]
fn detect_opaque_luminance_grid_without_offsets() {
    let mut workspace = make_workspace();
    // Opaque black-background sheet: regular 3x2 full-image grid, sprites
    // centered with transparent-like black margins and slightly varied shapes.
    let mut pixels = empty_rgba(180, 120);
    for y in 0..120u32 {
        for x in 0..180u32 {
            let index = ((y * 180 + x) * 4) as usize;
            pixels[index..index + 4].copy_from_slice(&[0, 0, 0, 255]);
        }
    }
    for row in 0..2u32 {
        for column in 0..3u32 {
            let x = column * 60 + 12;
            let y = row * 60 + 12;
            fill_rect(
                &mut pixels,
                180,
                x,
                y,
                36,
                36,
                [220, 80 + row as u8 * 30, 40 + column as u8 * 20, 255],
            );
            // Small cutout varies per frame while keeping the sheet periodic.
            fill_rect(
                &mut pixels,
                180,
                x + 8 + column * 4,
                y + 8 + row * 5,
                6,
                6,
                [0, 0, 0, 255],
            );
        }
    }
    write_png(
        &workspace.samples_root,
        "syn/opaque-grid.png",
        180,
        120,
        &pixels,
    );
    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: "syn/opaque-grid.png".to_string(),
        })
        .expect("detect opaque grid");
    let first = result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected opaque grid");
    assert_eq!(first.label, "luminance projection 3x2");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (3, 2));
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(grid.cell, [60, 60]);
    assert_eq!(grid.gap, [0, 0]);
    assert_eq!(first.frame_structure_summary.slot_count, 6);
    workspace.stop_core();
}

// ---------------------------------------------------------------------------
// Replace-content extensions
// ---------------------------------------------------------------------------

#[test]
fn detect_uneven_margins_non_divisible_rows_hold_and_premultiplied() {
    let mut workspace = make_workspace();
    // Uneven margins: 2x2 cells of 20x20, gap 4, margin left 7 / top 5.
    let mut uneven = empty_rgba(80, 56);
    for row in 0..2u32 {
        for column in 0..2u32 {
            fill_rect(
                &mut uneven,
                80,
                7 + column * 24,
                5 + row * 24,
                20,
                20,
                [30 + (column as u8) * 40, 80 + (row as u8) * 50, 120, 255],
            );
        }
    }
    write_png(&workspace.samples_root, "syn/uneven.png", 80, 56, &uneven);

    // Non-divisible: 3x1 cells of 60x64 with gap 4 and 6px margins.
    let mut nondiv = empty_rgba(200, 64);
    for column in 0..3u32 {
        fill_rect(
            &mut nondiv,
            200,
            6 + column * 64,
            0,
            60,
            64,
            [50 + (column as u8) * 50, 100, 150, 255],
        );
    }
    write_png(&workspace.samples_root, "syn/nondiv.png", 200, 64, &nondiv);

    // Direction rows: 2x2 opaque cells with differing corner patterns.
    let mut directions = empty_rgba(64, 64);
    for row in 0..2u32 {
        for column in 0..2u32 {
            let x = 2 + column * 32;
            let y = 2 + row * 32;
            fill_rect(&mut directions, 64, x, y, 28, 28, [180, 180, 180, 255]);
            // Cut a transparent arrow notch pointing in a row/column direction.
            if column == 0 {
                fill_rect(&mut directions, 64, x + 12, y + 4, 4, 10, [0, 0, 0, 0]);
            } else {
                fill_rect(&mut directions, 64, x + 4, y + 12, 10, 4, [0, 0, 0, 0]);
            }
            if row == 1 {
                fill_rect(&mut directions, 64, x + 18, y + 18, 6, 6, [0, 0, 0, 0]);
            }
        }
    }
    write_png(
        &workspace.samples_root,
        "syn/directions.png",
        64,
        64,
        &directions,
    );

    // Trailing hold frames: 4 cells in one row, last two identical content.
    let mut hold = empty_rgba(112, 30);
    let mut cell = empty_rgba(24, 24);
    fill_rect(&mut cell, 24, 2, 2, 20, 20, [220, 100, 40, 255]);
    fill_rect(&mut cell, 24, 8, 8, 8, 8, [10, 20, 200, 255]);
    for index in 0..4u32 {
        let x = 4 + index * 28;
        for y in 0..24u32 {
            for cx in 0..24u32 {
                let src = ((y as usize) * 24 + cx as usize) * 4;
                let dst = (((2 + y) as usize) * 112 + (x + cx) as usize) * 4;
                let mut px = cell[src..src + 4].to_vec();
                if index == 2 || index == 3 {
                    // Last two frames are identical hold frames, still distinct slots.
                    px[0] = 230;
                }
                hold[dst..dst + 4].copy_from_slice(&px);
            }
        }
    }
    write_png(&workspace.samples_root, "syn/hold.png", 112, 30, &hold);

    // Premultiplied-alpha style pixels with semi-transparent content.
    let mut premul = empty_rgba(60, 60);
    for row in 0..2u32 {
        for column in 0..2u32 {
            let x = 4 + column * 28;
            let y = 4 + row * 28;
            for py in 0..24u32 {
                for px in 0..24u32 {
                    let alpha: u8 = if (px + py) % 2 == 0 { 180 } else { 255 };
                    let r = (alpha as u16 * 200 / 255) as u8;
                    let g = (alpha as u16 * 100 / 255) as u8;
                    let b = (alpha as u16 * 50 / 255) as u8;
                    let index = (((y + py) as usize) * 60 + (x + px) as usize) * 4;
                    premul[index..index + 4].copy_from_slice(&[r, g, b, alpha]);
                }
            }
        }
    }
    write_png(&workspace.samples_root, "syn/premul.png", 60, 60, &premul);

    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);

    let uneven_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "syn/uneven.png".to_string(),
        })
        .expect("detect uneven");
    let first = uneven_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected uneven");
    let grid = detect_candidate_grid(first);
    // Offset/gap layouts are no longer emitted as regular grids; only
    // full-image divisions (origin 0, gap 0) are candidates.
    assert_eq!((grid.columns, grid.rows), (1, 2));
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(grid.cell, [80, 28]);
    assert_eq!(grid.gap, [0, 0]);

    let nondiv_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "syn/nondiv.png".to_string(),
        })
        .expect("detect nondiv");
    let first = nondiv_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected nondiv");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (3, 1));
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(grid.cell, [66, 64]);
    assert_eq!(grid.gap, [0, 0]);
    assert_eq!(
        first.frame_structure.sequences.as_ref().unwrap()[0]
            .frames
            .len(),
        3
    );

    let directions_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "syn/directions.png".to_string(),
        })
        .expect("detect directions");
    let first = directions_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected directions");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (2, 2));
    assert_eq!(
        first.frame_structure.sequences.as_ref().unwrap()[0]
            .frames
            .len(),
        4
    );

    let hold_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "syn/hold.png".to_string(),
        })
        .expect("detect hold");
    let first = hold_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected hold");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (4, 1));
    let sequence = &first.frame_structure.sequences.as_ref().unwrap()[0];
    assert_eq!(sequence.frames.len(), 4);
    assert!(sequence.frames.contains(&"f03".to_string()));
    assert!(
        first
            .warnings
            .iter()
            .any(|warning| warning.code == "timing_assumed")
    );

    let premul_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: "syn/premul.png".to_string(),
        })
        .expect("detect premul");
    let first = premul_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected premul");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (2, 2));
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(grid.cell, [30, 30]);
    assert_eq!(grid.gap, [0, 0]);
    workspace.stop_core();
}

#[test]
fn detect_via_upload_session_and_atlas_rotated_trimmed() {
    let mut workspace = make_workspace();
    let mut atlas = empty_rgba(64, 32);
    // Rotated trimmed frame: rect 8x10 -> rotated content 10x8 inside 12x12 canvas.
    fill_rect(&mut atlas, 64, 0, 0, 8, 10, [250, 10, 10, 255]);
    fill_rect(&mut atlas, 64, 16, 0, 9, 9, [10, 250, 10, 255]);
    let atlas_png = encode_png(64, 32, &atlas);
    let atlas_json = json!({
        "frames": [
            {
                "filename": "a",
                "frame": { "x": 0, "y": 0, "w": 8, "h": 10 },
                "rotated": true,
                "trimmed": true,
                "spriteSourceSize": { "x": 1, "y": 2, "w": 10, "h": 8 },
                "sourceSize": { "w": 12, "h": 12 }
            },
            {
                "filename": "b",
                "frame": { "x": 16, "y": 0, "w": 8, "h": 8 },
                "rotated": false,
                "trimmed": false,
                "sourceSize": { "w": 8, "h": 8 }
            }
        ]
    });
    let mut admin = workspace.start_core();
    let session = issue_session(&mut admin, "detector", CapabilityTier::FullContentWrite);
    let other = issue_session(
        &mut admin,
        "other-detector",
        CapabilityTier::FullContentWrite,
    );
    let mut data =
        ApiClient::connect_data(&workspace.runtime, &session.token).expect("data detect");
    let mut other_client =
        ApiClient::connect_data(&workspace.runtime, &other.token).expect("other detect");

    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: None,
                ttl_seconds: None,
            },
            None,
        )
        .expect("upload create");
    upload_chunked(&mut admin, &upload.upload_id, "atlas/rot.png", &atlas_png);
    upload_chunked(
        &mut admin,
        &upload.upload_id,
        "atlas/rot.json",
        serde_json::to_vec(&atlas_json).unwrap().as_slice(),
    );
    // Open upload cannot be used for detection.
    let not_sealed = expect_api_error(data.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "atlas/rot.png".to_string(),
        },
    ));
    assert_eq!(not_sealed.code, ErrorCode::Conflict);
    assert_eq!(
        not_sealed.details.get("reason").and_then(Value::as_str),
        Some("upload_not_sealed")
    );
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal");
    // Non-bound session cannot use the upload, even for read-only detection.
    let hidden = expect_api_error(other_client.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "atlas/rot.png".to_string(),
        },
    ));
    assert_eq!(hidden.code, ErrorCode::NotFound);

    let detected = data
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "atlas/rot.png".to_string(),
        })
        .expect("detect upload");
    assert_eq!(
        detected.candidates[0].source_kind,
        FrameStructureCandidateSource::AtlasDescription
    );
    assert_eq!(detected.candidates[0].candidate_id, "description");
    let spec = &detected.candidates[0].frame_structure;
    assert_eq!(spec.mode, FrameStructureMode::Explicit);
    let frames = spec.frames.as_ref().unwrap();
    assert_eq!(frames[0].rect.unwrap().width, 8);
    assert_eq!(frames[0].rotated, Some(true));
    assert_eq!(
        frames[0].trim,
        Some(Rect {
            x: 1,
            y: 2,
            width: 10,
            height: 8
        })
    );
    assert_eq!(
        frames[0].source_size,
        Some(Size {
            width: 12,
            height: 12
        })
    );
    assert_eq!(frames[1].rotated, None);
    assert_eq!(spec.sequences.as_ref().unwrap()[0].fps, Some(12.0));
    assert!(
        detected.candidates[0]
            .warnings
            .iter()
            .any(|warning| warning.code == "timing_assumed")
    );
    // Rotated/trimmed description also normalizes to a valid summary.
    assert_eq!(detected.candidates[0].frame_structure_summary.slot_count, 2);
    workspace.stop_core();
}
