use super::support::*;
use super::*;

fn active_media_index_jobs(library: &Path, asset_id: &str, version_id: &str) -> i64 {
    let db = Connection::open(library.join("catalog.db")).unwrap();
    db.query_row(
        "SELECT COUNT(*) FROM jobs
         WHERE kind = 'media_index' AND status IN ('queued', 'running')
           AND json_extract(payload_json, '$.asset_id') = ?1
           AND json_extract(payload_json, '$.version_id') = ?2",
        params![asset_id, version_id],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn media_index_cancel_resume_and_tool_missing_degrade() {
    if !require_ffmpeg_or_skip("media index cancel test") {
        return;
    }
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_MEDIA_INDEX_DELAY_MS", "60")]);
    let clip_path = ws.root.join("media/cancel.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    let ids = ws.import_items(vec![item("media/cancel.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    // Find the queued/running media index job and cancel it mid-flight.
    let deadline = Instant::now() + Duration::from_secs(10);
    let job_id = loop {
        let list = ws
            .admin
            .jobs_list(&JobsListParams {
                kind: Some(JobKind::MediaIndex),
                limit: Some(10),
                ..Default::default()
            })
            .expect("jobs list");
        if let Some(job) = list
            .jobs
            .iter()
            .find(|job| matches!(job.status, JobStatus::Queued | JobStatus::Running))
        {
            break job.job_id.clone();
        }
        assert!(Instant::now() < deadline, "media index job not observed");
        std::thread::sleep(Duration::from_millis(10));
    };
    // Wait for the first frame checkpoint before requesting cancellation so
    // the partial checkpoint path is deterministic.
    let checkpoint_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let count: i64 = {
            let db = Connection::open(ws.library.join("catalog.db")).unwrap();
            db.query_row(
                "SELECT COUNT(*) FROM media_checkpoints WHERE version_id = ?1 AND stage = 'frames'",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap()
        };
        if count > 0 {
            break;
        }
        assert!(
            Instant::now() < checkpoint_deadline,
            "media index frame checkpoint not created"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let cancelled = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: job_id.clone(),
            reason: Some("phase5_2b cancel".to_string()),
        })
        .expect("cancel media index");
    assert_eq!(cancelled.kind, JobKind::MediaIndex);
    assert!(
        cancelled.cancelled
            || cancelled.status == JobStatus::Cancelled
            || cancelled.cancel_outcome == JobCancelOutcome::CancelRequested,
        "{cancelled:?}"
    );
    let final_job = ws.wait_job(&job_id);
    assert_eq!(final_job.status, JobStatus::Cancelled, "{final_job:?}");
    assert!(final_job.history.len() >= 2, "{final_job:?}");
    // Cancel keeps completed checkpoints and does not publish a done state.
    let index_state: (String, i64) = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let status: Option<String> = db
            .query_row(
                "SELECT status FROM media_index_state WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .ok();
        let checkpoints: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_checkpoints WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        (status.unwrap_or_else(|| "none".to_string()), checkpoints)
    };
    assert_ne!(index_state.0, "done", "{index_state:?}");
    assert!(index_state.1 > 0, "{index_state:?}");

    // Resubmit without force resumes from the checkpoint and finishes.
    let resumed = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(false),
            },
            Some("resume-media-index"),
        )
        .expect("resubmit media index");
    assert!(!resumed.reused);
    let resumed_job = ws.wait_job(&resumed.job_id);
    assert_eq!(resumed_job.status, JobStatus::Succeeded, "{resumed_job:?}");
    let index = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect resumed")
        .timed_index
        .expect("timed index");
    assert_eq!(index.status, "done", "{index:?}");
    let repeated = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(false),
            },
            Some("repeat-media-index"),
        )
        .expect("reuse done state");
    assert!(repeated.reused, "{repeated:?}");
    assert_eq!(repeated.job_id, resumed.job_id);
    ws.stop();

    // Tool-missing workspace: media remains readable and sidecar subtitles are
    // still indexed while derived media stages degrade with tool_missing.
    let mut missing = Workspace::start_env(&[("PATH", "/nonexistent-shiori-tools")]);
    missing.write("media/clip.mkv", b"not a real matroska container");
    missing.write(
        "media/clip.srt",
        sidecar_srt("lantern alpha", "lantern beta").as_bytes(),
    );
    let ids = missing.import_items(vec![ImportManifestItem {
        source: "media/clip.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/clip.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }]);
    let (asset_id, version_id) = ids[0].clone();
    let job = missing.wait_media_index(&asset_id, &version_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::MediaIndex(result) = job.result.expect("result") else {
        panic!("expected media index result");
    };
    assert!(result.tool_missing);
    assert_eq!(result.status, "partial");
    let inspect = missing
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect tool missing");
    assert_eq!(inspect.profile.parse_state, ContentParseState::ToolMissing);
    assert_eq!(inspect.units_summary.kinds.get("subtitle_cue"), Some(&2));
    assert!(inspect.timed_index.is_some());
    let search = missing
        .admin
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("search subtitles without tools");
    assert_eq!(search.items.len(), 1);
    let audition_error = expect_api_error(missing.admin.content_audition(&ContentAuditionParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        start_ms: 0,
        end_ms: Some(500),
        duration_ms: None,
        sample_rate_hz: None,
        channels: None,
        inline: None,
    }));
    assert_eq!(audition_error.details["reason"], json!("tool_missing"));
    // Source remains readable through content.read.
    let raw = missing
        .admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: None,
            file_role: Some(FileRole::Primary),
            ordinal: Some(0),
            offset: Some(0),
            max_bytes: Some(128),
        })
        .expect("read source without tools");
    assert_eq!(raw.mime, "video/x-matroska");
}

