use super::support::*;
use super::*;

fn verify_tool_missing_degradation() {
    // Tool-missing workspace: arbitrary media stays importable/readable and
    // degrades to tool_missing without external tools on PATH.
    let mut missing = Workspace::start_env(&[("PATH", "/nonexistent-shiori-tools")]);
    let fake_video = b"not a real matroska container".to_vec();
    missing.write("media/clip.mkv", &fake_video);
    let root_id = missing.add_root();
    let plan = missing.plan(vec![item("media/clip.mkv")]);
    assert_eq!(plan.success_count, 1, "{plan:?}");
    let commit = missing.commit_plan(&plan);
    assert_eq!(commit.status, JobStatus::Succeeded, "{commit:?}");
    let JobResult::ImportCommit(commit_result) = commit.result.expect("result") else {
        panic!("expected commit");
    };
    let asset_id = commit_result.items[0].asset_id.clone().unwrap();
    let version_id = commit_result.items[0].version_id.clone().unwrap();
    let inspect = missing
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect tool missing");
    assert_eq!(inspect.capability.asset_class, AssetClass::TimedMedia);
    assert!(inspect.capability.supported);
    assert_eq!(
        inspect.capability.preview_via.as_deref(),
        Some("previews.timed")
    );
    assert_eq!(inspect.profile.parse_state, ContentParseState::ToolMissing);
    assert_eq!(
        inspect.profile.preview_state,
        ContentPreviewState::ToolMissing
    );
    assert!(
        inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_missing")
    );
    assert!(inspect.tracks.is_empty());
    for required in ["ffmpeg", "ffprobe"] {
        let tool = inspect
            .profile
            .tools
            .iter()
            .find(|tool| tool.id == required)
            .expect("tool entry");
        assert!(!tool.available);
        assert!(tool.required);
        assert!(tool.version.is_none());
    }
    let formats = missing.admin.content_formats().expect("formats missing");
    let mkv = formats
        .formats
        .iter()
        .find(|format| format.format_id == "mkv")
        .unwrap();
    assert!(
        mkv.tools
            .iter()
            .all(|tool| !tool.available && tool.required),
        "{:?}",
        mkv.tools
    );
    let raw = missing
        .admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("content read tool missing");
    assert_eq!(raw.mime, "video/x-matroska");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&raw.data_base64)
            .unwrap(),
        fake_video
    );
    let preview_error = expect_api_error(missing.admin.previews_timed(&PreviewsTimedParams {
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
    assert_eq!(preview_error.details["reason"], json!("tool_missing"));
    let source_target = missing._tmp.path().join("tool-source");
    fs::create_dir_all(&source_target).unwrap();
    let source_submit = missing
        .admin
        .assets_export(
            &ExportParams {
                target_dir: source_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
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
            Some("tool-source-export"),
        )
        .expect("submit source export tool missing");
    let source_job = missing.wait_job(&source_submit.job_id);
    assert_eq!(source_job.status, JobStatus::Succeeded, "{source_job:?}");
    assert_eq!(
        fs::read(source_target.join("out/items/0000/source/media/clip.mkv")).unwrap(),
        fake_video
    );
    let timed_export_error = expect_api_error(missing.admin.assets_export(
        &ExportParams {
            target_dir: source_target.to_string_lossy().into_owned(),
            relative_dir: Some("timed".to_string()),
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
        Some("tool-timed-export"),
    ));
    assert_eq!(timed_export_error.code, ErrorCode::UnsupportedType);
    assert_eq!(timed_export_error.details["reason"], json!("tool_missing"));
    let save_error = expect_api_error(missing.admin.assets_save_as(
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
                path: "/tool-missing".to_string(),
            }),
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        None,
    ));
    assert_eq!(save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(save_error.details["reason"], json!("tool_missing"));
    let _ = root_id;
    missing.stop();
}

#[test]
fn timed_audio_only_corrupt_validation_and_tool_missing() {
    verify_tool_missing_degradation();

    if !require_ffmpeg_or_skip("audio/corrupt media tests") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let wav_path = ws.root.join("media/tone.wav");
    generate_audio_wav(&wav_path);
    ws.write("media/bad.mp4", b"this is not a valid mp4 container");
    ws.write("notes/plain.txt", b"batch isolation note with keyword");
    let root_id = ws.add_root();
    let plan = ws.plan(vec![
        item("media/tone.wav"),
        item("media/bad.mp4"),
        item("notes/plain.txt"),
    ]);
    assert_eq!(plan.success_count, 3, "{plan:?}");
    assert_eq!(plan.failure_count, 0);
    let commit = ws.commit_plan(&plan);
    assert_eq!(commit.status, JobStatus::Succeeded, "{commit:?}");
    let JobResult::ImportCommit(commit_result) = commit.result.expect("result") else {
        panic!("expected commit");
    };
    let ids: Vec<(String, String)> = commit_result
        .items
        .iter()
        .map(|item| {
            (
                item.asset_id.clone().expect("asset"),
                item.version_id.clone().expect("version"),
            )
        })
        .collect();
    let (audio_asset, audio_version) = ids[0].clone();
    let (bad_asset, bad_version) = ids[1].clone();
    let (text_asset, _) = ids[2].clone();

    // Pure audio: parsed track, partial preview, explicit no_video_track.
    let audio_asset_view = ws.get_asset(&audio_asset);
    assert_eq!(audio_asset_view.asset_class, AssetClass::TimedMedia);
    let audio_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: audio_asset.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect audio");
    assert_eq!(audio_inspect.capability.format_id, "wav");
    assert_eq!(audio_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(
        audio_inspect.profile.preview_state,
        ContentPreviewState::Partial
    );
    assert_eq!(audio_inspect.tracks.len(), 1);
    assert_eq!(audio_inspect.tracks[0].track_id, "a0");
    assert_eq!(audio_inspect.tracks[0].kind, TimedTrackKind::Audio);
    assert_eq!(audio_inspect.tracks[0].codec, "pcm_s16le");
    assert!(
        audio_inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "no_video_track")
    );
    let audio_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: audio_asset.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("content preview audio");
    assert_eq!(audio_preview.kind, ContentPreviewKind::TimedTimeline);
    assert_eq!(audio_preview.timed.as_ref().unwrap().tracks.len(), 1);
    let audio_timed_error = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: audio_asset.clone(),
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
    assert_eq!(audio_timed_error.code, ErrorCode::UnsupportedType);
    assert_eq!(audio_timed_error.details["reason"], json!("no_video_track"));
    let audio_export_target = ws._tmp.path().join("audio-export-target");
    fs::create_dir_all(&audio_export_target).unwrap();
    let audio_export_error = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: audio_export_target.to_string_lossy().into_owned(),
            relative_dir: Some("audio-export".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: audio_asset.clone(),
                version_id: Some(audio_version.clone()),
            }],
        },
        None,
    ));
    assert_eq!(audio_export_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        audio_export_error.details["reason"],
        json!("no_video_track")
    );
    let audio_save_error = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id: audio_asset.clone(),
            version_id: Some(audio_version.clone()),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            placement: Some(Placement {
                path: "/audio".to_string(),
            }),
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        None,
    ));
    assert_eq!(audio_save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(audio_save_error.details["reason"], json!("no_video_track"));

    // Corrupt timed container yields a failed probe profile while staying
    // readable/exportable and isolated from the rest of the batch.
    let bad_view = ws.get_asset(&bad_asset);
    assert_eq!(bad_view.asset_class, AssetClass::TimedMedia);
    let bad_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: bad_asset.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect corrupt");
    assert_eq!(bad_inspect.capability.format_id, "mp4");
    assert_eq!(bad_inspect.profile.parse_state, ContentParseState::Failed);
    assert_eq!(
        bad_inspect.profile.preview_state,
        ContentPreviewState::Failed
    );
    assert!(
        bad_inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "timed_probe_failed")
    );
    assert!(bad_inspect.tracks.is_empty());
    let bad_raw = ws
        .admin
        .content_read(&ContentReadParams {
            asset_id: bad_asset.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("read corrupt source");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&bad_raw.data_base64)
            .unwrap(),
        b"this is not a valid mp4 container"
    );
    let bad_preview = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: bad_asset.clone(),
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
    assert_eq!(bad_preview.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_preview.details["reason"], json!("invalid_timed_media"));
    let bad_export_target = ws._tmp.path().join("bad-source-export");
    fs::create_dir_all(&bad_export_target).unwrap();
    let bad_export = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: bad_export_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: bad_asset.clone(),
                    version_id: Some(bad_version.clone()),
                }],
            },
            Some("bad-source-export"),
        )
        .expect("submit bad source export");
    let bad_export_job = ws.wait_job(&bad_export.job_id);
    assert_eq!(
        bad_export_job.status,
        JobStatus::Succeeded,
        "{bad_export_job:?}"
    );
    assert_eq!(
        fs::read(bad_export_target.join("out/items/0000/source/media/bad.mp4")).unwrap(),
        b"this is not a valid mp4 container"
    );
    let bad_timed_export = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: bad_export_target.to_string_lossy().into_owned(),
            relative_dir: Some("timed".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: bad_asset.clone(),
                version_id: Some(bad_version.clone()),
            }],
        },
        None,
    ));
    assert_eq!(bad_timed_export.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_timed_export.details["reason"],
        json!("invalid_timed_media")
    );

    // Same batch text asset is unaffected.
    let text_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: text_asset.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect batch text");
    assert_eq!(text_inspect.profile.parse_state, ContentParseState::Parsed);
    assert!(text_inspect.units_summary.total > 0);
    assert_eq!(ws.add_root(), root_id);
    ws.stop();
}

