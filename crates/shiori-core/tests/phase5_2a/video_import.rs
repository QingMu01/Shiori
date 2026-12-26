use super::support::*;
use super::*;

fn setup_video_workspace() -> (Workspace, String, String, Vec<u8>) {
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let clip_path = ws.root.join("media/clip.mkv");
    generate_clip(&clip_path, CLIP_FRAMES, CLIP_SEED);
    let original_clip_bytes = fs::read(&clip_path).unwrap();
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let asset = ws.get_asset(&asset_id);
    assert_eq!(asset.asset_class, AssetClass::TimedMedia);
    assert_eq!(asset.version.frame_map.mode, FrameStructureMode::None);
    assert!(asset.version.frame_map.frames.is_empty());
    assert!(asset.version.sequences.is_empty());
    assert_eq!(asset.version.file_refs.len(), 1);
    assert_eq!(asset.version.file_refs[0].mime, "video/x-matroska");

    let info = ws.admin.server_info().expect("server info");
    assert!(
        info.supported_asset_classes
            .contains(&AssetClass::TimedMedia)
    );

    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect timed");
    assert_eq!(inspect.capability.asset_class, AssetClass::TimedMedia);
    assert!(inspect.capability.supported);
    assert_eq!(inspect.capability.format_id, "mkv");
    assert_eq!(
        inspect.capability.preview_via.as_deref(),
        Some("previews.timed")
    );
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(inspect.profile.preview_state, ContentPreviewState::Ready);
    assert_eq!(inspect.tracks.len(), 1);
    let track = &inspect.tracks[0];
    assert_eq!(track.track_id, "v0");
    assert_eq!(track.stream_index, 0);
    assert_eq!(track.kind, TimedTrackKind::Video);
    assert_eq!(track.codec, "ffv1");
    assert_eq!(track.time_base, Rational::new(1, 1000));
    assert_eq!(track.start_pts, 0);
    assert_eq!(track.width, Some(CLIP_WIDTH));
    assert_eq!(track.height, Some(CLIP_HEIGHT));
    assert_eq!(track.display_width, Some(CLIP_WIDTH));
    assert_eq!(track.display_height, Some(CLIP_HEIGHT));
    assert_eq!(
        track.frame_rate,
        Some(Rational::new(u64::from(CLIP_FPS), 1))
    );
    assert!(
        track
            .duration_ms
            .is_some_and(|ms| (3900..=4100).contains(&ms))
    );
    assert!(inspect.profile.statistics["frame_count"].as_u64().unwrap() >= 90);
    for required in ["ffmpeg", "ffprobe"] {
        let tool = inspect
            .profile
            .tools
            .iter()
            .find(|tool| tool.id == required)
            .unwrap_or_else(|| panic!("missing tool {required}"));
        assert!(tool.available, "{tool:?}");
        assert!(tool.required, "{tool:?}");
        assert!(tool.version.is_some(), "{tool:?}");
    }

    let formats = ws.admin.content_formats().expect("formats");
    let class = formats
        .asset_classes
        .iter()
        .find(|class| class.class_id == "timed_media")
        .unwrap();
    assert!(class.supported);
    assert!(class.formats.contains(&"mkv".to_string()));
    let mkv = formats
        .formats
        .iter()
        .find(|format| format.format_id == "mkv")
        .unwrap();
    assert_eq!(mkv.asset_class, AssetClass::TimedMedia);
    assert!(mkv.capabilities.parse);
    assert!(mkv.capabilities.preview);
    assert!(!mkv.capabilities.frames);
    assert!(
        mkv.tools
            .iter()
            .all(|tool| tool.available && tool.required && tool.version.is_some()),
        "{:?}",
        mkv.tools
    );

    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("content preview");
    assert_eq!(content_preview.kind, ContentPreviewKind::TimedTimeline);
    let timeline = content_preview.timed.as_ref().unwrap();
    assert_eq!(timeline.preview_via, "previews.timed");
    assert_eq!(timeline.tracks.len(), 1);
    assert_eq!(timeline.tracks[0].track_id, "v0");
    (ws, asset_id, version_id, original_clip_bytes)
}

