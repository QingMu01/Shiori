use super::support::*;
use super::*;

fn generate_silent_clip(video_path: &Path, frames: usize) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = video_path.with_extension("raw");
    let mut raw = Vec::with_capacity(frames * (WIDTH * HEIGHT * 4) as usize);
    for index in 0..frames {
        raw.extend_from_slice(&frame_pixels(index % FRAMES));
    }
    fs::write(&raw_path, &raw).unwrap();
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
        .args(["-c:v", "ffv1", "-pix_fmt", "rgba"])
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode silent clip");
    let _ = fs::remove_file(&raw_path);
}

#[test]
fn media_index_subtitles_transcription_ocr_search_audition_and_version_isolation() {
    if !require_ffmpeg_or_skip("phase5_2b media test") {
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
            Some("settings-fast"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());

    let clip_path = ws.root.join("media/clip.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0), (1600, 2400, 660.0)]);
    ws.write(
        "media/clip.srt",
        sidecar_srt("lantern in the mist", "another lantern").as_bytes(),
    );
    let silent_path = ws.root.join("media/silent.mkv");
    generate_silent_clip(&silent_path, 25);
    let wav_path = ws.root.join("media/audio.wav");
    write_wav(
        &wav_path,
        16_000,
        2_000,
        &[(0, 600, 440.0), (1000, 1600, 660.0)],
    );

    let ids = ws.import_items(vec![
        ImportManifestItem {
            source: "media/clip.mkv".to_string(),
            files: Some(vec![FileSpec {
                role: FileRole::Subtitle,
                source: "media/clip.srt".to_string(),
                name: None,
            }]),
            metadata: None,
            placement: None,
            frame_structure: None,
        },
        item("media/silent.mkv"),
        item("media/audio.wav"),
    ]);
    let (asset_id, version_id) = ids[0].clone();
    let (silent_id, silent_version) = ids[1].clone();
    let (audio_id, _) = ids[2].clone();

    let index_job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(index_job.status, JobStatus::Succeeded, "{index_job:?}");
    let JobResult::MediaIndex(index_result) = index_job.result.expect("index result") else {
        panic!("expected media index result");
    };
    assert_eq!(index_result.status, "done", "{index_result:?}");
    assert!(!index_result.tool_missing);
    assert!(
        index_result
            .stages
            .iter()
            .any(|stage| stage.stage == "subtitles_sidecar")
    );
    assert!(
        index_result
            .stages
            .iter()
            .any(|stage| stage.stage == "frames")
    );
    assert!(!index_result.checkpoints.is_empty());

    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(50),
            units_cursor: None,
        })
        .expect("inspect clip");
    assert_eq!(inspect.timed_index.as_ref().unwrap().status, "done");
    assert_eq!(inspect.tracks.len(), 2);
    assert_eq!(inspect.units_summary.kinds.get("subtitle_cue"), Some(&2));
    let preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("timeline preview");
    let timeline = preview.timed.expect("timed timeline");
    assert_eq!(timeline.audition_via, "content.audition");
    assert!(timeline.timed_index.is_some());
    assert!(
        timeline
            .unit_counts
            .iter()
            .any(|count| count.kind == "subtitle_cue" && count.count == 2)
    );

    verify_subtitle_transcription_ocr_search(&mut ws, &stub, &asset_id, &version_id);
    verify_audition_types(&mut ws, &asset_id, &version_id, &silent_id, &audio_id);
    verify_timed_export(&mut ws, &asset_id, &version_id);
    verify_find_similar(&mut ws, &asset_id, &version_id, &silent_id, &silent_version);
    verify_field_and_asset_access(&mut ws, &asset_id, &version_id);
    verify_replace_version_isolation(&mut ws, &asset_id, &version_id);
}

