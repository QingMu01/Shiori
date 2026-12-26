use super::support::*;
use super::*;

fn generate_audio_offset_clip(video_path: &Path) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = vector_path(video_path, "raw");
    let wav_path = vector_path(video_path, "wav");
    let mut raw = Vec::with_capacity(50 * (WIDTH * HEIGHT * 4) as usize);
    for index in 0..50 {
        raw.extend_from_slice(&frame_pixels(index));
    }
    fs::write(&raw_path, &raw).unwrap();
    write_wav(&wav_path, 16_000, 1_000, &[(0, 600, 440.0)]);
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
        .arg(&raw_path)
        .args(["-itsoffset", "1.0", "-i"])
        .arg(&wav_path)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "ffv1",
            "-pix_fmt",
            "rgba",
            "-c:a",
            "pcm_s16le",
            "-t",
            "2.0",
        ])
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(
        status.success(),
        "ffmpeg failed to encode offset audio clip"
    );
    let _ = fs::remove_file(&raw_path);
    let _ = fs::remove_file(&wav_path);
}

#[test]
fn vfr_frame_time_range_and_at_time_helpers() {
    use shiori_api::{Rational, TimedTrackKind, TimedTrackView};
    use shiori_core::timed::{StoredMediaFrame, media_frame_at_time, media_frame_time_range};
    let track = TimedTrackView {
        track_id: "v0".to_string(),
        stream_index: 0,
        kind: TimedTrackKind::Video,
        codec: "ffv1".to_string(),
        codec_tag: None,
        time_base: Rational::new(1, 1000),
        start_pts: 500,
        duration_pts: Some(2000),
        duration_ms: Some(2000),
        frame_rate: Some(Rational::new(25, 1)),
        width: Some(16),
        height: Some(16),
        sar: None,
        rotation: None,
        display_width: Some(16),
        display_height: Some(16),
        language: None,
        metadata: json!({}),
    };
    let frames = vec![
        StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: "f0000".to_string(),
            decode_index: 0,
            source_pts_ticks: 500,
            duration_ticks: Some(80),
            keyframe: true,
            sample_roles: vec![],
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: None,
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        },
        StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: "f0001".to_string(),
            decode_index: 1,
            source_pts_ticks: 640,
            duration_ticks: Some(20),
            keyframe: false,
            sample_roles: vec![],
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: None,
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        },
        StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: "f0002".to_string(),
            decode_index: 2,
            source_pts_ticks: 900,
            duration_ticks: Some(1600),
            keyframe: false,
            sample_roles: vec![],
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: None,
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        },
    ];
    assert_eq!(
        media_frame_time_range(&track, &frames, &frames[0]),
        (0, 140)
    );
    assert_eq!(
        media_frame_time_range(&track, &frames, &frames[1]),
        (140, 400)
    );
    assert_eq!(
        media_frame_time_range(&track, &frames, &frames[2]),
        (400, 2000)
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 0).unwrap().frame_key,
        "f0000"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 139).unwrap().frame_key,
        "f0000"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 140).unwrap().frame_key,
        "f0001"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 399).unwrap().frame_key,
        "f0001"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 400).unwrap().frame_key,
        "f0002"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 1999)
            .unwrap()
            .frame_key,
        "f0002"
    );
}

// ---------------------------------------------------------------------------
// Regression tests: multi-track isolation, force/cancel, audio offset,
// rebuild/cache consistency and deterministic units
// ---------------------------------------------------------------------------

#[test]
fn audio_offset_clip_uses_start_pts_for_audition_and_transcription() {
    if !require_ffmpeg_or_skip("phase5_2b audio offset test") {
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
            Some("offset-settings"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let clip_path = ws.root.join("media/offset.mkv");
    generate_audio_offset_clip(&clip_path);
    let ids = ws.import_items(vec![item("media/offset.mkv")]);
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
        .expect("inspect offset");
    let audio_track = inspect
        .tracks
        .iter()
        .find(|track| track.kind == TimedTrackKind::Audio)
        .expect("audio track");
    assert_ne!(audio_track.start_pts, 0, "{audio_track:?}");

    let audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(600),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(true),
        })
        .expect("offset audition");
    let wav = base64::engine::general_purpose::STANDARD
        .decode(audition.data_base64.as_deref().expect("inline audition"))
        .unwrap();
    assert!(wav.len() > 44, "audition clip was empty");
    let (_, samples) = analyze_wav(&wav);
    assert!(!samples.is_empty());
    let rms = (samples
        .iter()
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>()
        / samples.len() as f64)
        .sqrt();
    assert!(rms > 100.0, "offset audition produced silence (rms={rms})");

    let transcription_job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(
        transcription_job.status,
        JobStatus::Succeeded,
        "{transcription_job:?}"
    );
    let units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("transcript_segment".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("transcript units");
    assert!(
        units.items.iter().any(|unit| {
            unit.track_id.as_deref() == Some(audio_track.track_id.as_str())
                && unit.start_ms.is_some_and(|start| start <= 100)
        }),
        "{:?}",
        units.items
    );
}
