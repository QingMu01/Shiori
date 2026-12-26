use super::support::*;
use super::*;

#[test]
fn timed_missing_ffmpeg_degrades_and_profile_recovers() {
    if !require_ffmpeg_or_skip("missing ffmpeg degradation/recovery") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    generate_clip(&ws.root.join("media/clip.mkv"), CLIP_FRAMES, CLIP_SEED);
    let ffprobe_dir = restricted_tool_dir(&ws._tmp.path().join("tool-path"), &["ffprobe"]);
    ws.stop();
    set_workspace_path(&mut ws, &ffprobe_dir.to_string_lossy());
    ws.restart();
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect ffmpeg-missing profile");
    assert_eq!(inspect.capability.asset_class, AssetClass::TimedMedia);
    assert_eq!(inspect.profile.parse_state, ContentParseState::ToolMissing);
    assert_eq!(
        inspect.profile.preview_state,
        ContentPreviewState::ToolMissing
    );
    assert_eq!(inspect.tracks.len(), 1);
    assert_eq!(inspect.tracks[0].kind, TimedTrackKind::Video);
    assert_eq!(inspect.tracks[0].width, Some(CLIP_WIDTH));
    assert!(inspect.profile.warnings.iter().any(|warning| {
        warning.code == "tool_missing" && warning.details.get("tool") == Some(&json!("ffmpeg"))
    }));
    let ffmpeg_tool = inspect
        .profile
        .tools
        .iter()
        .find(|tool| tool.id == "ffmpeg")
        .expect("ffmpeg tool entry");
    assert!(!ffmpeg_tool.available);
    let ffprobe_tool = inspect
        .profile
        .tools
        .iter()
        .find(|tool| tool.id == "ffprobe")
        .expect("ffprobe tool entry");
    assert!(ffprobe_tool.available);
    let preview_error = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: Some(version_id.clone()),
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 500,
        sample_rate_hz: Rational::new(24, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
    assert_eq!(preview_error.details["reason"], json!("tool_missing"));
    assert_eq!(preview_error.details["tool"], json!("ffmpeg"));
    let export_target = ws._tmp.path().join("ffmpeg-missing-export");
    fs::create_dir_all(&export_target).unwrap();
    let export_error = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: export_target.to_string_lossy().into_owned(),
            relative_dir: Some("out".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
            }],
        },
        None,
    ));
    assert_eq!(export_error.code, ErrorCode::UnsupportedType);
    assert_eq!(export_error.details["reason"], json!("tool_missing"));
    assert_eq!(export_error.details["tool"], json!("ffmpeg"));
    let save_error = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            placement: Some(Placement {
                path: "/missing-ffmpeg-save".to_string(),
            }),
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        None,
    ));
    assert_eq!(save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(save_error.details["reason"], json!("tool_missing"));
    assert_eq!(save_error.details["tool"], json!("ffmpeg"));

    // Installing the missing tool lets the derived profile recover on read.
    ws.stop();
    let normal_path = std::env::var("PATH").expect("test PATH");
    set_workspace_path(&mut ws, &normal_path);
    ws.restart();
    let recovered = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect recovered profile");
    assert_eq!(recovered.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(recovered.profile.preview_state, ContentPreviewState::Ready);
    assert_eq!(recovered.tracks.len(), 1);
    assert!(recovered.tracks[0].width == Some(CLIP_WIDTH));
    assert!(
        !recovered
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_missing")
    );
    for tool_id in ["ffmpeg", "ffprobe"] {
        let tool = recovered
            .profile
            .tools
            .iter()
            .find(|tool| tool.id == tool_id)
            .expect("tool entry");
        assert!(tool.available, "{tool:?}");
        assert!(tool.version.is_some(), "{tool:?}");
    }
    let preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id,
            version_id: Some(version_id),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 0,
            end_ms: 500,
            sample_rate_hz: Rational::new(24, 1),
            columns: None,
            background: None,
            inline: None,
        })
        .expect("timed preview after tool recovery");
    assert_eq!(preview.preview.frames.len(), 12);
    ws.stop();
}

#[test]
fn timed_audio_with_attached_pic_has_no_video_track() {
    if !require_ffmpeg_or_skip("attached_pic audio") {
        return;
    }
    let mut ws = Workspace::start();
    generate_audio_with_attached_pic(&ws, "media/cover.m4a");
    let (asset_id, version_id) = ws.import_one("media/cover.m4a");
    let asset = ws.get_asset(&asset_id);
    assert_eq!(asset.asset_class, AssetClass::TimedMedia);
    assert_eq!(asset.version.file_refs[0].mime, "audio/mp4");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect cover audio");
    assert_eq!(inspect.capability.format_id, "m4a");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(inspect.profile.preview_state, ContentPreviewState::Partial);
    assert_eq!(inspect.tracks.len(), 1);
    assert_eq!(inspect.tracks[0].track_id, "a0");
    assert_eq!(inspect.tracks[0].kind, TimedTrackKind::Audio);
    assert!(
        inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "no_video_track")
    );
    assert_eq!(inspect.profile.statistics["video_track_count"], json!(0));
    assert_eq!(inspect.profile.statistics["frame_count"], json!(0));
    let preview_error = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 500,
        sample_rate_hz: Rational::new(24, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
    assert_eq!(preview_error.details["reason"], json!("no_video_track"));
    let export_target = ws._tmp.path().join("cover-export");
    fs::create_dir_all(&export_target).unwrap();
    let export_error = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: export_target.to_string_lossy().into_owned(),
            relative_dir: Some("out".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
            }],
        },
        None,
    ));
    assert_eq!(export_error.code, ErrorCode::UnsupportedType);
    assert_eq!(export_error.details["reason"], json!("no_video_track"));
    let save_error = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id,
            version_id: Some(version_id),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            placement: Some(Placement {
                path: "/cover-save".to_string(),
            }),
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        None,
    ));
    assert_eq!(save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(save_error.details["reason"], json!("no_video_track"));
    ws.stop();
}
