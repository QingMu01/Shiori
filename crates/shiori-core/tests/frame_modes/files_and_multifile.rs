use super::support::*;
use super::*;

#[test]
fn files_mode_multifile_sequence_atlas_and_bounds() {
    let workspace = make_workspace();
    let seq0 = pattern_rgba(8, 8, 1);
    let seq1 = pattern_rgba(8, 8, 2);
    let mut seq2 = pattern_rgba(8, 8, 3);
    // Make one transparent pixel so per-file facts and preview blending differ.
    seq2[3] = 0;
    let page1 = pattern_rgba(32, 16, 4);
    let page2 = pattern_rgba(16, 16, 5);
    write_png(&workspace.root, "seq/0.png", 8, 8, &seq0);
    write_png(&workspace.root, "seq/1.png", 8, 8, &seq1);
    write_png(&workspace.root, "seq/2.png", 8, 8, &seq2);
    write_png(&workspace.root, "atlas/page1.png", 32, 16, &page1);
    write_png(&workspace.root, "atlas/page2.png", 16, 16, &page2);

    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let mut k0 = frame_spec("k0", None);
    k0.source_file = Some(FileRole::Primary);
    let mut k1 = frame_spec("k1", None);
    k1.source_file = Some(FileRole::Attachment);
    let mut k2 = frame_spec("k2", None);
    k2.source_file = Some(FileRole::Texture);
    let sequence_item = manifest_item(
        "seq/0.png",
        Some(vec![
            FileSpec {
                role: FileRole::Attachment,
                source: "seq/1.png".to_string(),
                name: Some("frame1.png".to_string()),
            },
            FileSpec {
                role: FileRole::Texture,
                source: "seq/2.png".to_string(),
                name: None,
            },
        ]),
        frame_structure(
            FrameStructureMode::Files,
            Some(vec![k0, k1, k2]),
            Some(vec![sequence_spec(
                "default",
                &["k0", "k1", "k2"],
                None,
                Some(vec![50, 75, 125]),
                true,
            )]),
        ),
    );
    let mut p0 = frame_spec(
        "p0",
        Some(Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16,
        }),
    );
    p0.source_file = Some(FileRole::Primary);
    let mut p1 = frame_spec(
        "p1",
        Some(Rect {
            x: 16,
            y: 0,
            width: 16,
            height: 16,
        }),
    );
    p1.source_file = Some(FileRole::Primary);
    let mut p2 = frame_spec("p2", None);
    p2.source_file = Some(FileRole::Attachment);
    let atlas_item = manifest_item(
        "atlas/page1.png",
        Some(vec![FileSpec {
            role: FileRole::Attachment,
            source: "atlas/page2.png".to_string(),
            name: None,
        }]),
        frame_structure(
            FrameStructureMode::Files,
            Some(vec![p0, p1, p2]),
            Some(vec![sequence_spec(
                "default",
                &["p0", "p1", "p2"],
                Some(8.0),
                None,
                true,
            )]),
        ),
    );
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![sequence_item, atlas_item],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("files plan");
    assert_eq!(plan.success_count, 2, "{:?}", plan.items);
    let seq_draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(seq_draft.file_refs.len(), 3);
    assert_eq!(seq_draft.file_refs[1].name, "frame1.png");
    assert_eq!(seq_draft.file_refs[2].name, "2.png");
    assert_eq!(
        seq_draft.file_refs[2]
            .technical_facts
            .as_ref()
            .unwrap()
            .transparent_pixel_count,
        1
    );
    let atlas_draft = plan.items[1].draft.as_ref().unwrap();
    assert_eq!(atlas_draft.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(
        atlas_draft.frame_map.frames[2].rect,
        Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16
        }
    );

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
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let seq_asset_id = result.items[0].asset_id.clone().unwrap();
    let atlas_asset_id = result.items[1].asset_id.clone().unwrap();

    let seq_asset = get_asset(&mut admin, &seq_asset_id);
    let seq_version = &seq_asset.version;
    assert_eq!(seq_version.file_refs.len(), 3);
    assert_eq!(seq_version.file_refs[0].role, FileRole::Primary);
    assert_eq!(seq_version.file_refs[0].name, "0.png");
    assert_eq!(seq_version.file_refs[1].role, FileRole::Attachment);
    assert_eq!(seq_version.file_refs[1].name, "frame1.png");
    assert_eq!(seq_version.file_refs[2].role, FileRole::Texture);
    assert_eq!(seq_version.file_refs[2].name, "2.png");
    let seq0_facts = seq_version.file_refs[0].technical_facts.as_ref().unwrap();
    assert_eq!(seq0_facts.source_width, 8);
    assert_eq!(seq0_facts.source_height, 8);
    assert_eq!(seq0_facts.transparent_pixel_count, 0);
    let seq2_facts = seq_version.file_refs[2].technical_facts.as_ref().unwrap();
    assert_eq!(seq2_facts.transparent_pixel_count, 1);
    assert!(!seq2_facts.is_fully_opaque);
    assert_eq!(seq_version.technical_facts, *seq0_facts);
    assert_eq!(seq_version.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(seq_version.frame_map.frames.len(), 3);
    assert_eq!(
        seq_version.frame_map.frames[1].source_file,
        FileRole::Attachment
    );
    assert_eq!(
        seq_version.frame_map.frames[1].rect,
        Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8
        }
    );
    assert_eq!(seq_version.frame_structure_summary.cell_width, Some(8));
    assert_eq!(seq_version.frame_structure_summary.cell_height, Some(8));
    assert_eq!(
        seq_version.sequences[0].frame_durations_ms,
        Some(vec![50, 75, 125])
    );
    assert_eq!(seq_version.sequences[0].fps, None);
    assert_eq!(
        seq_version.frame_structure_summary.total_duration_ms,
        Some(250.0)
    );

    let seq_bytes = [
        fs::read(workspace.root.join("seq/0.png")).unwrap(),
        fs::read(workspace.root.join("seq/1.png")).unwrap(),
        fs::read(workspace.root.join("seq/2.png")).unwrap(),
    ];
    let roles = [FileRole::Primary, FileRole::Attachment, FileRole::Texture];
    let names = ["0.png", "frame1.png", "2.png"];
    for (index, role) in roles.iter().enumerate() {
        let content = admin
            .content_read(&ContentReadParams {
                ordinal: None,
                asset_id: seq_asset_id.clone(),
                version_id: None,
                file_role: Some(*role),
                offset: None,
                max_bytes: None,
            })
            .expect("content.read role");
        assert_eq!(content.file_role, *role);
        assert_eq!(content.name, names[index]);
        assert_eq!(
            content.sha256,
            shiori_core::process::auth::sha256_hex(&seq_bytes[index])
        );
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&content.data_base64)
            .unwrap();
        assert_eq!(decoded, seq_bytes[index]);
    }
    let missing_role = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        asset_id: seq_asset_id.clone(),
        version_id: None,
        file_role: Some(FileRole::Other),
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(missing_role.code, ErrorCode::NotFound);

    let seq_manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: seq_asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("sequence filmstrip");
    assert_eq!(seq_manifest.frames.len(), 3);
    assert_eq!(seq_manifest.frames[0].time_ms, Some(0.0));
    assert_eq!(seq_manifest.frames[1].time_ms, Some(50.0));
    assert_eq!(seq_manifest.frames[2].time_ms, Some(125.0));
    assert_eq!(seq_manifest.frames[0].source_file, Some(FileRole::Primary));
    assert_eq!(
        seq_manifest.frames[1].source_file,
        Some(FileRole::Attachment)
    );
    assert_eq!(seq_manifest.frames[2].source_file, Some(FileRole::Texture));
    assert_eq!(
        seq_manifest.frames[0].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq0)
    );
    assert_eq!(
        seq_manifest.frames[1].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq1)
    );
    assert_eq!(
        seq_manifest.frames[2].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq2)
    );
    let seq_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: seq_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read sequence filmstrip");
    let seq_png = base64::engine::general_purpose::STANDARD
        .decode(&seq_read.data_base64)
        .unwrap();
    let (sw, _sh, seq_png_rgba) = decode_png_rgba(&seq_png);
    assert_eq!(
        pixel_at(
            &seq_png_rgba,
            sw,
            seq_manifest.frames[0].preview_rect.x,
            seq_manifest.frames[0].preview_rect.y
        ),
        pixel_at(&seq0, 8, 0, 0)
    );
    assert_eq!(
        pixel_at(
            &seq_png_rgba,
            sw,
            seq_manifest.frames[2].preview_rect.x,
            seq_manifest.frames[2].preview_rect.y
        ),
        [0x20, 0x20, 0x20, 255]
    );

    assert_atlas_attachment_preview(&mut admin, &atlas_asset_id, &page1, &page2);
    // Per-file bounds validation for files mode.
    let mut bad = frame_spec(
        "bad",
        Some(Rect {
            x: 8,
            y: 8,
            width: 16,
            height: 16,
        }),
    );
    bad.source_file = Some(FileRole::Attachment);
    let invalid_plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest {
                    items: vec![manifest_item(
                        "atlas/page1.png",
                        Some(vec![FileSpec {
                            role: FileRole::Attachment,
                            source: "atlas/page2.png".to_string(),
                            name: None,
                        }]),
                        frame_structure(
                            FrameStructureMode::Files,
                            Some(vec![bad]),
                            Some(vec![sequence_spec(
                                "default",
                                &["bad"],
                                Some(5.0),
                                None,
                                false,
                            )]),
                        ),
                    )],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("bounds plan");
    let error = invalid_plan.items[0].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("frame_out_of_bounds"));
    assert_eq!(error.details["source_file"], json!("attachment"));
    assert_eq!(error.details["source_width"], json!(16));
    assert_eq!(error.details["source_height"], json!(16));
    assert_eq!(error.details["frame_key"], json!("bad"));

    proc.stop();
}