fn verify_timed_preview(ws: &mut Workspace, asset_id: &str) -> (PreviewManifest, Vec<u32>) {
    let asset_id = asset_id.to_string();
    // previews.get points timed_media at previews.timed.
    let previews_get_error = expect_api_error(ws.admin.previews_get(&PreviewsGetParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: PreviewKind::Filmstrip,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(previews_get_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        previews_get_error.details["preview_method"],
        json!("previews.timed")
    );
    assert_eq!(
        previews_get_error.details["reason"],
        json!("unsupported_asset_class")
    );

    let rate = Rational::new(24, 1);
    let timed = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("timed preview");
    let manifest = timed.preview.clone();
    assert_eq!(manifest.kind, PreviewKind::Filmstrip);
    assert_eq!(manifest.processor.id, "shiori-timed-preview");
    assert_eq!(manifest.processor.version, "1");
    let meta = manifest.timed.as_ref().expect("timed meta");
    assert_eq!(meta.track_id, "v0");
    assert_eq!(meta.time_base, Rational::new(1, 1000));
    assert_eq!(meta.plan.target_count, 12);
    assert_eq!(meta.plan.targets.len(), 12);
    assert_eq!(meta.spec.sample_rate_hz, rate);
    assert_eq!(manifest.frames.len(), 12);
    let mut expected_decode_indices = Vec::new();
    for (index, frame) in manifest.frames.iter().enumerate() {
        let expected_target = expected_target_ms(index as u32, rate);
        let target_ms = expected_target.as_f64();
        let decode_index = expected_decode_index(target_ms, CLIP_FRAMES);
        expected_decode_indices.push(decode_index);
        assert_eq!(frame.index, index as u32);
        assert_eq!(frame.label, index as u32 + 1);
        assert_eq!(frame.frame_key, format!("s{index:02}"));
        assert_eq!(frame.target_time, Some(expected_target));
        assert_eq!(frame.target_time_ms, Some(target_ms));
        assert_eq!(frame.decode_index, Some(decode_index));
        assert_eq!(frame.source_frame_key, Some(format!("f{decode_index:04}")));
        assert_eq!(
            frame.source_pts_ticks,
            Some(expected_pts_ms(decode_index, CLIP_FPS))
        );
        assert_eq!(frame.source_pts_time_base, Some(Rational::new(1, 1000)));
        assert_eq!(
            frame.pixel_sha256,
            expected_pixel_sha(CLIP_WIDTH, CLIP_HEIGHT, decode_index, CLIP_SEED)
        );
        assert_eq!(
            frame.source_rect,
            Rect {
                x: 0,
                y: 0,
                width: CLIP_WIDTH,
                height: CLIP_HEIGHT
            }
        );
        assert!(frame.preview_rect.width == CLIP_WIDTH && frame.preview_rect.height == CLIP_HEIGHT);
    }
    let cache_path = ws
        .library
        .join("derived/previews")
        .join(format!("{}.png", manifest.preview_id));
    assert!(cache_path.is_file());
    let read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read timed preview");
    assert_eq!(read.mime, "image/png");
    assert_eq!(read.preview.preview_id, manifest.preview_id);
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    assert_eq!(png_bytes.len() as u64, read.byte_length);
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&png_bytes),
        read.image_sha256
    );
    let decoded = shiori_core::preview::media::decode_png_bytes(&png_bytes).unwrap();
    assert_eq!(
        (decoded.width, decoded.height),
        (manifest.width, manifest.height)
    );

    // Deterministic repeated call and inline option.
    let again = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
        })
        .expect("timed preview inline");
    assert_eq!(again.preview.preview_id, manifest.preview_id);
    let inline = again.inline.as_ref().expect("inline");
    assert_eq!(inline.image_sha256, read.image_sha256);

    // Contact sheet with explicit columns and background changes cache identity.
    let sheet = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::ContactSheet),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: Some(3),
            background: Some(PreviewBackground::Dark),
            inline: None,
        })
        .expect("timed contact sheet");
    assert_ne!(sheet.preview.preview_id, manifest.preview_id);
    assert_eq!(sheet.preview.frames.len(), 12);
    assert_eq!(sheet.preview.timed.as_ref().unwrap().columns, 3);
    ws.admin
        .previews_read(&PreviewReadParams {
            preview_id: sheet.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read contact sheet");

    // Missing cache PNG is rebuilt from the immutable source with identical bytes.
    fs::remove_file(&cache_path).unwrap();
    let rebuilt = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("rebuild timed preview cache");
    assert_eq!(rebuilt.image_sha256, read.image_sha256);
    assert!(cache_path.is_file());

    // Invalid preview requests.
    let zero_range = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 3200,
        end_ms: 3200,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(zero_range.details["field"], json!("end_ms"));
    assert_eq!(zero_range.details["reason"], json!("out_of_range"));
    let bad_rate = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 1000,
        sample_rate_hz: Rational::new(0, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(bad_rate.details["field"], json!("sample_rate_hz"));
    assert_eq!(bad_rate.details["reason"], json!("invalid_rational"));
    let too_many = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 100_000,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(
        too_many.details["reason"],
        json!("timed_target_limit_exceeded")
    );
    let bad_track = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: Some("missing".to_string()),
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 3200,
        end_ms: 3700,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(bad_track.details["field"], json!("track_id"));
    assert_eq!(bad_track.details["reason"], json!("track_not_found"));
    let bad_kind = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Frame),
        start_ms: 3200,
        end_ms: 3700,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(
        bad_kind.details["reason"],
        json!("unsupported_preview_kind")
    );
    (manifest, expected_decode_indices)
}

fn verify_timed_export(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: &str,
    original_clip_bytes: &[u8],
    spec: &TimedSamplingSpec,
    manifest: &PreviewManifest,
    expected_decode_indices: &[u32],
) -> String {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    let rate = spec.sample_rate_hz;
    // Timed export to an external target directory.
    let export_target = ws._tmp.path().join("export-timed");
    fs::create_dir_all(&export_target).unwrap();
    let export_submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("frames".to_string()),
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
            Some("timed-export"),
        )
        .expect("submit timed export");
    assert_eq!(export_submit.processor.id, "shiori-export-timed");
    assert_eq!(export_submit.processor.version, "1");
    assert_eq!(export_submit.items.len(), 1);
    assert_eq!(export_submit.items[0].asset_class, AssetClass::TimedMedia);
    assert_eq!(export_submit.items[0].output_count, 12);
    let export_job = ws.wait_job(&export_submit.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    let export_result = match export_job.result.expect("export result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(!export_result.aborted);
    assert_eq!(export_result.success_count, 1);
    assert_eq!(export_result.items[0].output_count, 12);
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: export_submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("delivery get");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(delivery.delivery.processor.id, "shiori-export-timed");
    assert_eq!(
        delivery.delivery.manifest_sha256.as_deref(),
        Some(export_result.manifest_sha256.as_str())
    );
    let manifest_json = delivery.manifest_json.clone().expect("manifest json");
    let manifest_bytes = fs::read(export_target.join("frames/manifest.json")).unwrap();
    assert_eq!(manifest_bytes, manifest_json.as_bytes());
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&manifest_bytes),
        export_result.manifest_sha256
    );
    let export_manifest: ExportManifest = serde_json::from_str(&manifest_json).unwrap();
    assert_eq!(export_manifest.schema, "shiori-export-manifest-v1");
    let export_item = &export_manifest.items[0];
    assert_eq!(export_item.source.asset_id, asset_id);
    assert_eq!(export_item.source.asset_class, AssetClass::TimedMedia);
    assert_eq!(export_item.frame_map.mode, FrameStructureMode::None);
    assert!(export_item.frame_map.frames.is_empty());
    assert!(export_item.sequences.is_empty());
    assert_eq!(export_item.processor.id, "shiori-export-timed");
    assert_eq!(export_item.processor.version, "1");
    assert!(
        export_item
            .processor
            .tools
            .as_ref()
            .unwrap()
            .iter()
            .any(|tool| tool.id == "ffmpeg" && !tool.version.is_empty())
    );
    let timed_frames = export_item.timed_frames.as_ref().expect("timed_frames");
    assert_eq!(timed_frames.track_id, "v0");
    assert_eq!(timed_frames.time_base, Rational::new(1, 1000));
    assert_eq!(timed_frames.spec.sample_rate_hz, rate);
    assert_eq!(timed_frames.plan.target_count, 12);
    assert_eq!(timed_frames.frames.len(), 12);
    assert_eq!(export_item.outputs.len(), 12);
    for (index, output) in export_item.outputs.iter().enumerate() {
        assert_eq!(output.index, index as u32);
        let expected_path = format!("items/0000/timed/frame-{index:04}.png");
        assert_eq!(output.path, expected_path);
        assert_eq!(output.mime, "image/png");
        let expected_key = format!("s{index:02}");
        assert_eq!(output.frame_key.as_deref(), Some(expected_key.as_str()));
        let file_bytes = fs::read(export_target.join("frames").join(&expected_path)).unwrap();
        assert_eq!(file_bytes.len() as u64, output.size_bytes);
        assert_eq!(
            shiori_core::process::auth::sha256_hex(&file_bytes),
            output.sha256
        );
        let decoded = shiori_core::preview::media::decode_png_bytes(&file_bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (CLIP_WIDTH, CLIP_HEIGHT));
        let frame = &timed_frames.frames[index];
        let preview_frame = &manifest.frames[index];
        assert_eq!(frame.index, index as u32);
        assert_eq!(frame.frame_key, expected_key);
        assert_eq!(frame.target_time, expected_target_ms(index as u32, rate));
        assert_eq!(frame.target_time, preview_frame.target_time.unwrap());
        assert_eq!(
            frame.source_pts_ticks,
            preview_frame.source_pts_ticks.unwrap()
        );
        assert_eq!(frame.decode_index, preview_frame.decode_index.unwrap());
        assert_eq!(
            frame.source_frame_key,
            preview_frame.source_frame_key.clone().unwrap()
        );
        assert_eq!(frame.decode_index, expected_decode_indices[index]);
        assert_eq!(
            frame.pixel_sha256,
            expected_pixel_sha(
                CLIP_WIDTH,
                CLIP_HEIGHT,
                expected_decode_indices[index],
                CLIP_SEED
            )
        );
        assert_eq!(
            shiori_core::process::auth::sha256_hex(&decoded.rgba),
            frame.pixel_sha256
        );
        assert_eq!(
            frame.display_size,
            Size {
                width: CLIP_WIDTH,
                height: CLIP_HEIGHT
            }
        );
    }

    // Source package export keeps the original video bytes unchanged.
    let package_target = ws._tmp.path().join("export-source");
    fs::create_dir_all(&package_target).unwrap();
    let package_submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: package_target.to_string_lossy().into_owned(),
                relative_dir: Some("source".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("timed-source-export"),
        )
        .expect("submit source export");
    assert_eq!(package_submit.processor.id, "shiori-export-package");
    let package_job = ws.wait_job(&package_submit.job_id);
    assert_eq!(package_job.status, JobStatus::Succeeded, "{package_job:?}");
    assert_eq!(
        fs::read(package_target.join("source/items/0000/source/media/clip.mkv"))
            .unwrap()
            .as_slice(),
        original_clip_bytes
    );
    export_submit.delivery_id.clone()
}

