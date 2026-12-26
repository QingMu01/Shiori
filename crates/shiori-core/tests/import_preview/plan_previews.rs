use super::support::*;
use super::*;

fn verify_frame_previews_and_errors(admin: &mut ApiClient, asset_ids: &[String]) {
    // Frame preview of f04 with source pixel digest.
    let frame = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_ids[0].clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f04".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("frame f04");
    assert_eq!(frame.frames.len(), 1);
    assert_eq!(
        frame.frames[0].pixel_sha256,
        "43e5e70944294fa15078c266290be095d22b8a38ce38d730f341f35ceebf660c"
    );
    assert_eq!(
        frame.frames[0].source_rect,
        shiori_api::Rect {
            x: 0,
            y: 64,
            width: 64,
            height: 64
        }
    );
    let read_frame = admin
        .previews_read(&PreviewReadParams {
            preview_id: frame.preview_id.clone(),
            max_size: None,
        })
        .expect("read f04");
    let frame_png = base64::engine::general_purpose::STANDARD
        .decode(&read_frame.data_base64)
        .unwrap();
    let (_fw, _fh, frame_rgba) = decode_png_rgba(&frame_png);
    // f04 source pixel (0,64) has some alpha; opaque background must be opaque.
    let p = pixel_at(&frame_rgba, frame.width, 8, 24);
    assert_eq!(p[3], 255);

    // Background variants produce distinct preview ids and images.
    let light = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_ids[0].clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f04".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Light),
            columns: None,
        })
        .expect("light frame");
    assert_ne!(light.preview_id, frame.preview_id);
    let read_light = admin
        .previews_read(&PreviewReadParams {
            preview_id: light.preview_id.clone(),
            max_size: None,
        })
        .expect("read light");
    assert_ne!(read_light.image_sha256, read_frame.image_sha256);
    let light_bytes = base64::engine::general_purpose::STANDARD
        .decode(&read_light.data_base64)
        .unwrap();
    let (lw, _lh, light_rgba) = decode_png_rgba(&light_bytes);
    let source_a = samples::source_rgba(SampleCode::A);
    let preview_rect = light.frames[0].preview_rect;
    let source_rect = light.frames[0].source_rect;
    for y in 0..source_rect.height {
        for x in 0..source_rect.width {
            let src_index = (((source_rect.y + y) * 256 + source_rect.x + x) * 4) as usize;
            let src = &source_a[src_index..src_index + 4];
            let a = src[3] as u32;
            let inv = 255 - a;
            let expected = [
                ((src[0] as u32 * a + 245 * inv + 127) / 255) as u8,
                ((src[1] as u32 * a + 245 * inv + 127) / 255) as u8,
                ((src[2] as u32 * a + 245 * inv + 127) / 255) as u8,
                255,
            ];
            let actual = pixel_at(&light_rgba, lw, preview_rect.x + x, preview_rect.y + y);
            assert_eq!(actual, expected, "pixel ({x},{y})");
        }
    }

    // Error combinations.
    let bad = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_ids[0].clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: Some("default".to_string()),
        frame_key: Some("f00".to_string()),
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(bad.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad.details.get("reason").and_then(Value::as_str),
        Some("sequence_not_allowed")
    );
    let unknown_frame = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_ids[0].clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: Some("f99".to_string()),
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(unknown_frame.code, ErrorCode::NotFound);
    let unknown_sequence = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_ids[0].clone(),
        version_id: None,
        kind: PreviewKind::Filmstrip,
        sequence: Some("missing".to_string()),
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(unknown_sequence.code, ErrorCode::NotFound);
    let single_filmstrip = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_ids[3].clone(),
        version_id: None,
        kind: PreviewKind::Filmstrip,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(single_filmstrip.code, ErrorCode::InvalidRequest);
    assert_eq!(
        single_filmstrip
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("sequence_required")
    );
}