#[test]
fn multifile_repeated_role_ordinals_content_preview_and_replace() {
    let workspace = make_workspace();
    let rgba_files: Vec<Vec<u8>> = (0..8u32)
        .map(|index| {
            let mut rgba = pattern_rgba(8, 8, 100 + index);
            if index > 0 {
                // One transparent pixel distinguishes per-file facts.
                rgba[3] = 0;
            }
            rgba
        })
        .collect();
    let png_files: Vec<Vec<u8>> = rgba_files
        .iter()
        .map(|rgba| encode_png(8, 8, rgba))
        .collect();
    for (index, bytes) in png_files.iter().enumerate() {
        let relative = format!("multi/{index}.png");
        let path = workspace.root.join(&relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let (mut proc, mut admin) =
        start_core_default(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let mut frames = Vec::new();
    for index in 0..8u32 {
        let mut frame = frame_spec(
            &format!("f{index:02}"),
            Some(Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }),
        );
        if index == 0 {
            frame.source_file = Some(FileRole::Primary);
        } else {
            frame.source_file = Some(FileRole::Attachment);
            let ordinal = index - 1;
            if ordinal > 0 {
                frame.source_file_ordinal = Some(ordinal);
            }
        }
        frames.push(frame);
    }
    let files_specs: Vec<FileSpec> = (1..8u32)
        .map(|index| FileSpec {
            role: FileRole::Attachment,
            source: format!("multi/{index}.png"),
            name: Some(format!("frame{index}.png")),
        })
        .collect();
    let sequence = sequence_spec(
        "default",
        &["f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07"],
        Some(10.0),
        None,
        false,
    );
    let item = manifest_item(
        "multi/0.png",
        Some(files_specs),
        frame_structure(
            FrameStructureMode::Explicit,
            Some(frames),
            Some(vec![sequence]),
        ),
    );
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
        .expect("multi plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(draft.file_refs.len(), 8);
    assert_eq!(draft.file_refs[0].role, FileRole::Primary);
    assert_eq!(draft.file_refs[0].ordinal, 0);
    assert_eq!(draft.file_refs[0].name, "0.png");
    for (index, file_ref) in draft.file_refs.iter().enumerate().skip(1) {
        assert_eq!(file_ref.role, FileRole::Attachment);
        assert_eq!(file_ref.ordinal, (index - 1) as u32);
        assert_eq!(file_ref.name, format!("frame{index}.png"));
        let facts = file_ref.technical_facts.as_ref().unwrap();
        assert_eq!(
            facts.sha256,
            shiori_core::process::auth::sha256_hex(&png_files[index])
        );
        assert_eq!(facts.source_width, 8);
        assert_eq!(facts.source_height, 8);
        assert_eq!(facts.transparent_pixel_count, 1);
        assert!(!facts.is_fully_opaque);
    }
    for (index, frame) in draft.frame_map.frames.iter().enumerate() {
        assert_eq!(frame.key, format!("f{index:02}"));
        if index == 0 {
            assert_eq!(frame.source_file, FileRole::Primary);
            assert_eq!(frame.source_file_ordinal, 0);
        } else {
            assert_eq!(frame.source_file, FileRole::Attachment);
            assert_eq!(frame.source_file_ordinal, (index - 1) as u32);
        }
    }
    assert_eq!(draft.frame_structure_summary.slot_count, 8);
    assert_eq!(draft.frame_structure_summary.playback_frame_count, Some(8));

    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("multi commit")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let version_id = result.items[0].version_id.clone().unwrap();
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(asset.version.file_refs.len(), 8);
    assert_eq!(asset.version.file_refs[0].role, FileRole::Primary);
    assert_eq!(asset.version.file_refs[0].ordinal, 0);
    for (index, file_ref) in asset.version.file_refs.iter().enumerate().skip(1) {
        assert_eq!(file_ref.role, FileRole::Attachment);
        assert_eq!(file_ref.ordinal, (index - 1) as u32);
        assert_eq!(
            file_ref.technical_facts.as_ref().unwrap().sha256,
            shiori_core::process::auth::sha256_hex(&png_files[index])
        );
    }

    // content.read resolves each (role, ordinal) pair.
    for (index, file_png) in png_files.iter().enumerate() {
        let (role, ordinal) = if index == 0 {
            (FileRole::Primary, 0)
        } else {
            (FileRole::Attachment, (index - 1) as u32)
        };
        let content = admin
            .content_read(&ContentReadParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                file_role: Some(role),
                ordinal: Some(ordinal),
                offset: None,
                max_bytes: None,
            })
            .expect("content.read ordinal");
        assert_eq!(content.file_role, role);
        assert_eq!(content.ordinal, ordinal);
        assert_eq!(
            content.name,
            if index == 0 {
                "0.png".to_string()
            } else {
                format!("frame{index}.png")
            }
        );
        assert_eq!(
            content.sha256,
            shiori_core::process::auth::sha256_hex(file_png)
        );
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&content.data_base64)
                .unwrap(),
            *file_png
        );
    }
    for (role, ordinal) in [(FileRole::Attachment, 7u32), (FileRole::Primary, 1u32)] {
        let error = expect_api_error(admin.content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            file_role: Some(role),
            ordinal: Some(ordinal),
            offset: None,
            max_bytes: None,
        }));
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.details.is_empty());
    }

    let preview = admin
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
        .expect("multi filmstrip");
    assert_eq!(preview.frames.len(), 8);
    for (index, frame) in preview.frames.iter().enumerate() {
        assert_eq!(frame.frame_key, format!("f{index:02}"));
        assert_eq!(frame.time_ms, Some(index as f64 * 100.0));
        if index == 0 {
            assert_eq!(frame.source_file, Some(FileRole::Primary));
            assert_eq!(frame.source_file_ordinal, 0);
        } else {
            assert_eq!(frame.source_file, Some(FileRole::Attachment));
            assert_eq!(frame.source_file_ordinal, (index - 1) as u32);
        }
        assert_eq!(
            frame.pixel_sha256,
            shiori_core::process::auth::sha256_hex(&rgba_files[index])
        );
    }
    let blob_sha_ordinal1 = shiori_core::process::auth::sha256_hex(&png_files[2]);
    let expected_fp_text = format!(
        "shiori-frame-fingerprint-v1\n{blob_sha_ordinal1}\n{version_id}\nf02\nx=0;y=0;width=8;height=8\ndefault\nf00,f01,f02,f03,f04,f05,f06,f07\n10.000\nfalse\nsource_file_ordinal=1"
    );
    assert_eq!(
        preview.frames[2].fingerprint,
        format!(
            "fp1_{}",
            shiori_core::process::auth::sha256_hex(expected_fp_text.as_bytes())
        )
    );
    let expected_fp_ordinal0 = format!(
        "shiori-frame-fingerprint-v1\n{}\n{version_id}\nf01\nx=0;y=0;width=8;height=8\ndefault\nf00,f01,f02,f03,f04,f05,f06,f07\n10.000\nfalse",
        shiori_core::process::auth::sha256_hex(&png_files[1])
    );
    assert_eq!(
        preview.frames[1].fingerprint,
        format!(
            "fp1_{}",
            shiori_core::process::auth::sha256_hex(expected_fp_ordinal0.as_bytes())
        )
    );
    let preview_again = admin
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
        .expect("multi filmstrip again");
    assert_eq!(preview_again.preview_id, preview.preview_id);
    assert_eq!(preview_again.frames, preview.frames);
    let preview_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read multi filmstrip");
    let png = base64::engine::general_purpose::STANDARD
        .decode(&preview_read.data_base64)
        .unwrap();
    let (png_width, _png_height, png_rgba) = decode_png_rgba(&png);
    for (index, frame) in preview.frames.iter().enumerate() {
        let expected = pixel_at(&rgba_files[index], 8, 1, 1);
        assert_eq!(
            pixel_at(
                &png_rgba,
                png_width,
                frame.preview_rect.x + 1,
                frame.preview_rect.y + 1
            ),
            expected,
            "filmstrip cell {index}"
        );
    }

    assert_multifile_replace_preserves_old_version(
        &mut admin,
        &workspace,
        &root_id,
        &asset_id,
        &version_id,
    );
    // Old version remains fully readable.
    let old_content = admin
        .content_read(&ContentReadParams {
            asset_id,
            version_id: Some(version_id),
            file_role: Some(FileRole::Attachment),
            ordinal: Some(6),
            offset: None,
            max_bytes: None,
        })
        .expect("old version ordinal 6");
    assert_eq!(
        old_content.sha256,
        shiori_core::process::auth::sha256_hex(&png_files[7])
    );

    proc.stop();
}

