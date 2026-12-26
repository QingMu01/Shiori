use super::support::*;
use super::*;

#[test]
fn timed_sampling_plan_targets_mapping_and_geometry() {
    // [3200, 3700) ms at 24/1 Hz -> 12 targets; 3700 is excluded.
    let (normalized, targets) =
        compute_timed_targets(&timed_spec(3200, 3700, Rational::new(24, 1))).unwrap();
    assert_eq!(normalized.sample_rate_hz, Rational::new(24, 1));
    assert_eq!(targets.len(), 12);
    for (index, target) in targets.iter().enumerate() {
        assert_eq!(target.index, index as u32);
        assert_eq!(target.frame_key, format!("s{index:02}"));
        assert_eq!(
            target.target_time,
            expected_target_ms(index as u32, Rational::new(24, 1))
        );
        assert!(target.target_time.as_f64() < 3700.0);
        assert!(target.target_time.as_f64() >= 3200.0 + index as f64 * 1000.0 / 24.0 - 1e-9);
    }
    assert_eq!(targets[0].target_time, Rational::new(3200, 1));
    assert_eq!(targets[11].target_time, Rational::new(10975, 3));

    // Non-divisible durations are ceil-rounded and left-closed right-open.
    let (_, three) = compute_timed_targets(&timed_spec(0, 1000, Rational::new(3, 1))).unwrap();
    assert_eq!(three.len(), 3);
    assert_eq!(three[0].target_time, Rational::new(0, 1));
    assert_eq!(three[1].target_time, Rational::new(1000, 3));
    assert_eq!(three[2].target_time, Rational::new(2000, 3));
    let (_, four) = compute_timed_targets(&timed_spec(0, 1001, Rational::new(3, 1))).unwrap();
    assert_eq!(four.len(), 4);
    assert_eq!(four[3].target_time, Rational::new(1000, 1));

    // Validation failures.
    let zero_duration =
        compute_timed_targets(&timed_spec(100, 100, Rational::new(24, 1))).unwrap_err();
    assert_eq!(zero_duration.code, ErrorCode::InvalidRequest);
    assert_eq!(zero_duration.details["reason"], json!("out_of_range"));
    assert_eq!(zero_duration.details["field"], json!("timed.end_ms"));
    let zero_num = compute_timed_targets(&timed_spec(0, 1000, Rational::new(0, 1))).unwrap_err();
    assert_eq!(zero_num.details["reason"], json!("invalid_rational"));
    let zero_den = compute_timed_targets(&timed_spec(0, 1000, Rational::new(24, 0))).unwrap_err();
    assert_eq!(zero_den.details["reason"], json!("invalid_rational"));
    let too_many =
        compute_timed_targets(&timed_spec(0, 100_000, Rational::new(24, 1))).unwrap_err();
    assert_eq!(
        too_many.details["reason"],
        json!("timed_target_limit_exceeded")
    );
    assert_eq!(too_many.details["max_targets"], json!(1024));

    // VFR interval mapping: [pts_i, pts_{i+1}), edge clamping and repeated slots.
    let track = sample_track(Rational::new(1, 1000), 0, 16, 8);
    let frames = vec![
        sample_frame("v0", 0, 0, 16, 8),
        sample_frame("v0", 1, 200, 16, 8),
        sample_frame("v0", 2, 700, 16, 8),
    ];
    let plan = TimedSamplingPlan {
        version_id: "ver".to_string(),
        track_id: "v0".to_string(),
        time_base: track.time_base,
        spec: timed_spec(0, 1000, Rational::new(10, 1)),
        start_ms: 0,
        end_ms: 1000,
        target_count: 6,
        targets: vec![
            TimedTargetTime {
                index: 0,
                frame_key: "s00".to_string(),
                target_time: Rational::new(0, 1),
                target_time_ms: 0.0,
            },
            TimedTargetTime {
                index: 1,
                frame_key: "s01".to_string(),
                target_time: Rational::new(100, 1),
                target_time_ms: 100.0,
            },
            TimedTargetTime {
                index: 2,
                frame_key: "s02".to_string(),
                target_time: Rational::new(250, 1),
                target_time_ms: 250.0,
            },
            TimedTargetTime {
                index: 3,
                frame_key: "s03".to_string(),
                target_time: Rational::new(650, 1),
                target_time_ms: 650.0,
            },
            TimedTargetTime {
                index: 4,
                frame_key: "s04".to_string(),
                target_time: Rational::new(700, 1),
                target_time_ms: 700.0,
            },
            TimedTargetTime {
                index: 5,
                frame_key: "s05".to_string(),
                target_time: Rational::new(1500, 1),
                target_time_ms: 1500.0,
            },
        ],
        mapping_policy: "display_interval_clamp_edges".to_string(),
        extractor: ProcessorRef {
            id: "shiori-ffmpeg-frame".to_string(),
            version: "1".to_string(),
        },
        tools: Vec::new(),
    };
    let mapped = map_targets_to_frames(&plan, &track, &frames).unwrap();
    let indices: Vec<u32> = mapped.iter().map(|target| target.decode_index).collect();
    assert_eq!(indices, vec![0, 0, 1, 1, 2, 2]);
    for (index, target) in mapped.iter().enumerate() {
        assert_eq!(target.index, index as u32);
        assert_eq!(target.frame_key, format!("s{index:02}"));
    }
    // Distinct target slots sharing one source frame stay separate.
    assert_eq!(mapped[2].source_frame_key, "f0001");
    assert_eq!(mapped[3].source_frame_key, "f0001");
    assert_eq!(mapped[2].frame_key, "s02");
    assert_eq!(mapped[3].frame_key, "s03");
    // Non-zero track start_pts: timeline origin is start_pts.
    let shifted_track = sample_track(Rational::new(1, 1000), 1000, 16, 8);
    let shifted_frames = vec![
        sample_frame("v0", 0, 1000, 16, 8),
        sample_frame("v0", 1, 1200, 16, 8),
    ];
    let mut shifted_plan = plan.clone();
    shifted_plan.targets = vec![
        TimedTargetTime {
            index: 0,
            frame_key: "s00".to_string(),
            target_time: Rational::new(100, 1),
            target_time_ms: 100.0,
        },
        TimedTargetTime {
            index: 1,
            frame_key: "s01".to_string(),
            target_time: Rational::new(250, 1),
            target_time_ms: 250.0,
        },
    ];
    let shifted = map_targets_to_frames(&shifted_plan, &shifted_track, &shifted_frames).unwrap();
    assert_eq!(shifted[0].decode_index, 0);
    assert_eq!(shifted[1].decode_index, 1);

    // Geometry: rotation swaps canvas dimensions; SAR recorded and applied to
    // logical display dimensions without resampling source pixels.
    assert_eq!(output_canvas_size(16, 8, 0), (16, 8));
    assert_eq!(output_canvas_size(16, 8, 90), (8, 16));
    assert_eq!(output_canvas_size(16, 8, 270), (8, 16));
    assert_eq!(output_canvas_size(16, 8, 180), (16, 8));
    assert_eq!(
        logical_display_dimensions(16, 8, Some(Rational::new(2, 1)), 0),
        (32, 8)
    );
    assert_eq!(
        logical_display_dimensions(16, 8, Some(Rational::new(2, 1)), 90),
        (8, 32)
    );
    let red = [255u8, 0, 0, 255];
    let blue = [0u8, 0, 255, 255];
    let two_pixels = [red, blue].concat();
    let (rotated90, w90, h90) = rotate_rgba(&two_pixels, 2, 1, 90).unwrap();
    assert_eq!((w90, h90), (1, 2));
    assert_eq!(&rotated90[..4], &blue);
    assert_eq!(&rotated90[4..8], &red);
    let (rotated270, w270, h270) = rotate_rgba(&two_pixels, 2, 1, 270).unwrap();
    assert_eq!((w270, h270), (1, 2));
    assert_eq!(&rotated270[..4], &red);
    assert_eq!(&rotated270[4..8], &blue);
    let (rotated180, w180, h180) = rotate_rgba(&two_pixels, 2, 1, 180).unwrap();
    assert_eq!((w180, h180), (2, 1));
    assert_eq!(&rotated180[..4], &blue);
    assert_eq!(&rotated180[4..8], &red);
}

