use super::support::*;
use super::*;

#[test]
fn non_default_named_sequence_previews_and_cache_keys() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);

    let mut item = samples::sample_manifest_item(SampleCode::A);
    item.frame_structure = Some(FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(samples::grid_spec()),
        empty_keys: Some(vec![samples::ATLAS_EMPTY_KEY.to_string()]),
        frames: None,
        sequences: Some(vec![
            SequenceSpec {
                name: "default".to_string(),
                frames: samples::atlas_sequence_frames(false),
                fps: Some(samples::ATLAS_FPS),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
            SequenceSpec {
                name: "short".to_string(),
                frames: vec!["f04".to_string(), "f05".to_string()],
                fps: Some(24.0),
                frame_durations_ms: None,
                loop_play: true,
                pivot: None,
            },
            SequenceSpec {
                name: "dense".to_string(),
                frames: vec![
                    "f00".to_string(),
                    "f01".to_string(),
                    "f02".to_string(),
                    "f03".to_string(),
                ],
                fps: None,
                frame_durations_ms: Some(vec![50, 75, 125, 200]),
                loop_play: true,
                pivot: None,
            },
        ]),
    });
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
        .expect("named sequence plan");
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
    assert_eq!(asset.version.sequences.len(), 3);
    assert_eq!(asset.version.default_sequence.as_deref(), Some("default"));

    let atlas = samples::source_rgba(SampleCode::A);
    let frame_rect = |key: &str| -> shiori_api::Rect {
        let index: u32 = key[1..].parse().expect("frame index");
        shiori_api::Rect {
            x: (index % 4) * 64,
            y: (index / 4) * 64,
            width: 64,
            height: 64,
        }
    };
    let frame_pixels = |key: &str| -> String {
        let rect = frame_rect(key);
        let mut pixels = Vec::with_capacity((rect.width * rect.height * 4) as usize);
        for row in 0..rect.height {
            let start = (((rect.y + row) * samples::ATLAS_WIDTH + rect.x) * 4) as usize;
            let len = (rect.width * 4) as usize;
            pixels.extend_from_slice(&atlas[start..start + len]);
        }
        shiori_core::process::auth::sha256_hex(&pixels)
    };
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
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("default filmstrip");
    assert_eq!(default_filmstrip.sequence.as_deref(), Some("default"));
    assert_eq!(default_filmstrip.frames.len(), 7);
    let default_explicit = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: Some("default".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("explicit default filmstrip");
    assert_eq!(default_explicit.preview_id, default_filmstrip.preview_id);
    assert_eq!(default_explicit.frames, default_filmstrip.frames);

    let short_filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: Some("short".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("short filmstrip");
    assert_eq!(short_filmstrip.kind, PreviewKind::Filmstrip);
    assert_eq!(short_filmstrip.sequence.as_deref(), Some("short"));
    assert_ne!(short_filmstrip.preview_id, default_filmstrip.preview_id);
    assert_eq!(short_filmstrip.frames.len(), 2);
    for (position, (key, time)) in [("f04", 0.0), ("f05", 1000.0 / 24.0)]
        .into_iter()
        .enumerate()
    {
        let frame = &short_filmstrip.frames[position];
        assert_eq!(frame.index, position as u32);
        assert_eq!(frame.label, position as u32 + 1);
        assert_eq!(frame.frame_key, key);
        assert_eq!(frame.source_rect, frame_rect(key));
        assert_eq!(frame.time_ms, Some(time));
        assert_eq!(frame.pixel_sha256, frame_pixels(key));
        assert_eq!(
            frame.fingerprint,
            expected_fingerprint(key, "short", "f04,f05", "24.000", "true")
        );
    }
    let short_again = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: Some("short".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("short filmstrip again");
    assert_eq!(short_again.preview_id, short_filmstrip.preview_id);
    assert_eq!(short_again.frames, short_filmstrip.frames);

    let dense_filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: Some("dense".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("dense filmstrip");
    assert_eq!(dense_filmstrip.sequence.as_deref(), Some("dense"));
    assert_ne!(dense_filmstrip.preview_id, short_filmstrip.preview_id);
    assert_ne!(dense_filmstrip.preview_id, default_filmstrip.preview_id);
    assert_eq!(dense_filmstrip.frames.len(), 4);
    for (position, (key, time)) in [("f00", 0.0), ("f01", 50.0), ("f02", 125.0), ("f03", 250.0)]
        .into_iter()
        .enumerate()
    {
        let frame = &dense_filmstrip.frames[position];
        assert_eq!(frame.frame_key, key);
        assert_eq!(frame.time_ms, Some(time));
        assert_eq!(frame.pixel_sha256, frame_pixels(key));
        assert_eq!(
            frame.fingerprint,
            expected_fingerprint(key, "dense", "f00,f01,f02,f03", "ms=50,75,125,200", "true")
        );
    }

    // Contact sheet honors the same non-default sequence selection and
    // fingerprints while using a distinct cache key per preview kind.
    let short_contact = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: Some("short".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: Some(1),
        })
        .expect("short contact sheet");
    assert_eq!(short_contact.kind, PreviewKind::ContactSheet);
    assert_eq!(short_contact.sequence.as_deref(), Some("short"));
    assert_ne!(short_contact.preview_id, short_filmstrip.preview_id);
    assert_eq!(short_contact.frames.len(), 2);
    for (left, right) in short_contact
        .frames
        .iter()
        .zip(short_filmstrip.frames.iter())
    {
        assert_eq!(left.frame_key, right.frame_key);
        assert_eq!(left.time_ms, right.time_ms);
        assert_eq!(left.pixel_sha256, right.pixel_sha256);
        assert_eq!(left.fingerprint, right.fingerprint);
    }
    let default_contact = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: Some(1),
        })
        .expect("default contact sheet");
    let default_contact_explicit = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: Some("default".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: Some(1),
        })
        .expect("explicit default contact sheet");
    assert_eq!(
        default_contact.preview_id,
        default_contact_explicit.preview_id
    );
    assert_eq!(default_contact.frames.len(), 7);
    assert_ne!(default_contact.preview_id, short_contact.preview_id);

    let short_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: short_filmstrip.preview_id.clone(),
            max_size: None,
        })
        .expect("read short filmstrip");
    assert_eq!(short_read.preview.sequence.as_deref(), Some("short"));
    assert_eq!(short_read.preview.frames, short_filmstrip.frames);
    let short_read_again = admin
        .previews_read(&PreviewReadParams {
            preview_id: short_filmstrip.preview_id.clone(),
            max_size: None,
        })
        .expect("read short filmstrip cached");
    assert_eq!(short_read.image_sha256, short_read_again.image_sha256);

    let frame_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f05".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("frame preview of non-default member");
    assert_eq!(frame_preview.sequence, None);
    assert_eq!(frame_preview.frames.len(), 1);
    assert_eq!(frame_preview.frames[0].frame_key, "f05");
    assert_eq!(frame_preview.frames[0].pixel_sha256, frame_pixels("f05"));

    for kind in [PreviewKind::Filmstrip, PreviewKind::ContactSheet] {
        let missing = expect_api_error(admin.previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind,
            sequence: Some("missing".to_string()),
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        }));
        assert_eq!(missing.code, ErrorCode::NotFound);
    }

    proc.stop();
}