fn assert_atlas_attachment_preview(
    admin: &mut ApiClient,
    atlas_asset_id: &str,
    page1: &[u8],
    page2: &[u8],
) {
    let atlas_asset = get_asset(admin, atlas_asset_id);
    let atlas_version = &atlas_asset.version;
    assert_eq!(atlas_version.file_refs.len(), 2);
    assert_eq!(atlas_version.file_refs[1].role, FileRole::Attachment);
    assert_eq!(atlas_version.frame_map.frames.len(), 3);
    assert_eq!(
        atlas_version.frame_map.frames[2].source_file,
        FileRole::Attachment
    );
    assert_eq!(
        atlas_version.frame_map.frames[2].rect,
        Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16
        }
    );
    let atlas_manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: atlas_asset_id.to_owned(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("atlas filmstrip");
    assert_eq!(atlas_manifest.frames.len(), 3);
    assert_eq!(
        atlas_manifest.frames[0].pixel_sha256,
        raw_crop_sha256(
            page1,
            32,
            Rect {
                x: 0,
                y: 0,
                width: 16,
                height: 16
            }
        )
    );
    assert_eq!(
        atlas_manifest.frames[1].pixel_sha256,
        raw_crop_sha256(
            page1,
            32,
            Rect {
                x: 16,
                y: 0,
                width: 16,
                height: 16
            }
        )
    );
    assert_eq!(
        atlas_manifest.frames[2].pixel_sha256,
        shiori_core::process::auth::sha256_hex(page2)
    );
    assert_eq!(
        atlas_manifest.frames[2].source_file,
        Some(FileRole::Attachment)
    );
    let atlas_frame_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: atlas_asset_id.to_owned(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("p2".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("atlas attachment frame preview");
    assert_eq!(
        atlas_frame_preview.frames[0].pixel_sha256,
        shiori_core::process::auth::sha256_hex(page2)
    );
    let atlas_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: atlas_frame_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read attachment frame");
    let atlas_png = base64::engine::general_purpose::STANDARD
        .decode(&atlas_read.data_base64)
        .unwrap();
    let (aw, _ah, atlas_png_rgba) = decode_png_rgba(&atlas_png);
    let rect = atlas_frame_preview.frames[0].preview_rect;
    assert_eq!(
        pixel_at(&atlas_png_rgba, aw, rect.x, rect.y),
        pixel_at(page2, 16, 0, 0)
    );
}

fn assert_multifile_replace_preserves_old_version(
    admin: &mut ApiClient,
    workspace: &Workspace,
    root_id: &str,
    asset_id: &str,
    version_id: &str,
) {
    // replace_content multi-file with repeated attachment roles/ordinals.
    let rep_rgba: Vec<Vec<u8>> = (0..4u32)
        .map(|index| pattern_rgba(8, 8, 200 + index))
        .collect();
    let rep_png: Vec<Vec<u8>> = rep_rgba.iter().map(|rgba| encode_png(8, 8, rgba)).collect();
    for (index, bytes) in rep_png.iter().enumerate() {
        let path = workspace.root.join(format!("rep/{index}.png"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let mut rep_frames = Vec::new();
    for (index, key) in ["r0", "r1", "r2", "r3"].iter().enumerate() {
        let mut frame = frame_spec(
            key,
            Some(Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }),
        );
        if index == 0 {
            frame.source_file = Some(FileRole::Primary);
        } else {
            frame.source_file = Some(FileRole::Attachment);
            if index > 1 {
                frame.source_file_ordinal = Some((index - 1) as u32);
            }
        }
        rep_frames.push(frame);
    }
    let rep_files = vec![
        FileSpec {
            role: FileRole::Attachment,
            source: "rep/1.png".to_string(),
            name: Some("r1.png".to_string()),
        },
        FileSpec {
            role: FileRole::Attachment,
            source: "rep/2.png".to_string(),
            name: Some("r2.png".to_string()),
        },
        FileSpec {
            role: FileRole::Attachment,
            source: "rep/3.png".to_string(),
            name: Some("r3.png".to_string()),
        },
    ];
    let replace_structure = frame_structure(
        FrameStructureMode::Explicit,
        Some(rep_frames),
        Some(vec![sequence_spec(
            "default",
            &["r0", "r1", "r2", "r3"],
            Some(20.0),
            None,
            false,
        )]),
    );
    let mut replace_params = ReplaceContentParams {
        asset_id: asset_id.to_owned(),
        expected_version: version_id.to_owned(),
        root_id: Some(root_id.to_owned()),
        source: "rep/0.png".to_string(),
        files: Some(rep_files),
        frame_structure: Some(replace_structure),
        dry_run: Some(true),
        upload_id: None,
        reuse_frame_structure: None,
    };
    let dry = admin
        .assets_replace_content(&replace_params, None)
        .expect("replace dry");
    let plan_version = dry.plan.as_ref().expect("plan");
    assert_eq!(plan_version.file_refs.len(), 4);
    assert_eq!(plan_version.file_refs[0].role, FileRole::Primary);
    assert_eq!(plan_version.file_refs[0].ordinal, 0);
    for (offset, file_ref) in plan_version.file_refs.iter().skip(1).enumerate() {
        assert_eq!(file_ref.role, FileRole::Attachment);
        assert_eq!(file_ref.ordinal, offset as u32);
    }
    assert_eq!(
        plan_version
            .frame_map
            .frames
            .iter()
            .map(|frame| frame.source_file_ordinal)
            .collect::<Vec<_>>(),
        vec![0, 0, 1, 2]
    );
    replace_params.dry_run = Some(false);
    let applied = admin
        .assets_replace_content(&replace_params, Some("multi-replace"))
        .expect("replace apply");
    assert_eq!(applied.previous_version_id, version_id);
    let new_version_id = applied.new_version_id.to_owned().unwrap();
    let new_version = applied.version.as_ref().expect("new version");
    assert_eq!(new_version.file_refs.len(), 4);
    for (offset, file_ref) in new_version.file_refs.iter().skip(1).enumerate() {
        assert_eq!(file_ref.role, FileRole::Attachment);
        assert_eq!(file_ref.ordinal, offset as u32);
    }
    let content = admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.to_owned(),
            version_id: Some(new_version_id.to_owned()),
            file_role: Some(FileRole::Attachment),
            ordinal: Some(2),
            offset: None,
            max_bytes: None,
        })
        .expect("read replaced ordinal 2");
    assert_eq!(content.ordinal, 2);
    assert_eq!(content.name, "r3.png");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&content.data_base64)
            .unwrap(),
        rep_png[3]
    );
    let new_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.to_owned(),
            version_id: Some(new_version_id.to_owned()),
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("new multi filmstrip");
    assert_eq!(new_preview.frames.len(), 4);
    for (index, frame) in new_preview.frames.iter().enumerate() {
        assert_eq!(
            frame.pixel_sha256,
            shiori_core::process::auth::sha256_hex(&rep_rgba[index])
        );
    }
}