#[test]
fn media_index_restart_resumes_from_checkpoint() {
    if !require_ffmpeg_or_skip("media index restart test") {
        return;
    }
    let mut ws = Workspace::start_env(&[
        ("SHIORI_TEST_MEDIA_INDEX_DELAY_MS", "50"),
        ("SHIORI_TEST_FAULT_POINTS", "media_index.after_chunk"),
    ]);
    let clip_path = ws.root.join("media/restart.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    let ids = ws.import_items(vec![item("media/restart.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    shiori_testkit::wait::wait_until("core abort at fault point", Duration::from_secs(20), || {
        ws.proc
            .as_mut()
            .and_then(|proc| proc.wait_exit(Duration::from_millis(0)))
    });
    ws.envs.retain(|(key, _)| key != "SHIORI_TEST_FAULT_POINTS");
    ws.envs
        .retain(|(key, _)| key != "SHIORI_TEST_MEDIA_INDEX_DELAY_MS");
    ws.restart();
    let job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert!(
        job.history.iter().any(|entry| entry.kind == "retry"
            && entry.detail.get("reason").and_then(Value::as_str) == Some("interrupted")),
        "{job:?}"
    );
    let JobResult::MediaIndex(result) = job.result.expect("result") else {
        panic!("expected media index result");
    };
    assert_eq!(result.status, "done", "{result:?}");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect restarted");
    let index = inspect.timed_index.expect("timed index");
    assert_eq!(index.status, "done");
    assert!(
        index
            .checkpoints
            .iter()
            .any(|checkpoint| checkpoint.stage == "frames" && checkpoint.status == "done")
    );
}

#[test]
fn media_index_force_reuses_active_job_and_keeps_deterministic_units() {
    if !require_ffmpeg_or_skip("phase5_2b force reuse test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_MEDIA_INDEX_DELAY_MS", "80")]);
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(0),
                max_concurrency: Some(4),
            },
            Some("force-settings"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let clip_path = ws.root.join("media/force.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    ws.write(
        "media/force.srt",
        sidecar_srt("force first cue", "force second cue").as_bytes(),
    );
    let ids = ws.import_items(vec![ImportManifestItem {
        source: "media/force.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/force.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }]);
    let (asset_id, version_id) = ids[0].clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    let active_job_id = loop {
        let list = ws
            .admin
            .jobs_list(&JobsListParams {
                kind: Some(JobKind::MediaIndex),
                limit: Some(10),
                ..Default::default()
            })
            .expect("jobs list");
        if let Some(job) = list
            .jobs
            .iter()
            .find(|job| matches!(job.status, JobStatus::Queued | JobStatus::Running))
        {
            break job.job_id.clone();
        }
        assert!(Instant::now() < deadline, "media index job not observed");
        std::thread::sleep(Duration::from_millis(5));
    };
    let forced = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(true),
            },
            Some("force-while-active"),
        )
        .expect("force submit");
    assert!(forced.reused, "{forced:?}");
    assert_eq!(forced.job_id, active_job_id);
    assert_eq!(
        active_media_index_jobs(&ws.library, &asset_id, &version_id),
        1
    );
    let first_job = ws.wait_job(&forced.job_id);
    assert_eq!(first_job.status, JobStatus::Succeeded, "{first_job:?}");
    let _ = ws.wait_media_index(&asset_id, &version_id);

    let ocr_job = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_job.status, JobStatus::Succeeded, "{ocr_job:?}");
    let before = subtitle_unit_snapshot(&mut ws, &asset_id, &version_id);
    assert_eq!(before.len(), 2, "{before:?}");
    let forced_rerun = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(true),
            },
            Some("force-after-done"),
        )
        .expect("force rerun");
    assert!(!forced_rerun.reused);
    let rerun_job = ws.wait_job(&forced_rerun.job_id);
    assert_eq!(rerun_job.status, JobStatus::Succeeded, "{rerun_job:?}");
    let _ = ws.wait_media_index(&asset_id, &version_id);
    let after = subtitle_unit_snapshot(&mut ws, &asset_id, &version_id);
    assert_eq!(before, after, "forced rerun changed subtitle units");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after rerun")
        .timed_index
        .expect("timed index");
    assert_eq!(inspect.status, "done");
}