// ---------------------------------------------------------------------------
// Schema v19 migration, backup validation and restore lazy rebuild
// ---------------------------------------------------------------------------

#[test]
fn timed_preview_multi_frame_budget_and_single_frame_limits() {
    use shiori_core::preview::processor::{
        FrameLayoutInput, LayoutParams, LayoutRequest, PREVIEW_MULTI_MAX_DIMENSION,
        PREVIEW_MULTI_MAX_PIXELS, PREVIEW_SINGLE_MAX_DIMENSION, PREVIEW_SINGLE_MAX_PIXELS,
        compute_layout_for_preview, preview_output_limits,
    };
    assert_eq!(
        preview_output_limits(1),
        (PREVIEW_SINGLE_MAX_DIMENSION, PREVIEW_SINGLE_MAX_PIXELS)
    );
    assert_eq!(
        preview_output_limits(2),
        (PREVIEW_MULTI_MAX_DIMENSION, PREVIEW_MULTI_MAX_PIXELS)
    );
    let frames_1080p = |count: usize| -> Vec<FrameLayoutInput> {
        (0..count)
            .map(|index| FrameLayoutInput {
                frame_key: format!("s{index:02}"),
                empty: false,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                display_size: Size {
                    width: 1920,
                    height: 1080,
                },
            })
            .collect()
    };
    let filmstrip = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::Filmstrip,
            background: PreviewBackground::Checkerboard,
            columns: 12,
            frames: frames_1080p(12),
        },
    )
    .expect("12-frame 1080p filmstrip layout");
    assert_eq!(filmstrip.width, 23_144);
    assert_eq!(filmstrip.height, 1_112);
    assert!((filmstrip.width as u64) * (filmstrip.height as u64) <= PREVIEW_MULTI_MAX_PIXELS);
    let contact = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::ContactSheet,
            background: PreviewBackground::Checkerboard,
            columns: 4,
            frames: frames_1080p(12),
        },
    )
    .expect("12-frame 1080p contact sheet layout");
    assert_eq!(contact.width, 7_720);
    assert_eq!(contact.height, 3_320);
    let oversized = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::Filmstrip,
            background: PreviewBackground::Checkerboard,
            columns: 32,
            frames: frames_1080p(32),
        },
    )
    .expect_err("32-frame 1080p filmstrip exceeds budget");
    assert_eq!(oversized.details["reason"], json!("pixel_limit_exceeded"));
    let single_oversized = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::Frame,
            background: PreviewBackground::Checkerboard,
            columns: 1,
            frames: vec![FrameLayoutInput {
                frame_key: "f00".to_string(),
                empty: false,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 9000,
                    height: 1,
                },
                display_size: Size {
                    width: 9000,
                    height: 1,
                },
            }],
        },
    )
    .expect_err("single-frame preview keeps strict dimension limit");
    assert_eq!(
        single_oversized.details["reason"],
        json!("pixel_limit_exceeded")
    );
    let full_source_frame = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::Frame,
            background: PreviewBackground::Checkerboard,
            columns: 1,
            frames: vec![FrameLayoutInput {
                frame_key: "f00".to_string(),
                empty: false,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 8192,
                    height: 8192,
                },
                display_size: Size {
                    width: 8192,
                    height: 8192,
                },
            }],
        },
    )
    .expect("source at the pixel cap still fits layout margin and label");
    assert_eq!(full_source_frame.width, 8208);
    assert_eq!(full_source_frame.height, 8224);
}

