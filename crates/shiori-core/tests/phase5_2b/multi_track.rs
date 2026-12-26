use super::support::*;
use super::*;

fn generate_two_video_clip(video_path: &Path) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw0 = vector_path(video_path, "track0.raw");
    let raw1 = vector_path(video_path, "track1.raw");
    let mut pixels0 = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for _ in 0..(WIDTH * HEIGHT) {
        pixels0.extend_from_slice(&[10, 20, 250, 255]);
    }
    let mut pixels1 = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for _ in 0..(WIDTH * HEIGHT) {
        pixels1.extend_from_slice(&[10, 200, 10, 255]);
    }
    let mut raw_bytes0 = Vec::with_capacity(FRAMES * pixels0.len());
    let mut raw_bytes1 = Vec::with_capacity(FRAMES * pixels1.len());
    for _ in 0..FRAMES {
        raw_bytes0.extend_from_slice(&pixels0);
        raw_bytes1.extend_from_slice(&pixels1);
    }
    fs::write(&raw0, raw_bytes0).unwrap();
    fs::write(&raw1, raw_bytes1).unwrap();
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
        ])
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
        .arg("-i")
        .arg(&raw0)
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-s"])
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
        .arg("-i")
        .arg(&raw1)
        .args([
            "-map", "0:v", "-map", "1:v", "-c:v", "ffv1", "-pix_fmt", "rgba",
        ])
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode two-video clip");
    let _ = fs::remove_file(&raw0);
    let _ = fs::remove_file(&raw1);
}

#[test]
fn two_video_tracks_isolate_analysis_search_similar_and_frame_results() {
    if !require_ffmpeg_or_skip("phase5_2b multi-track test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start();
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let clip_path = ws.root.join("media/two-tracks.mkv");
    generate_two_video_clip(&clip_path);
    let ids = ws.import_items(vec![item("media/two-tracks.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    let index_job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(index_job.status, JobStatus::Succeeded, "{index_job:?}");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect multi-track");
    let video_tracks: Vec<_> = inspect
        .tracks
        .iter()
        .filter(|track| track.kind == TimedTrackKind::Video)
        .collect();
    assert_eq!(video_tracks.len(), 2, "{:?}", inspect.tracks);
    let track_ids: Vec<String> = video_tracks
        .iter()
        .map(|track| track.track_id.clone())
        .collect();
    assert_eq!(track_ids, vec!["v0".to_string(), "v1".to_string()]);

    let ocr_job = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_job.status, JobStatus::Succeeded, "{ocr_job:?}");
    let visual_job = ws.run_batch(TaskKind::VisualEmbedding, &asset_id);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");

    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let mut statement = db
            .prepare(
                "SELECT frame_key, status FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND asset_id = ?1 AND version_id = ?2
                   AND status = 'succeeded' ORDER BY frame_key",
            )
            .unwrap();
        let keys: Vec<String> = statement
            .query_map(params![asset_id, version_id], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            keys.iter().any(|key| key == "v0:f0000"),
            "track 0 frame missing: {keys:?}"
        );
        assert!(
            keys.iter().any(|key| key == "v1:f0000"),
            "track 1 frame missing (units merged?): {keys:?}"
        );
        assert!(
            keys.iter()
                .all(|key| key.starts_with("v0:") || key.starts_with("v1:")),
            "unexpected unqualified timed frame keys: {keys:?}"
        );
    }

    let ocr_units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("ocr_frame".to_string()),
            limit: Some(200),
            cursor: None,
        })
        .expect("ocr units");
    assert!(!ocr_units.items.is_empty());
    assert!(
        ocr_units
            .items
            .iter()
            .all(|unit| unit.track_id.as_deref() == Some("v0")),
        "{:?}",
        ocr_units.items
    );

    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("asset search");
    let card = asset_for_version(&search.items, &version_id).expect("timed card");
    let ocr_matches: Vec<&TimedMatch> = card
        .timed_matches
        .iter()
        .filter(|item| item.hit_basis == TimedHitBasis::Ocr)
        .collect();
    assert!(!ocr_matches.is_empty(), "{card:?}");
    assert!(
        ocr_matches.iter().all(|item| item.track_id == "v0"),
        "OCR matched wrong track: {ocr_matches:?}"
    );

    let frame_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            result_level: Some(SearchResultLevel::Frame),
            limit: Some(50),
            ..Default::default()
        })
        .expect("frame search");
    let target_frames: Vec<&SearchCard> = frame_search
        .items
        .iter()
        .filter(|card| card.version_id == version_id)
        .collect();
    assert!(!target_frames.is_empty(), "{frame_search:?}");
    let mut ocr_frame_cards = 0usize;
    for card in &target_frames {
        assert_eq!(card.result_level, Some(SearchResultLevel::Frame));
        let timed = card.timed_match.as_ref().expect("timed frame match");
        assert_eq!(timed.frame_key, card.frame_key);
        assert!(card.time_ms.is_some());
        assert!(matches!(timed.track_id.as_str(), "v0" | "v1"));
        if timed.hit_basis == TimedHitBasis::Ocr {
            ocr_frame_cards += 1;
            assert_eq!(timed.track_id, "v0", "{card:?}");
        }
    }
    assert!(
        ocr_frame_cards > 0,
        "frame search returned no OCR frames: {frame_search:?}"
    );

    let similar = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(asset_id.clone()),
                version_id: Some(version_id.clone()),
                sequence_name: None,
                frame_key: None,
                track_id: Some("v1".to_string()),
                time_ms: Some(500),
                candidate_set_id: None,
                index: None,
            },
            granularity: Some(FindSimilarGranularity::Frame),
            limit: Some(50),
            filters: Some(SearchFilters {
                asset_class: Some(AssetClass::TimedMedia),
                ..Default::default()
            }),
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: Some(true),
            cursor: None,
        })
        .expect("timed find_similar");
    assert_eq!(similar.reference.track_id.as_deref(), Some("v1"));
    assert_eq!(similar.reference.time_ms, Some(500));
    assert!(similar.reference.start_ms.is_some_and(|start| start <= 500));
    let similar_track1: Vec<&TimedMatch> = similar
        .items
        .iter()
        .filter_map(|card| card.timed_match.as_ref())
        .filter(|item| item.hit_basis == TimedHitBasis::Similar && item.track_id == "v1")
        .collect();
    assert!(
        similar_track1
            .iter()
            .any(|item| item.similarity.is_some_and(|similarity| similarity > 0.99)),
        "track 1 self-similarity missing: {similar:?}"
    );
}