fn verify_timed_save_as(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: &str,
    rate: Rational,
    spec: &TimedSamplingSpec,
    delivery_id: &str,
    expected_decode_indices: &[u32],
) {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    let delivery_id = delivery_id.to_string();
    // Timed save-as creates a new frame_sequence asset (24 fps default).
    let save_as_selection = SaveAsSelection {
        scope: Some(SelectionScope::Timed),
        sequence: None,
        frame_keys: None,
        timing: None,
        timed: Some(spec.clone()),
    };
    let save_submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                selection: Some(save_as_selection.clone()),
                placement: Some(Placement {
                    path: "/timed-frames".to_string(),
                }),
                metadata: Some(json!({"title": "Flash frames"})),
                delivery_id: None,
                delivery_item_index: None,
            },
            Some("save-as-timed"),
        )
        .expect("submit timed save-as");
    let save_job = ws.wait_job(&save_submit.job_id);
    assert_eq!(save_job.status, JobStatus::Succeeded, "{save_job:?}");
    let save_result = match save_job.result.expect("save result") {
        JobResult::SaveAs(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert_eq!(save_result.asset_class, AssetClass::FrameSequence);
    assert_eq!(save_result.source_asset_id, asset_id);
    assert_eq!(save_result.source_version_id, version_id);
    assert_eq!(save_result.frame_count, 12);
    assert_eq!(save_result.file_count, 12);
    assert_eq!(save_result.created_blob_count, 12);
    assert!(save_result.total_bytes > 0);
    let new_asset = ws.get_asset(&save_result.asset_id);
    assert_eq!(new_asset.asset_class, AssetClass::FrameSequence);
    assert_eq!(
        new_asset.metadata.fields.title.as_deref(),
        Some("Flash frames")
    );
    assert!(new_asset.metadata.fields.relations.iter().any(|relation| {
        relation.kind == RelationKind::DerivedFrom && relation.asset_id == asset_id
    }));
    assert_eq!(new_asset.version.file_refs.len(), 12);
    for (index, file_ref) in new_asset.version.file_refs.iter().enumerate() {
        let expected_name = format!("frame-{index:04}.png");
        assert_eq!(file_ref.name, expected_name);
        assert_eq!(file_ref.mime, "image/png");
        assert_eq!(file_ref.relative_path, None);
        if index == 0 {
            assert_eq!(file_ref.role, FileRole::Primary);
            assert_eq!(file_ref.ordinal, 0);
        } else {
            assert_eq!(file_ref.role, FileRole::Attachment);
            assert_eq!(file_ref.ordinal, (index - 1) as u32);
        }
    }
    assert_eq!(new_asset.version.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(new_asset.version.frame_map.frames.len(), 12);
    for (index, frame) in new_asset.version.frame_map.frames.iter().enumerate() {
        assert_eq!(frame.key, format!("f{index:02}"));
        assert_eq!(frame.index, index as u32);
        assert_eq!(
            frame.rect,
            Rect {
                x: 0,
                y: 0,
                width: CLIP_WIDTH,
                height: CLIP_HEIGHT
            }
        );
    }
    assert_eq!(new_asset.version.sequences.len(), 1);
    let sequence = &new_asset.version.sequences[0];
    assert_eq!(sequence.name, "default");
    assert_eq!(
        sequence.frames,
        (0..12)
            .map(|index| format!("f{index:02}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(sequence.fps, Some(24.0));
    assert_eq!(sequence.frame_durations_ms, None);
    assert!(sequence.loop_play);
    assert_eq!(
        new_asset.version.default_sequence.as_deref(),
        Some("default")
    );
    assert_eq!(
        new_asset
            .version
            .frame_structure_summary
            .playback_frame_count,
        Some(12)
    );
    assert_eq!(
        new_asset.version.frame_structure_summary.total_duration_ms,
        Some(500.0)
    );
    let derivation = new_asset.derivation.as_ref().expect("derivation");
    assert_eq!(derivation.source_asset_id, asset_id);
    assert_eq!(derivation.source_version_id, version_id);
    assert_eq!(derivation.processor.id, "shiori-save-as-timed");
    assert_eq!(derivation.processor.version, "1");
    assert_eq!(derivation.selection["scope"], json!("timed"));
    let derived_frames = derivation.selection["frames"].as_array().unwrap();
    assert_eq!(derived_frames.len(), 12);
    for (index, frame) in derived_frames.iter().enumerate() {
        assert_eq!(frame["index"], json!(index));
        assert_eq!(frame["frame_key"], json!(format!("f{index:02}")));
        let expected_target = expected_target_ms(index as u32, rate);
        assert_eq!(
            frame["target_time"],
            json!({"num": expected_target.num, "den": expected_target.den})
        );
        assert_eq!(frame["decode_index"], json!(expected_decode_indices[index]));
        assert_eq!(
            frame["pixel_sha256"],
            json!(expected_pixel_sha(
                CLIP_WIDTH,
                CLIP_HEIGHT,
                expected_decode_indices[index],
                CLIP_SEED
            ))
        );
    }
    assert_eq!(
        derivation.params["extractor"]["id"],
        json!("shiori-ffmpeg-frame")
    );
    assert!(
        derivation.params["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    );

    // New frame sequence asset is previewable and exportable.
    let new_preview = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: save_result.asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview saved sequence");
    assert_eq!(new_preview.frames.len(), 12);
    for (index, frame) in new_preview.frames.iter().enumerate() {
        assert_eq!(
            frame.pixel_sha256,
            expected_pixel_sha(
                CLIP_WIDTH,
                CLIP_HEIGHT,
                expected_decode_indices[index],
                CLIP_SEED
            )
        );
    }
    let new_preview_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: new_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read saved sequence preview");
    assert_eq!(new_preview_read.mime, "image/png");
    let new_export_target = ws._tmp.path().join("export-saved-frames");
    fs::create_dir_all(&new_export_target).unwrap();
    let new_export = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: new_export_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: save_result.asset_id.clone(),
                    version_id: None,
                }],
            },
            Some("export-saved-frames"),
        )
        .expect("export saved frames");
    let new_export_job = ws.wait_job(&new_export.job_id);
    assert_eq!(
        new_export_job.status,
        JobStatus::Succeeded,
        "{new_export_job:?}"
    );

    // Save-as with explicit 12 FPS timing yields a 1 second sequence.
    let slow_submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Timed),
                    sequence: None,
                    frame_keys: None,
                    timing: Some(SaveAsTiming {
                        fps: Some(12.0),
                        frame_durations_ms: None,
                        loop_play: false,
                        pivot: None,
                    }),
                    timed: Some(spec.clone()),
                }),
                placement: Some(Placement {
                    path: "/timed-frames-12".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            Some("save-as-timed-12"),
        )
        .expect("submit 12fps save-as");
    let slow_job = ws.wait_job(&slow_submit.job_id);
    assert_eq!(slow_job.status, JobStatus::Succeeded, "{slow_job:?}");
    let JobResult::SaveAs(slow_result) = slow_job.result.expect("result") else {
        panic!("expected save as");
    };
    let slow_asset = ws.get_asset(&slow_result.asset_id);
    assert_eq!(slow_asset.version.sequences[0].fps, Some(12.0));
    assert!(!slow_asset.version.sequences[0].loop_play);
    assert_eq!(
        slow_asset.version.frame_structure_summary.total_duration_ms,
        Some(1000.0)
    );

    // Delivery-bound save-as verifies the exported plan/frames from the
    // immutable source; mismatched specs are rejected.
    let delivery_save = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                selection: Some(save_as_selection.clone()),
                placement: Some(Placement {
                    path: "/timed-delivery".to_string(),
                }),
                metadata: None,
                delivery_id: Some(delivery_id.clone()),
                delivery_item_index: Some(0),
            },
            Some("save-as-timed-delivery"),
        )
        .expect("submit delivery save-as");
    let delivery_save_job = ws.wait_job(&delivery_save.job_id);
    assert_eq!(
        delivery_save_job.status,
        JobStatus::Succeeded,
        "{delivery_save_job:?}"
    );
    let JobResult::SaveAs(delivery_save_result) = delivery_save_job.result.expect("result") else {
        panic!("expected save as");
    };
    let delivery_asset = ws.get_asset(&delivery_save_result.asset_id);
    let delivery_derivation = delivery_asset.derivation.as_ref().expect("derivation");
    assert_eq!(
        delivery_derivation.source_delivery_id.as_deref(),
        Some(delivery_id.as_str())
    );
    assert_eq!(delivery_derivation.source_delivery_item_index, Some(0));

    let mismatch = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(3000, 3700, rate)),
            }),
            placement: Some(Placement {
                path: "/timed-mismatch".to_string(),
            }),
            metadata: None,
            delivery_id: Some(delivery_id.clone()),
            delivery_item_index: Some(0),
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert_eq!(mismatch.details["field"], json!("delivery_item_index"));
    assert_eq!(mismatch.details["reason"], json!("delivery_timed_mismatch"));

    // Tampering the stored delivery manifest pixel digest makes the worker
    // re-extraction comparison fail with a stable reason.
    let assets_before: i64 = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap()
    };
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let raw: String = db
            .query_row(
                "SELECT manifest_json FROM export_deliveries WHERE delivery_id = ?1",
                params![delivery_id.clone()],
                |row| row.get(0),
            )
            .unwrap();
        let mut tampered: Value = serde_json::from_str(&raw).unwrap();
        tampered["items"][0]["timed_frames"]["frames"][0]["pixel_sha256"] = json!("0".repeat(64));
        db.execute(
            "UPDATE export_deliveries SET manifest_json = ?1 WHERE delivery_id = ?2",
            params![
                serde_json::to_string(&tampered).unwrap(),
                delivery_id.clone()
            ],
        )
        .unwrap();
    }
    let tampered_submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                selection: Some(save_as_selection.clone()),
                placement: Some(Placement {
                    path: "/timed-tampered".to_string(),
                }),
                metadata: None,
                delivery_id: Some(delivery_id.clone()),
                delivery_item_index: Some(0),
            },
            Some("save-as-timed-tampered"),
        )
        .expect("submit tampered delivery save-as");
    let tampered_job = ws.wait_job(&tampered_submit.job_id);
    assert_eq!(tampered_job.status, JobStatus::Failed, "{tampered_job:?}");
    assert_eq!(
        tampered_job.error.as_ref().unwrap().details["reason"],
        json!("delivery_verification_failed")
    );
    let assets_after: i64 = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(assets_after, assets_before);
}

