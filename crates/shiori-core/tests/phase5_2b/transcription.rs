use super::support::*;
use super::*;

#[test]
fn transcription_failures_local_locality_coverage_and_usage() {
    if !require_ffmpeg_or_skip("transcription locality test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_HTTP_TIMEOUT_MS", "250")]);
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            Some("settings-local"),
        )
        .expect("settings");
    // Local deployment: transcription runs locally, external call count is 0.
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::Local, Vec::new());
    let wav_path = ws.root.join("media/speech.wav");
    write_wav(&wav_path, 16_000, 2_000, &[(0, 700, 440.0)]);
    let ids = ws.import_items(vec![item("media/speech.wav")]);
    let (asset_id, _) = ids[0].clone();
    let job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams { day: None })
        .expect("usage");
    assert_eq!(usage.external_calls, 0, "{usage:?}");
    assert!(usage.local_calls >= 1, "{usage:?}");
    let entries = usage
        .entries
        .iter()
        .filter(|entry| entry.task_kind == TaskKind::Transcription)
        .collect::<Vec<_>>();
    assert!(!entries.is_empty());
    assert!(entries.iter().all(|entry| !entry.external));
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let external_logs: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_outbound_log
                 WHERE task_kind = 'transcription' AND external = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(external_logs, 0);
    }
    let coverage = ws
        .admin
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: Some(vec![asset_id.clone()]),
            collection_id: None,
        })
        .expect("coverage");
    let task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Transcription)
        .expect("transcription coverage");
    assert_eq!(task.covered_assets, 1, "{task:?}");
    assert_eq!(task.units_succeeded, 1);
    let caps = ws
        .admin
        .analysis_capabilities(&AnalysisCapabilitiesParams::default())
        .expect("capabilities");
    assert!(caps.tasks.iter().any(|task| {
        task.task_kind == TaskKind::Transcription && task.local && !task.requires_outbound
    }));

    // Provider failure modes leave units failed without corrupting other data.
    let second_path = ws.root.join("media/speech2.wav");
    write_wav(&second_path, 16_000, 2_000, &[(0, 600, 660.0)]);
    let ids2 = ws.import_items(vec![item("media/speech2.wav")]);
    let (asset2, _) = ids2[0].clone();
    for (attempt, (mode, expected_reason)) in [
        (
            StubMode::Raw(json!({"segments": [{"start_ms": 0, "end_ms": 99999, "text": "bad"}]})),
            "provider_invalid_schema",
        ),
        (StubMode::Status(500), "provider_http_status"),
        (StubMode::Slow(800), "provider_timeout"),
    ]
    .into_iter()
    .enumerate()
    {
        stub.set_mode(mode);
        let submit = ws
            .admin
            .analysis_batch_submit(
                &AnalysisBatchParams {
                    task_kind: TaskKind::Transcription,
                    asset_ids: Some(vec![asset2.clone()]),
                    asset_class: None,
                    collection_id: None,
                    retry_failed: if attempt == 0 { None } else { Some(true) },
                },
                None,
            )
            .expect("submit failure batch");
        let job = ws.wait_job(&submit.job_id);
        assert!(
            matches!(job.status, JobStatus::Failed | JobStatus::Partial),
            "{expected_reason}: {job:?}"
        );
        let JobResult::AnalysisBatch(batch) = job.result.expect("batch result") else {
            panic!("expected batch");
        };
        let failed = batch
            .items
            .iter()
            .find(|item| item.status == "failed")
            .unwrap_or_else(|| panic!("expected failed item: {batch:?}"));
        assert_eq!(
            failed.error.as_ref().map(|error| error.reason.as_str()),
            Some(expected_reason),
            "{batch:?}"
        );
    }
    // Invalid provider response never wrote transcript segments for asset2.
    stub.set_mode(StubMode::Normal);
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            filters: SearchFilters {
                asset_class: Some(AssetClass::TimedMedia),
                ..Default::default()
            },
            ..Default::default()
        })
        .expect("search after failures");
    assert!(search.items.iter().all(|card| card.asset_id != asset2));
}

#[test]
fn transcription_long_file_segments_and_audition_limits() {
    if !require_ffmpeg_or_skip("long transcription test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_HTTP_TIMEOUT_MS", "10000")]);
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(1000),
                max_concurrency: Some(2),
            },
            Some("settings-long"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::Local, Vec::new());
    let wav_path = ws.root.join("media/long.wav");
    write_wav(
        &wav_path,
        16_000,
        35_000,
        &[(0, 500, 440.0), (31_000, 31_500, 660.0)],
    );
    let ids = ws.import_items(vec![item("media/long.wav")]);
    let (asset_id, version_id) = ids[0].clone();
    let job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::AnalysisBatch(batch) = job.result.expect("batch result") else {
        panic!("expected batch");
    };
    assert_eq!(batch.items.len(), 2, "{batch:?}");
    assert!(
        batch.items.iter().all(|item| item.status == "succeeded"),
        "{batch:?}"
    );
    let mut calls: Vec<Value> = stub
        .calls()
        .into_iter()
        .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some("transcription"))
        .collect();
    calls.sort_by_key(|call| call["input"]["start_ms"].as_u64().unwrap_or(0));
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0]["input"]["start_ms"], json!(0));
    assert_eq!(calls[0]["input"]["end_ms"], json!(30_000));
    assert_eq!(calls[1]["input"]["start_ms"], json!(30_000));
    assert_eq!(calls[1]["input"]["end_ms"], json!(35_000));
    for call in &calls {
        let duration = call["input"]["duration_ms"].as_u64().unwrap();
        assert!(duration <= 30_000);
        let wav = decode_base64(&call["input"], "audio_base64");
        assert!(wav.len() < 2_000_000, "chunk audio must stay bounded");
    }
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect long");
    assert_eq!(inspect.timed_index.unwrap().status, "done");
    let units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("transcript_segment".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("long transcript units");
    assert!(units.items.iter().any(|unit| unit.start_ms == Some(0)));
    assert!(
        units
            .items
            .iter()
            .any(|unit| unit.start_ms.is_some_and(|start| start >= 30_000))
    );
    assert!(
        units
            .items
            .iter()
            .any(|unit| unit.start_ms.is_some_and(|start| start >= 31_000))
    );
    let coverage = ws
        .admin
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: Some(vec![asset_id.clone()]),
            collection_id: None,
        })
        .expect("long coverage");
    let task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Transcription)
        .unwrap();
    assert_eq!(task.covered_assets, 1);
    assert_eq!(task.units_succeeded, 2);
    let too_long = expect_api_error(ws.admin.content_audition(&ContentAuditionParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        start_ms: 0,
        end_ms: Some(35_000),
        duration_ms: None,
        sample_rate_hz: None,
        channels: None,
        inline: Some(false),
    }));
    assert_eq!(too_long.code, ErrorCode::InvalidRequest);
    assert_eq!(too_long.details["reason"], json!("clip_too_long"));
    let max_clip = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            start_ms: 0,
            end_ms: Some(30_000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("max audition");
    assert_eq!(max_clip.duration_ms, 30_000);
    assert!(max_clip.byte_length > 900_000);
}
