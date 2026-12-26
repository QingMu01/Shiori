use super::*;

pub(crate) fn step3_restore(st: &mut JointState) {
    let source = &mut st.source;
    let source_library_id = st.source_library_id.clone();
    let first_job = st.first_job.clone();
    let effect_asset = st.effect_asset.clone();
    let effect_v1 = st.effect_v1.clone();
    let effect_v3 = st.effect_v3.clone();
    let hidden_asset = st.hidden_asset.clone();
    let peer_asset = st.peer_asset.clone();
    let clip = st.clip.clone();
    let spine_asset = st.spine_asset.clone();
    let spine_version = st.spine_version.clone();
    let original_effect_blob = st.original_effect_blob.clone();
    let spine_blob = st.spine_blob.clone();
    let ai_token = st.ai_token.clone();

    // Backup and restore the source library to a new path; start a new Core.
    let backup_dir = source.tmp_path("backup-main");
    let backup = source
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    assert_eq!(backup.library_id, source_library_id);
    assert_eq!(backup.library_schema_version, 23);
    let verified = source
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("backup verify");
    assert!(verified.valid, "{verified:?}");
    let restored_path = source.tmp_path("restored-main");
    let restored = source
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restored_path.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("backup restore");
    assert_eq!(restored.library_id, source_library_id);
    assert_eq!(restored.library_schema_version, 23);
    assert!(restored.derived_cleared);
    assert!(restored.requires_session_reissue);
    assert!(restored.sessions_revoked >= 1);
    let restored_runtime = source.tmp_path("restored-runtime");
    let restored_log = source.tmp_path("restored-core.log");
    let mut restored_ws = Workspace::attach(
        &source.base_dir.clone(),
        &restored_path,
        &restored_runtime,
        &restored_log,
        &base_envs(),
    );
    let restored_info = restored_ws
        .admin
        .admin_server_info()
        .expect("restored info");
    assert_eq!(restored_info.server.library_id, source_library_id);
    assert_eq!(restored_info.server.library_schema_version, 23);
    assert_eq!(restored_info.tenant_id.as_deref(), Some(TENANT_A));
    let restored_epoch = restored_ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("restored events")
        .stream_epoch;
    assert!(restored_epoch > 0, "backup restore increments stream epoch");
    let mut old_ai_on_restored =
        ApiClient::connect_data(&restored_ws.runtime, ai_token.clone()).expect("old token connect");
    let old_ai_after_restore =
        expect_api_error(old_ai_on_restored.assets_search(&SearchParams::default()));
    assert_eq!(old_ai_after_restore.code, ErrorCode::Unauthenticated);
    assert_eq!(
        old_ai_after_restore.details["reason"],
        json!("session_revoked")
    );

    let restored_search_ids = vec![
        effect_asset.as_str(),
        hidden_asset.as_str(),
        peer_asset.as_str(),
    ];
    wait_search_ids(
        &mut restored_ws.admin,
        Some("向上爆发"),
        SearchFilters {
            series: Some(SERIES.to_string()),
            ..SearchFilters::default()
        },
        &restored_search_ids,
    );
    let (_, _restored_ai_token, mut restored_ai) = restored_ws.issue_session(
        PrincipalKind::Ai,
        AI_PRINCIPAL,
        CapabilityTier::ReadOnly,
        "mcp",
    );
    let restored_effect = restored_ws.get_asset(&effect_asset);
    assert_eq!(restored_effect.current_version_id, effect_v3);
    assert_eq!(restored_effect.metadata_revision, 2);
    assert_eq!(
        restored_effect.metadata.fields.summary.as_deref(),
        Some("人工确认：向上爆发序列")
    );
    assert_eq!(
        restored_effect.version.file_refs[0].blob_sha256,
        original_effect_blob
    );
    let restored_spine = restored_ws.get_asset(&spine_asset);
    assert_eq!(restored_spine.lifecycle.status, LifecycleState::Trashed);
    assert_eq!(restored_spine.current_version_id, spine_version);
    assert_eq!(restored_spine.version.file_refs[0].blob_sha256, spine_blob);
    let restored_first_job = restored_ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: first_job.clone(),
        })
        .expect("restored recovered job");
    assert_eq!(restored_first_job.status, JobStatus::Succeeded);
    assert!(
        restored_first_job
            .history
            .iter()
            .any(|entry| entry.kind == "retry")
    );
    let restored_old_version = restored_ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: Some(effect_v1.clone()),
            }],
            include_suggestions: None,
        })
        .expect("restored historical version")
        .items[0]
        .asset
        .clone()
        .expect("restored historical asset");
    assert_eq!(restored_old_version.version.version_number, 1);
    assert!(restored_old_version.version.frame_map.frames[7].empty);
    let restored_frame_preview = restored_ai
        .previews_get(&PreviewsGetParams {
            asset_id: effect_asset.clone(),
            version_id: Some(effect_v1.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("restored historical preview");
    assert_eq!(restored_frame_preview.frames[0].frame_key, "f01");
    let restored_frame_read = restored_ai
        .previews_read(&PreviewReadParams {
            preview_id: restored_frame_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("restored historical preview read");
    assert!(!restored_frame_read.data_base64.is_empty());
    let restored_ai_rights = restored_ai
        .assets_rights_get(&RightsGetParams {
            asset_id: effect_asset.clone(),
            fields: None,
            include_history: None,
        })
        .expect("restored rights");
    assert_eq!(restored_ai_rights.revision, 2);
    assert_eq!(
        restored_ai_rights.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );
    assert!(!restored_ai_rights.fields.contains_key("note"));
    let restored_ai_effect = restored_ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("restored ai get")
        .items[0]
        .asset
        .clone()
        .expect("restored ai effect");
    assert_eq!(restored_ai_effect.metadata.fields.description, None);
    let restored_ai_hidden = restored_ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: hidden_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("restored hidden");
    assert_eq!(
        restored_ai_hidden.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let restored_rules = restored_ws
        .admin
        .admin_access_rule_list(&AccessRuleListParams::default())
        .expect("restored rules");
    assert!(
        restored_rules
            .rules
            .iter()
            .any(|rule| rule.principal_id == AI_PRINCIPAL)
    );
    let restored_audit = read_all_audit(&mut restored_ws.admin, Some("admin.backup.restore"));
    assert!(!restored_audit.is_empty());
    let restored_events = read_events(&mut restored_ws.admin, 0).0;
    assert!(
        restored_events
            .iter()
            .any(|event| event.event_type == "library.restored")
    );

    // Re-locate historical frames and timed media segments after restore.
    if let Some((clip_id, clip_version)) = &clip {
        let repaired_job = wait_media_index(
            &mut restored_ws.admin,
            clip_id,
            clip_version,
            Duration::from_secs(90),
        );
        assert_eq!(
            repaired_job.status,
            JobStatus::Succeeded,
            "{repaired_job:?}"
        );
        let transcription_job_id = submit_batch(
            &mut restored_ws.admin,
            TaskKind::Transcription,
            vec![clip_id.clone()],
        );
        let transcription_job = wait_job(&mut restored_ws.admin, &transcription_job_id);
        assert_eq!(
            transcription_job.status,
            JobStatus::Succeeded,
            "{transcription_job:?}"
        );
        let restored_timed_search = restored_ai
            .assets_search(&SearchParams {
                query: Some("orchid".to_string()),
                filters: SearchFilters {
                    series: Some(SERIES.to_string()),
                    ..SearchFilters::default()
                },
                limit: Some(50),
                ..SearchParams::default()
            })
            .expect("restored timed search");
        let card = restored_timed_search
            .items
            .iter()
            .find(|card| card.asset_id == *clip_id)
            .expect("restored clip card");
        let matches: Vec<&TimedMatch> = card
            .timed_matches
            .iter()
            .filter(|item| item.hit_basis == TimedHitBasis::Transcript)
            .collect();
        assert!(matches.len() >= 2, "{card:?}");
        let audition = restored_ai
            .content_audition(&ContentAuditionParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                track_id: Some(matches[0].track_id.clone()),
                start_ms: matches[0].start_ms,
                end_ms: Some(matches[0].end_ms),
                duration_ms: None,
                sample_rate_hz: None,
                channels: None,
                inline: Some(true),
            })
            .expect("restored audition");
        assert_eq!(audition.mime, "audio/wav");
        assert!(audition.data_base64.is_some());
        let timed_preview = restored_ai
            .previews_timed(&PreviewsTimedParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                track_id: None,
                kind: Some(PreviewKind::Filmstrip),
                start_ms: 800,
                end_ms: 1600,
                sample_rate_hz: Rational::new(12, 1),
                columns: None,
                background: None,
                inline: Some(false),
            })
            .expect("restored timed preview");
        assert!(!timed_preview.preview.frames.is_empty());
        let inspect = restored_ws
            .admin
            .content_inspect(&ContentInspectParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                include_units: Some(true),
                units_limit: Some(200),
                units_cursor: None,
            })
            .expect("restored content inspect");
        assert_eq!(inspect.timed_index.as_ref().unwrap().status, "done");
        assert!(
            inspect
                .units_summary
                .kinds
                .get("transcript_segment")
                .copied()
                .unwrap_or(0)
                >= 2
        );
    } else {
        eprintln!(
            "SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable context=phase7 timed media re-location after restore"
        );
    }

    st.restored_ws = Some(restored_ws);
    st.restored_path = restored_path;
    st.restored_runtime = restored_runtime;
}