fn verify_replace_and_acl(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: &str,
    original_clip_bytes: &[u8],
    preview_id: &str,
    rate: Rational,
    expected_decode_indices: &[u32],
) {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    let preview_id = preview_id.to_string();
    // Replace the video with a new version: old derived rows are cleaned,
    // the new current version re-probes, and the old immutable version still
    // resolves lazily from its own blob.
    let root_id = ws.add_root();
    let clip2_path = ws.root.join("media/clip2.mkv");
    let new_seed = 3u8;
    generate_clip(&clip2_path, CLIP_FRAMES, new_seed);
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: version_id.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "media/clip2.mkv".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-timed"),
        )
        .expect("replace timed content");
    assert!(replaced.applied);
    let new_version_id = replaced.new_version_id.clone().expect("new version");
    assert_ne!(new_version_id, version_id);
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let old_tracks: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM timed_tracks WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        let old_frames: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_frames WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_tracks, 0);
        assert_eq!(old_frames, 0);
    }
    let after_replace = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("preview new version");
    assert_eq!(after_replace.preview.version_id, new_version_id);
    assert_eq!(
        after_replace.preview.frames[0].pixel_sha256,
        expected_pixel_sha(
            CLIP_WIDTH,
            CLIP_HEIGHT,
            expected_decode_indices[0],
            new_seed
        )
    );
    let old_version_preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("preview old version lazily");
    assert_eq!(old_version_preview.preview.version_id, version_id);
    assert_eq!(
        old_version_preview.preview.frames[0].pixel_sha256,
        expected_pixel_sha(
            CLIP_WIDTH,
            CLIP_HEIGHT,
            expected_decode_indices[0],
            CLIP_SEED
        )
    );
    let source_after = ws.get_asset(&asset_id);
    assert_eq!(source_after.current_version_id, new_version_id);
    assert_eq!(
        fs::read(ws.root.join("media/clip.mkv")).unwrap().as_slice(),
        original_clip_bytes
    );

    // Access rules hide the timed asset and cached timed previews from a
    // denied data session.
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "hidden-agent".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue hidden session");
    let mut hidden =
        ApiClient::connect_data(&ws.runtime, issued.token.clone()).expect("connect hidden");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "hidden-agent".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("set deny rule");
    let hidden_preview = expect_api_error(hidden.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 3200,
        end_ms: 3700,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(hidden_preview.code, ErrorCode::NotFound);
    let hidden_read = expect_api_error(hidden.previews_read(&PreviewReadParams {
        preview_id: preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(hidden_read.code, ErrorCode::NotFound);
    let hidden_inspect = expect_api_error(hidden.content_inspect(&ContentInspectParams {
        asset_id: asset_id.clone(),
        version_id: None,
        include_units: None,
        units_limit: None,
        units_cursor: None,
    }));
    assert_eq!(hidden_inspect.code, ErrorCode::NotFound);
}

#[test]
fn timed_video_import_preview_export_save_as_and_replace() {
    if !require_ffmpeg_or_skip("timed video integration test") {
        return;
    }
    let (mut ws, asset_id, version_id, original_clip_bytes) = setup_video_workspace();
    let (manifest, expected_decode_indices) = verify_timed_preview(&mut ws, &asset_id);
    let rate = Rational::new(24, 1);
    let spec = timed_spec(3200, 3700, rate);
    let delivery_id = verify_timed_export(
        &mut ws,
        &asset_id,
        &version_id,
        &original_clip_bytes,
        &spec,
        &manifest,
        &expected_decode_indices,
    );
    verify_timed_save_as(
        &mut ws,
        &asset_id,
        &version_id,
        rate,
        &spec,
        &delivery_id,
        &expected_decode_indices,
    );
    verify_replace_and_acl(
        &mut ws,
        &asset_id,
        &version_id,
        &original_clip_bytes,
        &manifest.preview_id,
        rate,
        &expected_decode_indices,
    );
    ws.stop();
}