fn verify_subtitle_transcription_ocr_search(
    ws: &mut Workspace,
    stub: &ProviderStub,
    asset_id: &str,
    version_id: &str,
) {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    // Subtitle search returns two timed locations.
    let subtitle_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("subtitle search");
    let card = asset_for_version(&subtitle_search.items, &version_id).expect("video card");
    let subtitle_matches: Vec<&TimedMatch> = card
        .timed_matches
        .iter()
        .filter(|item| item.hit_basis == TimedHitBasis::Subtitle)
        .collect();
    assert!(subtitle_matches.len() >= 2, "{card:?}");
    assert!(
        subtitle_matches
            .iter()
            .any(|item| item.start_ms >= 500 && item.end_ms <= 1200)
    );
    assert!(
        subtitle_matches
            .iter()
            .any(|item| item.start_ms >= 2500 && item.end_ms <= 3100)
    );
    let locations = card.content_locations.as_ref().expect("locations");
    assert!(
        locations
            .iter()
            .filter(|location| location.kind == "subtitle_cue")
            .count()
            >= 2
    );
    assert!(locations.iter().all(|location| location.start_ms.is_some()));

    // Transcription batch derives transcript_segment units from decoded audio.
    let transcription_job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(
        transcription_job.status,
        JobStatus::Succeeded,
        "{transcription_job:?}"
    );
    let JobResult::AnalysisBatch(batch) = transcription_job.result.expect("batch result") else {
        panic!("expected analysis batch");
    };
    assert_eq!(batch.task_kind, TaskKind::Transcription);
    assert!(
        batch.items.iter().all(|item| item.status == "succeeded"),
        "{batch:?}"
    );
    let transcription_calls: Vec<Value> = stub
        .calls()
        .into_iter()
        .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some("transcription"))
        .collect();
    assert_eq!(transcription_calls.len(), 1);
    let input = &transcription_calls[0]["input"];
    assert_eq!(input["track_id"], json!("a0"));
    assert_eq!(input["start_ms"], json!(0));
    assert_eq!(input["end_ms"], json!(AUDIO_MS));
    assert_eq!(input["duration_ms"], json!(AUDIO_MS));
    assert_eq!(input["mime"], json!("audio/wav"));
    assert!(!decode_base64(input, "audio_base64").is_empty());
    assert!(
        input["source_digest"]
            .as_str()
            .is_some_and(|sha| sha.len() == 64)
    );

    // OCR and visual embedding batches operate on sampled media frames.
    let ocr_job = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_job.status, JobStatus::Succeeded, "{ocr_job:?}");
    let visual_job = ws.run_batch(TaskKind::VisualEmbedding, &asset_id);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");

    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect after analysis");
    assert!(
        inspect
            .units_summary
            .kinds
            .get("transcript_segment")
            .copied()
            .unwrap_or(0)
            >= 2
    );
    assert!(ocr_active_units(&inspect) >= 2);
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
        units
            .items
            .iter()
            .any(|unit| unit.start_ms == Some(0) && unit.end_ms == Some(800))
    );
    assert!(
        units
            .items
            .iter()
            .any(|unit| unit.start_ms == Some(1600) && unit.end_ms == Some(2400))
    );
    let ocr_units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("ocr_frame".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("ocr units");
    assert!(
        ocr_units
            .items
            .iter()
            .all(|unit| unit.locator.get("frame_key").is_some())
    );
    let ocr_in_ranges = ocr_units.items.iter().any(|unit| {
        unit.start_ms
            .is_some_and(|start| (800..1600).contains(&start))
    }) && ocr_units.items.iter().any(|unit| {
        unit.start_ms
            .is_some_and(|start| (2400..3200).contains(&start))
    });
    assert!(ocr_in_ranges, "{ocr_units:?}");

    // Transcript search returns two timed segments from the decoded audio.
    let transcript_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("transcript search");
    let card = asset_for_version(&transcript_search.items, &version_id).expect("video card");
    let transcript_matches: Vec<&TimedMatch> = card
        .timed_matches
        .iter()
        .filter(|item| item.hit_basis == TimedHitBasis::Transcript)
        .collect();
    assert!(transcript_matches.len() >= 2, "{card:?}");
    assert!(
        transcript_matches
            .iter()
            .any(|item| item.track_id == "a0" && item.start_ms <= 100 && item.end_ms >= 700)
    );
    assert!(
        transcript_matches
            .iter()
            .any(|item| item.track_id == "a0" && item.start_ms >= 1550 && item.end_ms <= 2450)
    );

    // OCR search matches signboard frames in both scene intervals.
    let ocr_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("ocr search");
    let card = asset_for_version(&ocr_search.items, &version_id).expect("video card");
    let ocr_matches: Vec<&TimedMatch> = card
        .timed_matches
        .iter()
        .filter(|item| item.hit_basis == TimedHitBasis::Ocr)
        .collect();
    assert!(ocr_matches.len() >= 2, "{card:?}");
    assert!(ocr_matches.iter().any(|item| item.end_ms <= 1700));
    assert!(ocr_matches.iter().any(|item| item.start_ms >= 2400));
}