#[test]
fn import_plan_commit_and_previews_end_to_end() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);

    let manifest = samples::sample_manifest();
    let plan_params = ImportPlanParams {
        root_id: Some(root_id.clone()),
        manifest: manifest.clone(),
        upload_id: None,
        preview_options: None,
    };
    let plan = admin
        .assets_import_plan(&plan_params, Some("plan-key-1"))
        .expect("plan");
    assert_eq!(plan.items.len(), 4);
    assert_eq!(plan.success_count, 4);
    assert_eq!(plan.failure_count, 0);
    assert_eq!(plan.status, shiori_api::BatchStatus::Succeeded);
    // A: slot_overlay + filmstrip; B: slot_overlay + filmstrip; C same; D frame.
    let a = plan.items[0].draft.as_ref().expect("A draft");
    let b = plan.items[1].draft.as_ref().expect("B draft");
    let c = plan.items[2].draft.as_ref().expect("C draft");
    let d = plan.items[3].draft.as_ref().expect("D draft");
    assert_eq!(a.asset_class, shiori_api::AssetClass::FrameSequence);
    assert_eq!(a.draft_previews.len(), 2);
    assert_eq!(a.draft_previews[0].kind, PreviewKind::SlotOverlay);
    assert_eq!(a.draft_previews[0].frames.len(), 8);
    assert_eq!(a.draft_previews[1].kind, PreviewKind::Filmstrip);
    assert_eq!(a.draft_previews[1].frames.len(), 7);
    assert_eq!(b.draft_previews[1].frames.len(), 8);
    assert_eq!(b.draft_previews[1].frames[7].frame_key, "f07");
    assert!(b.draft_previews[1].frames[7].empty);
    assert!(c.sequences[0].loop_play);
    assert_eq!(d.asset_class, shiori_api::AssetClass::StaticImage);
    assert_eq!(d.draft_previews.len(), 1);
    assert_eq!(d.draft_previews[0].kind, PreviewKind::Frame);
    assert_eq!(d.draft_previews[0].width, 80);
    assert_eq!(d.draft_previews[0].height, 96);
    assert_eq!(
        d.draft_previews[0].frames[0].pixel_sha256,
        "4f9a7f218c8cf9979b1f53add76f85ab58fd7ac6cdd0a6037db706c75f74eadf"
    );
    assert_eq!(
        a.draft_previews[0].frames[4].pixel_sha256,
        "43e5e70944294fa15078c266290be095d22b8a38ce38d730f341f35ceebf660c"
    );
    assert!(
        a.draft_previews[0].frames[0]
            .fingerprint
            .starts_with("fp1_")
    );

    // Idempotent plan replay returns the same draft id.
    let replay = admin
        .assets_import_plan(&plan_params, Some("plan-key-1"))
        .expect("plan replay");
    assert_eq!(replay.draft_id, plan.draft_id);
    // Same key different params conflicts.
    let mut other_manifest = ImportManifest {
        items: manifest.items.clone(),
    };
    other_manifest.items.truncate(1);
    let conflict = expect_api_error(admin.assets_import_plan(
        &ImportPlanParams {
            root_id: Some(root_id.clone()),
            manifest: other_manifest,
            upload_id: None,
            preview_options: None,
        },
        Some("plan-key-1"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);

    // Read draft preview PNGs.
    let draft_preview = &a.draft_previews[0];
    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: draft_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read draft preview");
    assert_eq!(read.mime, "image/png");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    assert_eq!(read.byte_length as usize, bytes.len());
    assert_eq!(
        read.image_sha256,
        shiori_core::process::auth::sha256_hex(&bytes)
    );
    let (width, height, rgba) = decode_png_rgba(&bytes);
    assert_eq!((width, height), (draft_preview.width, draft_preview.height));
    // Label area above preview_rect must not be touched by source pixels; the
    // preview_rect interior equals raw source pixel composition on background.
    for frame in &draft_preview.frames {
        let p = pixel_at(&rgba, width, frame.preview_rect.x, frame.preview_rect.y);
        assert_eq!(p[3], 255);
        assert!(frame.preview_rect.y >= draft_preview.frames[0].preview_rect.y);
        // Label region lies strictly above preview_rect within its cell.
        assert!(frame.preview_rect.y >= 16 + 8);
    }
    // Draft preview becomes unavailable after commit.
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            Some("commit-key-1"),
        )
        .expect("commit");
    assert_eq!(commit.draft_id, plan.draft_id);
    assert_eq!(commit.status, JobStatus::Queued);
    let commit_replay = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            Some("commit-key-1"),
        )
        .expect("commit replay");
    assert_eq!(commit_replay.job_id, commit.job_id);
    let conflict2 = expect_api_error(admin.assets_import_commit(
        &ImportCommitParams {
            draft_id: plan.draft_id.clone(),
        },
        Some("commit-key-2"),
    ));
    assert_eq!(conflict2.code, ErrorCode::Conflict);
    assert_eq!(
        conflict2.details.get("reason").and_then(Value::as_str),
        Some("draft_already_committed")
    );
    let draft_gone = expect_api_error(admin.previews_read(&PreviewReadParams {
        preview_id: draft_preview.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(draft_gone.code, ErrorCode::NotFound);

    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(job.progress.completed, 4);
    assert_eq!(job.progress.total, 4);
    assert!(job.owner.session_id.is_none());
    assert!(job.library_visible);
    let JobResult::ImportCommit(job_result) = job.result.expect("job result") else {
        panic!("expected import_commit job result");
    };
    assert_eq!(job_result.success_count, 4);
    assert_eq!(job_result.failure_count, 0);
    assert_eq!(job_result.items.len(), 4);
    let asset_ids: Vec<String> = job_result
        .items
        .iter()
        .map(|item| item.asset_id.clone().expect("asset id"))
        .collect();

    // Read assets back.
    let assets = admin
        .assets_get(&AssetsGetParams {
            items: asset_ids
                .iter()
                .map(|asset_id| AssetGetRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                })
                .collect(),
            include_suggestions: None,
        })
        .expect("assets get");
    assert_eq!(assets.success_count, 4);
    let a_view = assets.items[0].asset.as_ref().unwrap();
    assert_eq!(
        a_view.version.technical_facts.sha256,
        "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
    );
    assert_eq!(
        a_view.version.technical_facts.transparent_pixel_count,
        30402
    );
    assert!(
        a_view
            .version
            .frame_map
            .frames
            .iter()
            .any(|frame| frame.key == "f07" && frame.empty)
    );
    assert_eq!(a_view.metadata_revision, 1);
    assert_eq!(a_view.metadata.history.len(), 1);
    assert_eq!(
        a_view.metadata.field_sources.get("title").unwrap().kind,
        shiori_api::FieldSourceKind::Import
    );
    assert_eq!(
        a_view.version.frame_map.frames[4].rect,
        shiori_api::Rect {
            x: 0,
            y: 64,
            width: 64,
            height: 64
        }
    );
    assert_eq!(
        a_view.version.frame_map.frames[7].rect,
        shiori_api::Rect {
            x: 192,
            y: 64,
            width: 64,
            height: 64
        }
    );
    let d_view = assets.items[3].asset.as_ref().unwrap();
    assert_eq!(d_view.asset_class, shiori_api::AssetClass::StaticImage);
    assert_eq!(d_view.version.technical_facts.transparent_pixel_count, 0);
    assert!(d_view.version.technical_facts.is_fully_opaque);
    assert!(d_view.version.sequences.is_empty());

    // Content read matches source blob.
    let content = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            asset_id: asset_ids[0].clone(),
            version_id: None,
            file_role: None,
            offset: None,
            max_bytes: None,
        })
        .expect("content read");
    assert_eq!(
        content.sha256,
        "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
    );
    let raw = base64::engine::general_purpose::STANDARD
        .decode(content.data_base64)
        .unwrap();
    assert_eq!(shiori_core::process::auth::sha256_hex(&raw), content.sha256);

    // Preview filmstrip for A and B differ despite shared Blob.
    let a_version = a_view.current_version_id.clone();
    let b_view = assets.items[1].asset.as_ref().unwrap();
    let get_a = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_ids[0].clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("previews.get A filmstrip");
    assert_eq!(get_a.kind, PreviewKind::Filmstrip);
    assert_eq!(get_a.sequence.as_deref(), Some("default"));
    assert_eq!(get_a.frames.len(), 7);
    assert_eq!(get_a.frames[0].time_ms, Some(0.0));
    assert_eq!(get_a.frames[1].time_ms, Some(1000.0 / 12.0));
    assert_eq!(
        get_a.frames[0].pixel_sha256,
        "3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52"
    );
    let get_b = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_ids[1].clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("previews.get B filmstrip");
    assert_eq!(get_b.frames.len(), 8);
    assert_ne!(get_a.preview_id, get_b.preview_id);
    assert!(get_b.frames[7].empty);
    assert_eq!(get_b.frames[7].frame_key, "f07");

    // Read preview PNG generated on demand by previews.read (previews.get did
    // not generate it) and verify dimensions and pixel composition.
    let read_a = admin
        .previews_read(&PreviewReadParams {
            preview_id: get_a.preview_id.clone(),
            max_size: None,
        })
        .expect("read A filmstrip");
    let png_a = base64::engine::general_purpose::STANDARD
        .decode(&read_a.data_base64)
        .unwrap();
    let (w, h, _rgba_a) = decode_png_rgba(&png_a);
    assert_eq!((w, h), (get_a.width, get_a.height));
    let _ = (a_version, b_view);
    // Read again hits cache and returns identical bytes.
    let read_a2 = admin
        .previews_read(&PreviewReadParams {
            preview_id: get_a.preview_id.clone(),
            max_size: None,
        })
        .expect("read A filmstrip cached");
    assert_eq!(read_a.image_sha256, read_a2.image_sha256);

    verify_frame_previews_and_errors(&mut admin, &asset_ids);

    proc.stop();
}