#[test]
fn media_index_cancel_after_final_audio_stage_does_not_mark_done() {
    if !require_ffmpeg_or_skip("phase5_2b final audio cancel test") {
        return;
    }
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_MEDIA_INDEX_AUDIO_DELAY_MS", "1200")]);
    let clip_path = ws.root.join("media/audio-cancel.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    let ids = ws.import_items(vec![item("media/audio-cancel.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    let job_id = {
        let list = ws
            .admin
            .jobs_list(&JobsListParams {
                kind: Some(JobKind::MediaIndex),
                limit: Some(10),
                ..Default::default()
            })
            .expect("jobs list");
        list.jobs
            .iter()
            .find(|job| matches!(job.status, JobStatus::Queued | JobStatus::Running))
            .map(|job| job.job_id.clone())
            .expect("active media index job")
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let audio_done: i64 = {
            let db = Connection::open(ws.library.join("catalog.db")).unwrap();
            db.query_row(
                "SELECT COUNT(*) FROM media_checkpoints
                 WHERE version_id = ?1 AND stage = 'audio_waveform' AND status = 'done'",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap()
        };
        if audio_done > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "audio checkpoint not observed");
        std::thread::sleep(Duration::from_millis(5));
    }
    let cancelled = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: job_id.clone(),
            reason: Some("final audio stage".to_string()),
        })
        .expect("cancel after audio");
    assert!(
        cancelled.cancelled
            || cancelled.cancel_outcome == JobCancelOutcome::CancelRequested
            || cancelled.cancel_outcome == JobCancelOutcome::Cancelled,
        "{cancelled:?}"
    );
    let final_job = ws.wait_job(&job_id);
    assert_eq!(final_job.status, JobStatus::Cancelled, "{final_job:?}");
    let state: Option<String> = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row(
            "SELECT status FROM media_index_state WHERE version_id = ?1",
            params![version_id],
            |row| row.get(0),
        )
        .ok()
    };
    assert_ne!(state.as_deref(), Some("done"), "{state:?}");
    let resumed = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(false),
            },
            Some("resume-after-audio-cancel"),
        )
        .expect("resume media index");
    assert!(!resumed.reused);
    let resumed_job = ws.wait_job(&resumed.job_id);
    assert_eq!(resumed_job.status, JobStatus::Succeeded, "{resumed_job:?}");
    let _ = ws.wait_media_index(&asset_id, &version_id);
}