fn verify_audition_types(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: &str,
    silent_id: &str,
    audio_id: &str,
) {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    let silent_id = silent_id.to_string();
    let audio_id = audio_id.to_string();
    // Audition clip generation, caching and bounds.
    let audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1500),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(true),
        })
        .expect("audition");
    assert_eq!(audition.track_id, "a0");
    assert_eq!(audition.format, "wav");
    assert_eq!(audition.mime, "audio/wav");
    assert_eq!(audition.start_ms, 0);
    assert_eq!(audition.end_ms, 1500);
    assert_eq!(audition.duration_ms, 1500);
    assert!(audition.byte_length > 44);
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(audition.data_base64.as_deref().expect("audition data"))
        .unwrap();
    assert_eq!(&decoded[0..4], b"RIFF");
    assert_eq!(decoded.len() as u64, audition.byte_length);
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&decoded),
        audition.sha256
    );
    let audition_again = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1500),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition cached");
    assert_eq!(audition_again.cache_key, audition.cache_key);
    assert_eq!(audition_again.sha256, audition.sha256);
    assert!(audition_again.data_base64.is_none());
    let out_of_range = expect_api_error(ws.admin.content_audition(&ContentAuditionParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        start_ms: 3_900,
        end_ms: Some(4_500),
        duration_ms: None,
        sample_rate_hz: None,
        channels: None,
        inline: None,
    }));
    assert_eq!(out_of_range.code, ErrorCode::InvalidRequest);
    assert_eq!(out_of_range.details["reason"], json!("out_of_range"));
    let silent_audition = expect_api_error(ws.admin.content_audition(&ContentAuditionParams {
        asset_id: silent_id.clone(),
        version_id: None,
        track_id: None,
        start_ms: 0,
        end_ms: Some(500),
        duration_ms: None,
        sample_rate_hz: None,
        channels: None,
        inline: None,
    }));
    assert_eq!(silent_audition.code, ErrorCode::UnsupportedType);
    assert_eq!(silent_audition.details["reason"], json!("no_audio_track"));

    // Pure audio asset: transcription and audition work without video.
    let audio_job = ws.run_batch(TaskKind::Transcription, &audio_id);
    assert_eq!(audio_job.status, JobStatus::Succeeded, "{audio_job:?}");
    let audio_audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: audio_id.clone(),
            version_id: None,
            track_id: None,
            start_ms: 0,
            end_ms: Some(1_000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audio audition");
    assert_eq!(audio_audition.track_id, "a0");
    assert_eq!(audio_audition.end_ms, 1000);
}

fn verify_timed_export(ws: &mut Workspace, asset_id: &str, version_id: &str) {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    // Timed export at 24 Hz over [500, 1000) yields 12 frames for the version.
    let export_target = ws._tmp.path().join("export-target");
    fs::create_dir_all(&export_target).unwrap();
    let export_submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("timed-range".to_string()),
                spec: Some(timed_export_spec(500, 1000)),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("export-timed-range"),
        )
        .expect("export submit");
    let export_job = ws.wait_job(&export_submit.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    let JobResult::ExportAssets(export_result) = export_job.result.expect("export result") else {
        panic!("expected export result");
    };
    assert_eq!(export_result.items[0].version_id, version_id);
    assert_eq!(export_result.items[0].output_count, 12);
}

fn verify_find_similar(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: &str,
    silent_id: &str,
    silent_version: &str,
) {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    let silent_id = silent_id.to_string();
    let silent_version = silent_version.to_string();
    // find_similar with a timed reference at 1000 ms finds both scene ranges.
    let similar = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(asset_id.clone()),
                version_id: Some(version_id.clone()),
                sequence_name: None,
                frame_key: None,
                track_id: None,
                time_ms: Some(1000),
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
            include_identical_sources: Some(false),
            cursor: None,
        })
        .expect("timed find_similar");
    assert_eq!(similar.reference.asset_id, asset_id);
    assert_eq!(similar.reference.track_id.as_deref(), Some("v0"));
    assert_eq!(similar.reference.frame_key.as_deref(), Some("f0025"));
    let similar_matches: Vec<&TimedMatch> = similar
        .items
        .iter()
        .filter_map(|card| card.timed_match.as_ref())
        .filter(|item| item.hit_basis == TimedHitBasis::Similar)
        .collect();
    assert!(
        similar_matches
            .iter()
            .any(|item| item.start_ms >= 2400 && item.end_ms <= 3200 && item.track_id == "v0"),
        "{similar:?}"
    );
    assert!(
        similar_matches
            .iter()
            .any(|item| item.start_ms >= 800 && item.end_ms <= 1600),
        "{similar:?}"
    );
    let silent_index = ws.wait_media_index(&silent_id, &silent_version);
    assert_eq!(
        silent_index.status,
        JobStatus::Succeeded,
        "{silent_index:?}"
    );
    let missing_vectors = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(silent_id.clone()),
            version_id: Some(silent_version.clone()),
            sequence_name: None,
            frame_key: None,
            track_id: None,
            time_ms: Some(0),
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
    assert_eq!(missing_vectors.code, ErrorCode::Conflict);
    assert_eq!(
        missing_vectors.details["reason"],
        json!("visual_index_missing")
    );
    let missing_reference = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(asset_id.clone()),
            version_id: Some(version_id.clone()),
            sequence_name: None,
            frame_key: None,
            track_id: None,
            time_ms: Some(99_000),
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
    assert_eq!(missing_reference.code, ErrorCode::InvalidRequest);
    assert_eq!(missing_reference.details["reason"], json!("out_of_range"));
}