#[test]
fn timed_reused_source_frames_produce_stable_outputs() {
    if !require_ffmpeg_or_skip("reused source frame outputs") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    generate_clip(&ws.root.join("media/clip.mkv"), CLIP_FRAMES, CLIP_SEED);
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let rate = Rational::new(48, 1);
    let spec = timed_spec(0, 100, rate);
    let (_, targets) = compute_timed_targets(&spec).expect("targets");
    assert_eq!(targets.len(), 5);
    let expected_decode_indices: Vec<u32> = targets
        .iter()
        .map(|target| expected_decode_index(target.target_time_ms, CLIP_FRAMES))
        .collect();
    assert!(
        expected_decode_indices
            .windows(2)
            .any(|pair| pair[0] == pair[1]),
        "test clip should reuse source frames: {expected_decode_indices:?}"
    );
    let unique_count = expected_decode_indices
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    assert!(unique_count < expected_decode_indices.len());

    let preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 0,
            end_ms: 100,
            sample_rate_hz: rate,
            columns: None,
            background: None,
            inline: None,
        })
        .expect("reused frames preview");
    assert_eq!(preview.preview.frames.len(), 5);
    for (index, frame) in preview.preview.frames.iter().enumerate() {
        let decode_index = expected_decode_indices[index];
        assert_eq!(frame.decode_index, Some(decode_index));
        assert_eq!(
            frame.pixel_sha256,
            expected_pixel_sha(CLIP_WIDTH, CLIP_HEIGHT, decode_index, CLIP_SEED)
        );
    }

    let export_target = ws._tmp.path().join("reused-export");
    fs::create_dir_all(&export_target).unwrap();
    let export = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::TimedFrames),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: Some(spec.clone()),
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("reused-export"),
        )
        .expect("submit reused export");
    let export_job = ws.wait_job(&export.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: export.delivery_id,
            include_manifest: Some(true),
        })
        .expect("reused delivery");
    let manifest: ExportManifest =
        serde_json::from_str(&delivery.manifest_json.expect("manifest")).unwrap();
    let item = &manifest.items[0];
    assert_eq!(item.outputs.len(), 5);
    let timed = item.timed_frames.as_ref().expect("timed frames");
    for index in 0..5 {
        let first = expected_decode_indices
            .iter()
            .position(|decode| *decode == expected_decode_indices[index])
            .unwrap();
        assert_eq!(
            timed.frames[index].pixel_sha256,
            timed.frames[first].pixel_sha256
        );
        assert_eq!(item.outputs[index].sha256, item.outputs[first].sha256);
    }

    let save = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id,
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Timed),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: Some(spec),
                }),
                placement: Some(Placement {
                    path: "/reused-frames".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            Some("reused-save"),
        )
        .expect("submit reused save-as");
    let save_job = ws.wait_job(&save.job_id);
    assert_eq!(save_job.status, JobStatus::Succeeded, "{save_job:?}");
    let JobResult::SaveAs(result) = save_job.result.expect("result") else {
        panic!("expected save-as result");
    };
    assert_eq!(result.frame_count, 5);
    assert_eq!(result.file_count, 5);
    assert_eq!(result.created_blob_count as usize, unique_count);
    ws.stop();
}