// ---------------------------------------------------------------------------
// Cancellation cleanup for timed export and timed save-as
// ---------------------------------------------------------------------------

#[test]
fn timed_unknown_extension_magic_mime_and_deferred_draft_plan() {
    if !require_ffmpeg_or_skip("unknown extension magic mime") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let clip_source = ws._tmp.path().join("clip.mkv");
    generate_clip(&clip_source, CLIP_FRAMES, CLIP_SEED);
    fs::copy(&clip_source, ws.root.join("media/clip.bin")).unwrap();
    let wav_source = ws._tmp.path().join("tone.wav");
    generate_audio_wav(&wav_source);
    fs::copy(&wav_source, ws.root.join("media/tone.bin")).unwrap();
    let plan = ws.plan(vec![item("media/clip.bin"), item("media/tone.bin")]);
    assert_eq!(plan.success_count, 2, "{plan:?}");
    let plan_json: String = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row(
            "SELECT plan_json FROM import_drafts WHERE draft_id = ?1",
            params![plan.draft_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert!(
        !plan_json.contains("media_frames"),
        "timed draft plan embeds frames"
    );
    assert!(plan_json.contains("\"content_deferred\":true"));
    assert!(plan_json.len() < 16_384, "draft plan is unexpectedly large");
    let commit = ws.commit_plan(&plan);
    assert_eq!(commit.status, JobStatus::Succeeded, "{commit:?}");
    let JobResult::ImportCommit(commit) = commit.result.expect("commit result") else {
        panic!("expected import commit");
    };
    let clip_id = commit.items[0].asset_id.clone().unwrap();
    let tone_id = commit.items[1].asset_id.clone().unwrap();
    let clip = ws.get_asset(&clip_id);
    assert_eq!(clip.asset_class, AssetClass::TimedMedia);
    assert_eq!(clip.version.file_refs[0].mime, "video/x-matroska");
    let tone = ws.get_asset(&tone_id);
    assert_eq!(tone.asset_class, AssetClass::TimedMedia);
    assert_eq!(tone.version.file_refs[0].mime, "audio/wav");
    let clip_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: clip_id,
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect magic mkv");
    assert_eq!(clip_inspect.capability.format_id, "mkv");
    assert_eq!(clip_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(clip_inspect.tracks.len(), 1);
    assert_eq!(clip_inspect.tracks[0].kind, TimedTrackKind::Video);
    let tone_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: tone_id,
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect magic wav");
    assert_eq!(tone_inspect.capability.format_id, "wav");
    assert_eq!(tone_inspect.tracks.len(), 1);
    assert_eq!(tone_inspect.tracks[0].kind, TimedTrackKind::Audio);
    ws.stop();
}