fn verify_field_and_asset_access(ws: &mut Workspace, asset_id: &str, version_id: &str) {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    // Access field gate hides OCR units while leaving subtitles readable.
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "reader-field-gate".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "reader-field-gate".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("allow-all-resource"),
        )
        .expect("allow resources");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "reader-field-gate".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["ocr".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("deny-ocr-field"),
        )
        .expect("deny ocr field");
    let mut reader = ApiClient::connect_data(&ws.runtime, issued.token).expect("data client");
    let hidden_ocr = reader
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("reader ocr search");
    assert!(hidden_ocr.items.is_empty(), "{hidden_ocr:?}");
    let visible_subtitle = reader
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("reader subtitle search");
    assert!(!visible_subtitle.items.is_empty(), "{visible_subtitle:?}");
    let reader_inspect = reader
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("reader inspect");
    assert!(!reader_inspect.units_summary.kinds.contains_key("ocr_frame"));

    // Hidden asset: denied resource returns not_found for content/audition and
    // no search hit.
    let hidden_session = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "reader-hidden-asset".to_string(),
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
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "reader-hidden-asset".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("hidden-allow-all"),
        )
        .expect("allow all");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "reader-hidden-asset".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("hidden-deny-video"),
        )
        .expect("deny asset");
    let mut hidden_reader =
        ApiClient::connect_data(&ws.runtime, hidden_session.token).expect("hidden data client");
    let hidden_search = hidden_reader
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("hidden search");
    assert!(
        hidden_search
            .items
            .iter()
            .all(|card| card.asset_id != asset_id)
    );
    let hidden_audition =
        expect_api_error(hidden_reader.content_audition(&ContentAuditionParams {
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
    assert_eq!(hidden_audition.code, ErrorCode::NotFound);
    let hidden_units = expect_api_error(hidden_reader.content_units(&ContentUnitsParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: None,
        limit: Some(10),
        cursor: None,
    }));
    assert_eq!(hidden_units.code, ErrorCode::NotFound);
}

fn verify_replace_version_isolation(ws: &mut Workspace, asset_id: &str, version_id: &str) {
    let asset_id = asset_id.to_string();
    let version_id = version_id.to_string();
    // Replace content: new version media index/analysis isolated from old one.
    let clip2_path = ws.root.join("media/clip2.mkv");
    generate_av_clip(&clip2_path, &[(0, 900, 1500.0), (1800, 2600, 1700.0)]);
    ws.write(
        "media/clip2.srt",
        sidecar_srt("beacon rises", "beacon fades").as_bytes(),
    );
    let root_id = ws.add_root();
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: version_id.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "media/clip2.mkv".to_string(),
                files: Some(vec![FileSpec {
                    role: FileRole::Subtitle,
                    source: "media/clip2.srt".to_string(),
                    name: None,
                }]),
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-phase5-2b"),
        )
        .expect("replace content");
    let new_version_id = replaced.new_version_id.expect("new version");
    assert!(replaced.applied);
    let new_index = ws.wait_media_index(&asset_id, &new_version_id);
    assert_eq!(new_index.status, JobStatus::Succeeded, "{new_index:?}");
    let _ = ws.run_batch(TaskKind::Transcription, &asset_id);

    let old_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("old word search");
    assert!(
        old_search
            .items
            .iter()
            .all(|card| card.asset_id != asset_id),
        "old version subtitles must not leak into new version: {old_search:?}"
    );
    let old_transcript = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("old transcript search");
    assert!(
        old_transcript
            .items
            .iter()
            .all(|card| card.asset_id != asset_id),
        "old version transcripts must not leak into new version: {old_transcript:?}"
    );
    let new_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("beacon".to_string()),
            ..Default::default()
        })
        .expect("new word search");
    let new_card = asset_for_version(&new_search.items, &new_version_id).expect("new version card");
    assert_eq!(
        new_card
            .timed_matches
            .iter()
            .filter(|item| item.hit_basis == TimedHitBasis::Subtitle)
            .count(),
        2
    );
    let new_transcript = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signal".to_string()),
            ..Default::default()
        })
        .expect("new transcript search");
    let new_transcript_card =
        asset_for_version(&new_transcript.items, &new_version_id).expect("new transcript card");
    assert!(
        new_transcript_card
            .timed_matches
            .iter()
            .any(|item| { item.hit_basis == TimedHitBasis::Transcript && item.start_ms >= 1800 })
    );
    // Old version remains explicitly readable through preview.
    let old_preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 500,
            end_ms: 600,
            sample_rate_hz: Rational::new(24, 1),
            columns: None,
            background: None,
            inline: None,
        })
        .expect("old version preview");
    assert_eq!(old_preview.preview.version_id, version_id);
}
