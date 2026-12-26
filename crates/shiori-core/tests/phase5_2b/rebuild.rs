use super::support::*;
use super::*;

#[test]
fn rebuild_index_clears_media_derived_and_gc_covers_media_cache() {
    if !require_ffmpeg_or_skip("phase5_2b rebuild media test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start();
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(0),
                max_concurrency: Some(4),
            },
            Some("rebuild-settings"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let clip_path = ws.root.join("media/rebuild.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0), (1600, 2400, 660.0)]);
    ws.write(
        "media/rebuild.srt",
        sidecar_srt("lantern rebuild", "second lantern").as_bytes(),
    );
    let ids = ws.import_items(vec![ImportManifestItem {
        source: "media/rebuild.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/rebuild.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }]);
    let (asset_id, version_id) = ids[0].clone();
    let index_job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(index_job.status, JobStatus::Succeeded, "{index_job:?}");
    let ocr_job = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_job.status, JobStatus::Succeeded, "{ocr_job:?}");
    let transcript_job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(
        transcript_job.status,
        JobStatus::Succeeded,
        "{transcript_job:?}"
    );
    let before_ocr = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("search before rebuild");
    assert!(asset_for_version(&before_ocr.items, &version_id).is_some());
    let before_transcript = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("search transcript before rebuild");
    assert!(asset_for_version(&before_transcript.items, &version_id).is_some());

    let audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition before rebuild");
    let audition_path = ws
        .library
        .join("derived")
        .join("audition")
        .join(format!("{}.wav", audition.cache_key));
    assert!(audition_path.is_file());
    let mut blob_files = Vec::new();
    collect_files_recursive(&ws.library.join("blobs"), &mut blob_files);
    assert!(!blob_files.is_empty());

    let rebuilt = ws
        .admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::All),
            },
            Some("rebuild-media-all"),
        )
        .expect("rebuild all");
    assert_eq!(rebuilt.scope, "all");
    assert!(
        !audition_path.exists(),
        "audition cache file was not removed"
    );
    assert!(
        blob_files.iter().all(|path| path.is_file()),
        "rebuild touched source blobs"
    );
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let ocr_units: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM content_units WHERE version_id = ?1 AND unit_kind = 'ocr_frame'",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        let transcript_units: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM content_units WHERE version_id = ?1 AND unit_kind = 'transcript_segment'",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(ocr_units, 0);
        assert_eq!(transcript_units, 0);
        let media_frames: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_frames WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(media_frames, 0);
        let media_state: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_index_state WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(media_state, 0);
    }
    let after_ocr_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("search after rebuild");
    assert!(
        asset_for_version(&after_ocr_search.items, &version_id).is_none(),
        "old OCR remained searchable after rebuild: {after_ocr_search:?}"
    );
    let after_transcript_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("search transcript after rebuild");
    assert!(
        asset_for_version(&after_transcript_search.items, &version_id).is_none(),
        "old transcript remained searchable after rebuild: {after_transcript_search:?}"
    );

    let repair_deadline = Instant::now() + Duration::from_secs(30);
    let inspect = loop {
        let inspect = ws
            .admin
            .content_inspect(&ContentInspectParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                include_units: Some(true),
                units_limit: Some(200),
                units_cursor: None,
            })
            .expect("inspect after repair");
        if inspect
            .timed_index
            .as_ref()
            .is_some_and(|index| index.status == "done")
        {
            break inspect;
        }
        assert!(
            Instant::now() < repair_deadline,
            "media index repair did not finish: {inspect:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        inspect
            .timed_index
            .as_ref()
            .map(|index| index.status.as_str()),
        Some("done")
    );
    assert_eq!(
        subtitle_unit_snapshot(&mut ws, &asset_id, &version_id).len(),
        2,
        "sidecar subtitles should be restored by repair"
    );

    // Audition cache file missing -> rebuilt; derived_outputs cleared -> filled on hit.
    let rebuilt_audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition after rebuild");
    assert!(audition_path.is_file());
    assert!(
        ws.library
            .join("derived/audition")
            .join(format!("{}.wav", rebuilt_audition.cache_key))
            .is_file()
    );
    fs::remove_file(&audition_path).unwrap();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute(
            "DELETE FROM derived_outputs WHERE cache_key = ?1",
            params![rebuilt_audition.cache_key],
        )
        .unwrap();
    }
    let regenerated = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition file missing rebuild");
    assert!(audition_path.is_file());
    assert_eq!(regenerated.sha256, rebuilt_audition.sha256);
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let row: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE cache_key = ?1 AND output_kind = 'audition'",
                params![regenerated.cache_key],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(row, 1);
        db.execute(
            "DELETE FROM derived_outputs WHERE cache_key = ?1",
            params![regenerated.cache_key],
        )
        .unwrap();
    }
    let cached_hit = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition cache hit refills derived_outputs");
    assert_eq!(cached_hit.sha256, regenerated.sha256);
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let row: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE cache_key = ?1 AND output_kind = 'audition'",
                params![cached_hit.cache_key],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(row, 1);
    }
    // Corrupted cache files that still carry a RIFF prefix must be rejected
    // against the derived hash and rebuilt from the source.
    let original_wav = fs::read(&audition_path).unwrap();
    let mut corrupted = original_wav.clone();
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    fs::write(&audition_path, &corrupted).unwrap();
    let repaired_from_corruption = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition corrupted cache repaired");
    assert_eq!(repaired_from_corruption.sha256, cached_hit.sha256);
    assert_eq!(fs::read(&audition_path).unwrap(), original_wav);
    fs::write(&audition_path, &original_wav[..45]).unwrap();
    let repaired_from_truncation = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition truncated cache repaired");
    assert_eq!(repaired_from_truncation.sha256, cached_hit.sha256);
    assert_eq!(fs::read(&audition_path).unwrap(), original_wav);

    // GC removes orphaned media cache files without touching referenced or source files.
    let orphan_dir = ws.library.join("derived/media_frames/orphan/v9");
    fs::create_dir_all(&orphan_dir).unwrap();
    let orphan_path = orphan_dir.join("f9999.png");
    fs::write(&orphan_path, b"orphan").unwrap();
    ws.admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            Some("gc-media-cache"),
        )
        .expect("gc media cache");
    assert!(!orphan_path.exists(), "orphan media cache was not removed");
    assert!(audition_path.is_file(), "referenced audition cache removed");
    assert!(
        blob_files.iter().all(|path| path.is_file()),
        "gc touched source blobs"
    );

    // Re-running analysis restores OCR/transcript search after repair.
    let ocr_again = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_again.status, JobStatus::Succeeded, "{ocr_again:?}");
    let transcript_again = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(
        transcript_again.status,
        JobStatus::Succeeded,
        "{transcript_again:?}"
    );
    let restored_ocr = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("search OCR after repair");
    assert!(asset_for_version(&restored_ocr.items, &version_id).is_some());
    let restored_transcript = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("search transcript after repair");
    assert!(asset_for_version(&restored_transcript.items, &version_id).is_some());
}