#[test]
fn content_preview_timed_filters_by_unit_and_time_and_capabilities_omit_transcription_space() {
    if !require_ffmpeg_or_skip("phase5_2b preview/capabilities test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start();
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(0),
                max_concurrency: Some(2),
            },
            Some("preview-settings"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let capabilities = ws
        .admin
        .analysis_capabilities(&AnalysisCapabilitiesParams {})
        .expect("capabilities");
    let stub_view = capabilities
        .providers
        .iter()
        .find(|provider| provider.provider_id == "stub")
        .expect("stub provider");
    let transcription = stub_view
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Transcription)
        .expect("transcription capability");
    assert!(transcription.space_id.is_none(), "{transcription:?}");
    assert!(transcription.dimensions.is_empty());
    assert_eq!(capabilities.tasks.len(), 5);
    let transcription_task = capabilities
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Transcription)
        .expect("transcription task");
    assert!(transcription_task.active_space_id.is_none());
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams { task_kind: None })
        .expect("index status");
    assert_eq!(status.heads.len(), 5);
    assert!(
        status
            .heads
            .iter()
            .all(|head| head.task_kind != TaskKind::Transcription
                || (head.head.is_none() && head.coverage.is_none()))
    );

    let clip_path = ws.root.join("media/preview.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    ws.write(
        "media/preview.srt",
        sidecar_srt("lantern preview", "second lantern").as_bytes(),
    );
    let ids = ws.import_items(vec![ImportManifestItem {
        source: "media/preview.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/preview.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }]);
    let (asset_id, version_id) = ids[0].clone();
    let _ = ws.wait_media_index(&asset_id, &version_id);
    let units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("subtitle_cue".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("subtitle units");
    let first = units
        .items
        .iter()
        .min_by_key(|unit| unit.order_index)
        .expect("first cue");
    assert_eq!(first.track_id.as_deref(), Some("sub0"));
    assert_eq!(
        first.locator.get("relative_path").and_then(Value::as_str),
        Some("media/preview.srt")
    );
    let preview_unit = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            unit_id: Some(first.unit_id.clone()),
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("preview by unit");
    assert_eq!(preview_unit.blocks.len(), 1, "{:?}", preview_unit.blocks);
    assert_eq!(
        preview_unit.blocks[0].unit_id.as_deref(),
        Some(first.unit_id.as_str())
    );
    assert!(preview_unit.blocks[0].text.contains("lantern"));
    assert!(preview_unit.timed.is_some());
    let preview_time = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            unit_id: None,
            page: None,
            time_ms: Some(700),
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("preview by time");
    let timed_blocks: Vec<_> = preview_time
        .blocks
        .iter()
        .filter(|block| {
            block.kind == "subtitle_cue"
                && block.locator.get("start_ms").and_then(Value::as_u64) == Some(500)
        })
        .collect();
    assert!(!timed_blocks.is_empty(), "{:?}", preview_time.blocks);
    let preview_gap = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            unit_id: None,
            page: None,
            time_ms: Some(1500),
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("preview gap");
    assert!(preview_gap.blocks.is_empty(), "{:?}", preview_gap.blocks);
    let missing_unit = expect_api_error(ws.admin.content_preview(&ContentPreviewParams {
        asset_id: asset_id.clone(),
        version_id: Some(version_id.clone()),
        unit_id: Some("cu_missing".to_string()),
        page: None,
        time_ms: None,
        max_chars: None,
        limit: None,
        ..Default::default()
    }));
    assert_eq!(missing_unit.code, ErrorCode::NotFound);

    // Non-timed assets must reject timed-only reference fields explicitly.
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
        .unwrap();
    fs::write(ws.root.join("media/frame.png"), png_bytes).unwrap();
    let png_ids = ws.import_items(vec![item("media/frame.png")]);
    let (png_id, png_version) = png_ids[0].clone();
    let track_error = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(png_id.clone()),
            version_id: Some(png_version.clone()),
            sequence_name: None,
            frame_key: None,
            track_id: Some("v0".to_string()),
            time_ms: None,
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(track_error.code, ErrorCode::InvalidRequest);
    assert_eq!(track_error.details["field"], json!("reference.track_id"));
    assert_eq!(
        track_error.details["reason"],
        json!("unsupported_asset_class")
    );
    let time_error = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(png_id),
            version_id: Some(png_version),
            sequence_name: None,
            frame_key: None,
            track_id: None,
            time_ms: Some(100),
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(time_error.code, ErrorCode::InvalidRequest);
    assert_eq!(time_error.details["field"], json!("reference.time_ms"));
    assert_eq!(
        time_error.details["reason"],
        json!("unsupported_asset_class")
    );
}
