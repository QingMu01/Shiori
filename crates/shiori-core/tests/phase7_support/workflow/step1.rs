use super::*;

pub(crate) fn step1(st: &mut JointState) {
    let source = &mut st.source;
    let hub_a = &st.hub_a;
    let source_library_id = st.source_library_id.clone();
    let effect_asset = st.effect_asset.clone();
    let effect_v1 = st.effect_v1.clone();
    let hidden_asset = st.hidden_asset.clone();
    let peer_asset = st.peer_asset.clone();
    let clip = st.clip.clone();
    let target_effect = st.target_effect.clone();
    let target_effect_version = st.target_effect_version.clone();
    let tenant_b_asset_for_main = st.tenant_b_asset_for_main.clone();
    let expected_series_ids = st.expected_series_ids.clone();
    let allowed_ids = st.allowed_ids.clone();

    // --- Step 1: authorization, search, similarity, timed audio, candidates ---
    let (_, ai_token, mut ai) = source.issue_session(
        PrincipalKind::Ai,
        AI_PRINCIPAL,
        CapabilityTier::ReadOnly,
        "mcp",
    );
    let (_, _operator_token, mut operator) = source.issue_session(
        PrincipalKind::Human,
        "human-operator",
        CapabilityTier::FullContentWrite,
        "desktop",
    );
    let (_, _reviewer_token, reviewer) = source.issue_session(
        PrincipalKind::Human,
        "human-reviewer",
        CapabilityTier::FullContentWrite,
        "remote-ui",
    );
    let (_, observer_token, mut observer) = source.issue_session(
        PrincipalKind::Human,
        "human-observer",
        CapabilityTier::ReadOnly,
        "desktop-ui",
    );

    // Rights visibility and independent access rules.
    let ai_rights = ai
        .assets_rights_get(&RightsGetParams {
            asset_id: effect_asset.clone(),
            fields: None,
            include_history: None,
        })
        .expect("ai rights");
    assert_eq!(ai_rights.status, RightsStatus::Valid);
    assert_eq!(ai_rights.revision, 2);
    assert_eq!(
        ai_rights.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );
    assert_eq!(
        ai_rights.fields["valid_until"].value.as_deref(),
        Some("2027-12-31T00:00:00Z")
    );
    assert_eq!(
        ai_rights.fields["review_status"].value.as_deref(),
        Some("accepted")
    );
    assert!(!ai_rights.fields.contains_key("note"));
    assert!(!ai_rights.fields.contains_key("responsible_party"));
    assert!(!ai_rights.fields.contains_key("source_credential"));
    for hidden in [
        RightsField::Note,
        RightsField::ResponsibleParty,
        RightsField::SourceCredential,
    ] {
        let error = expect_api_error(ai.assets_rights_get(&RightsGetParams {
            asset_id: effect_asset.clone(),
            fields: Some(vec![hidden]),
            include_history: None,
        }));
        assert_eq!(error.code, ErrorCode::OutOfScope);
        assert_eq!(error.details["reason"], json!("field_out_of_scope"));
    }
    let ai_effect = ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("ai get effect")
        .items[0]
        .asset
        .clone()
        .expect("visible effect");
    assert_eq!(
        ai_effect.metadata.fields.description.as_deref(),
        Some("向上爆发系列，灰白能量从底部向上展开。")
    );
    let ai_hidden = ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: hidden_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("hidden get");
    assert_eq!(ai_hidden.failure_count, 1);
    assert_eq!(
        ai_hidden.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let ai_desc_search = ai
        .assets_search(&SearchParams {
            query: Some(DESCRIPTION_MARKER.to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("ai description search");
    assert!(
        ai_desc_search
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset),
        "description is readable before the ACL change: {ai_desc_search:?}"
    );
    let ai_series_search = ai
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("ai series search");
    let ai_series_ids: HashSet<String> = ai_series_search
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert!(ai_series_ids.contains(&effect_asset));
    assert!(ai_series_ids.contains(&peer_asset));
    assert!(!ai_series_ids.contains(&hidden_asset));
    let frame_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                asset_class: Some(AssetClass::FrameSequence),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("frame search");
    let frame_ids: HashSet<String> = frame_search
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert_eq!(
        frame_ids,
        HashSet::from([effect_asset.clone(), peer_asset.clone()])
    );
    let format_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                format_id: Some("png".to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("format search");
    assert!(
        format_search
            .items
            .iter()
            .any(|card| card.asset_id == effect_asset)
    );
    assert!(
        format_search
            .items
            .iter()
            .all(|card| card.asset_id != hidden_asset)
    );
    let hidden_facet = expect_api_error(ai.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec!["rights_responsible_party".to_string()]),
    }));
    assert_eq!(hidden_facet.code, ErrorCode::OutOfScope);
    assert_eq!(hidden_facet.details["reason"], json!("field_out_of_scope"));
    let facets = ai
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "series".to_string(),
                "asset_class".to_string(),
                "rights_license_scope".to_string(),
            ]),
        })
        .expect("ai facets");
    let series_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "series")
        .expect("series facet");
    let series_count = series_facet
        .values
        .iter()
        .find(|value| value.value == SERIES)
        .map(|value| value.count)
        .expect("series facet value");
    assert_eq!(series_count, expected_series_ids.len() as u64 - 1);
    let license_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "rights_license_scope")
        .expect("license facet");
    assert_eq!(
        license_facet
            .values
            .iter()
            .find(|value| value.value == "commercial")
            .map(|value| value.count),
        Some(1)
    );
    let class_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "asset_class")
        .expect("class facet");
    let class_total: u64 = class_facet.values.iter().map(|value| value.count).sum();
    assert_eq!(class_total, allowed_ids.len() as u64);
    assert_eq!(
        class_facet
            .values
            .iter()
            .find(|value| value.value == "static_image")
            .map(|value| value.count),
        Some(1)
    );
    assert_eq!(
        class_facet
            .values
            .iter()
            .find(|value| value.value == "frame_sequence")
            .map(|value| value.count),
        Some(2)
    );

    // Multi-library hub search as the AI principal: both libraries visible,
    // hidden asset omitted, result cards carry their origin library.
    let ai_principal = PrincipalRef {
        kind: PrincipalKind::Ai,
        id: AI_PRINCIPAL.to_string(),
        display_name: None,
    };
    let hub_search = hub_a
        .search(HubSearchParams {
            query: Some("向上爆发".to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(20),
            cursor: None,
            libraries: None,
            principal: Some(ai_principal.clone()),
            preview: None,
            result_level: None,
        })
        .expect("hub search as ai");
    assert_eq!(hub_search.coverage.requested, 2);
    assert_eq!(hub_search.coverage.online, 2);
    assert!(!hub_search.coverage.partial);
    let source_card = hub_search
        .items
        .iter()
        .find(|item| item.card.asset_id == effect_asset)
        .expect("source effect card");
    assert_eq!(source_card.library_alias, "source");
    assert_eq!(source_card.library_id, source_library_id);
    assert_eq!(source_card.card.version_id, effect_v1);
    let target_card = hub_search
        .items
        .iter()
        .find(|item| item.card.asset_id == target_effect)
        .expect("target effect card");
    assert_eq!(target_card.library_alias, "target");
    assert_eq!(target_card.card.version_id, target_effect_version);
    assert!(
        hub_search
            .items
            .iter()
            .all(|item| item.card.asset_id != hidden_asset
                && item.card.asset_id != tenant_b_asset_for_main)
    );
    let cross_tenant = hub_a
        .search(HubSearchParams {
            query: Some("向上爆发".to_string()),
            libraries: Some(vec!["tenant-b-lib".to_string()]),
            limit: Some(10),
            ..HubSearchParams::default()
        })
        .expect_err("tenant a must not search tenant b library");
    assert_eq!(cross_tenant.code, "out_of_scope");
    assert_eq!(cross_tenant.details["reason"], json!("tenant_mismatch"));

    // Reference-frame similarity with a stub visual provider.
    let stub = ProviderStub::start();
    configure_provider(
        &mut source.admin,
        "provider-a",
        &stub.endpoint,
        "model-a",
        "1",
        vec![
            TaskKind::VisualEmbedding,
            TaskKind::Transcription,
            TaskKind::Ocr,
            TaskKind::SemanticAnalysis,
        ],
        1,
        AnalysisProviderDeployment::External,
    );
    source
        .admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100_000),
                max_concurrency: Some(4),
            },
            None,
        )
        .expect("analysis settings");
    set_policy(
        &mut source.admin,
        TaskKind::VisualEmbedding,
        "provider-a",
        true,
    );
    set_policy(
        &mut source.admin,
        TaskKind::Transcription,
        "provider-a",
        true,
    );
    let missing_index = expect_api_error(ai.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(effect_asset.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: Some("f01".to_string()),
            time_ms: None,
            track_id: None,
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: Some(20),
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(missing_index.code, ErrorCode::Conflict);
    assert_eq!(
        missing_index.details["reason"],
        json!("visual_index_missing")
    );
    let visual_job_id = submit_batch(
        &mut source.admin,
        TaskKind::VisualEmbedding,
        vec![
            effect_asset.clone(),
            peer_asset.clone(),
            hidden_asset.clone(),
        ],
    );
    let visual_job = wait_job(&mut source.admin, &visual_job_id);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    assert!(stub.calls_with_task_model("visual_embedding", "model-a") > 0);
    let similar_admin = source
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect_asset.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("admin find similar");
    assert_eq!(similar_admin.reference.frames, vec!["f01".to_string()]);
    assert!(
        similar_admin
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    assert!(
        similar_admin
            .items
            .iter()
            .any(|card| card.asset_id == hidden_asset)
    );
    assert!(
        similar_admin
            .items
            .iter()
            .all(|card| card.asset_id != effect_asset)
    );
    let similar_ai = ai
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect_asset.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("ai find similar");
    assert!(
        similar_ai
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    assert!(
        similar_ai
            .items
            .iter()
            .all(|card| card.asset_id != hidden_asset && card.asset_id != effect_asset)
    );
    assert!(
        similar_ai
            .retrieval
            .modes_used
            .contains(&RetrievalMode::VisualVector)
    );
    assert!(similar_ai.retrieval.coverage.visual_vector_indexed >= 1);

    // Timed audio localization (transcription + subtitle search + audition).
    if let Some((clip_id, clip_version)) = &clip {
        let media_job = wait_media_index(
            &mut source.admin,
            clip_id,
            clip_version,
            Duration::from_secs(90),
        );
        assert_eq!(media_job.status, JobStatus::Succeeded, "{media_job:?}");
        let JobResult::MediaIndex(index_result) = media_job.result.expect("media index result")
        else {
            panic!("expected media_index result");
        };
        assert_eq!(index_result.status, "done");
        assert!(!index_result.tool_missing);
        let transcription_job_id = submit_batch(
            &mut source.admin,
            TaskKind::Transcription,
            vec![clip_id.clone()],
        );
        let transcription_job = wait_job(&mut source.admin, &transcription_job_id);
        assert_eq!(
            transcription_job.status,
            JobStatus::Succeeded,
            "{transcription_job:?}"
        );
        let inspect = source
            .admin
            .content_inspect(&ContentInspectParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                include_units: Some(true),
                units_limit: Some(200),
                units_cursor: None,
            })
            .expect("clip inspect");
        let track_kinds: Vec<TimedTrackKind> =
            inspect.tracks.iter().map(|track| track.kind).collect();
        assert!(track_kinds.contains(&TimedTrackKind::Video));
        assert!(track_kinds.contains(&TimedTrackKind::Audio));
        assert_eq!(inspect.timed_index.as_ref().unwrap().status, "done");
        assert!(
            inspect
                .units_summary
                .kinds
                .get("subtitle_cue")
                .copied()
                .unwrap_or(0)
                >= 2
        );
        assert!(
            inspect
                .units_summary
                .kinds
                .get("transcript_segment")
                .copied()
                .unwrap_or(0)
                >= 2
        );

        let transcript_search = ai
            .assets_search(&SearchParams {
                query: Some("orchid".to_string()),
                filters: SearchFilters {
                    series: Some(SERIES.to_string()),
                    ..SearchFilters::default()
                },
                limit: Some(50),
                ..SearchParams::default()
            })
            .expect("transcript search");
        let clip_card = transcript_search
            .items
            .iter()
            .find(|card| card.asset_id == *clip_id)
            .expect("clip card in transcript search");
        let transcript_matches: Vec<&TimedMatch> = clip_card
            .timed_matches
            .iter()
            .filter(|item| item.hit_basis == TimedHitBasis::Transcript)
            .collect();
        assert!(transcript_matches.len() >= 2, "{clip_card:?}");
        assert!(
            transcript_matches
                .iter()
                .any(|item| item.start_ms <= 100 && item.end_ms >= 700)
        );
        assert!(
            transcript_matches
                .iter()
                .any(|item| item.start_ms >= 1550 && item.end_ms <= 2450)
        );
        let subtitle_search = ai
            .assets_search(&SearchParams {
                query: Some("lantern".to_string()),
                filters: SearchFilters {
                    series: Some(SERIES.to_string()),
                    ..SearchFilters::default()
                },
                limit: Some(50),
                ..SearchParams::default()
            })
            .expect("subtitle search");
        let subtitle_card = subtitle_search
            .items
            .iter()
            .find(|card| card.asset_id == *clip_id)
            .expect("clip card in subtitle search");
        let subtitle_matches: Vec<&TimedMatch> = subtitle_card
            .timed_matches
            .iter()
            .filter(|item| item.hit_basis == TimedHitBasis::Subtitle)
            .collect();
        assert!(subtitle_matches.len() >= 2, "{subtitle_card:?}");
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
        let first_match = transcript_matches[0];
        let audition = ai
            .content_audition(&ContentAuditionParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                track_id: Some(first_match.track_id.clone()),
                start_ms: first_match.start_ms,
                end_ms: Some(first_match.end_ms),
                duration_ms: None,
                sample_rate_hz: None,
                channels: None,
                inline: Some(true),
            })
            .expect("content audition");
        assert_eq!(audition.mime, "audio/wav");
        assert_eq!(audition.track_id, first_match.track_id);
        assert_eq!(audition.start_ms, first_match.start_ms);
        assert_eq!(audition.end_ms, first_match.end_ms);
        let audio_bytes = base64::engine::general_purpose::STANDARD
            .decode(audition.data_base64.as_deref().expect("inline audition"))
            .expect("decode audition");
        assert_eq!(&audio_bytes[0..4], b"RIFF");
        assert_eq!(
            shiori_core::process::auth::sha256_hex(&audio_bytes),
            audition.sha256
        );
        let timed_preview = ai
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
            .expect("timed preview");
        assert!(!timed_preview.preview.frames.is_empty());
        assert!(timed_preview.preview.timed.is_some());
        assert!(
            timed_preview
                .preview
                .frames
                .iter()
                .all(|frame| frame.time_ms.is_none_or(|ms| (800.0..1600.0).contains(&ms)))
        );
    }

    // Candidate sets: AI and the human operator keep different orders, each
    // session sees only its own set, and previews use the captured version.
    let mut ai_candidate_refs = vec![
        CandidateRefInput {
            asset_id: peer_asset.clone(),
            version_id: None,
            sequence_name: Some("default".to_string()),
            frame_key: Some("f00".to_string()),
        },
        CandidateRefInput {
            asset_id: effect_asset.clone(),
            version_id: None,
            sequence_name: Some("default".to_string()),
            frame_key: Some("f01".to_string()),
        },
    ];
    if let Some((clip_id, _)) = &clip {
        ai_candidate_refs.push(CandidateRefInput {
            asset_id: clip_id.clone(),
            version_id: None,
            sequence_name: None,
            frame_key: None,
        });
    }
    let ai_set = ai
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("ai-shortlist".to_string()),
                items: Some(ai_candidate_refs.clone()),
                ..Default::default()
            },
            None,
        )
        .expect("ai candidate set");
    assert_eq!(ai_set.count as usize, ai_candidate_refs.len());
    assert_eq!(ai_set.valid_count, ai_set.count);
    assert_eq!(ai_set.items[0].asset_id, peer_asset);
    assert_eq!(ai_set.items[1].asset_id, effect_asset);
    assert_eq!(ai_set.items[1].version_id, effect_v1);
    assert_eq!(ai_set.items[1].frame_key.as_deref(), Some("f01"));
    let ai_set_preview = ai
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: ai_set.candidate_set_id.clone(),
            index: 1,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("ai candidate preview");
    assert_eq!(ai_set_preview.state, CandidateItemState::Valid);
    assert_eq!(ai_set_preview.version_id, effect_v1);
    assert_eq!(ai_set_preview.preview.frames[0].frame_key, "f01");
    let operator_set_refs = {
        let mut refs = vec![CandidateRefInput {
            asset_id: effect_asset.clone(),
            version_id: None,
            sequence_name: Some("default".to_string()),
            frame_key: Some("f01".to_string()),
        }];
        if let Some((clip_id, _)) = &clip {
            refs.push(CandidateRefInput {
                asset_id: clip_id.clone(),
                version_id: None,
                sequence_name: None,
                frame_key: None,
            });
        }
        refs.push(CandidateRefInput {
            asset_id: peer_asset.clone(),
            version_id: None,
            sequence_name: Some("default".to_string()),
            frame_key: Some("f00".to_string()),
        });
        refs
    };
    let operator_set = operator
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("human-confirm".to_string()),
                items: Some(operator_set_refs),
                ..Default::default()
            },
            None,
        )
        .expect("operator candidate set");
    assert_eq!(operator_set.items[0].asset_id, effect_asset);
    assert_ne!(operator_set.candidate_set_id, ai_set.candidate_set_id);
    assert_eq!(
        ai.candidates_list(&CandidatesListParams::default())
            .expect("ai candidate list")
            .sets
            .len(),
        1
    );
    assert_eq!(
        operator
            .candidates_list(&CandidatesListParams::default())
            .expect("operator candidate list")
            .sets
            .len(),
        1
    );

    // Disconnect both the observer and the AI client before the human edits.
    let observer_cursor = latest_event_seq(&mut observer);
    drop(observer);
    let ai_cursor = latest_event_seq(&mut ai);
    drop(ai);

    st.ai_token = ai_token;
    st.observer_token = observer_token;
    st.observer_cursor = observer_cursor;
    st.ai_cursor = ai_cursor;
    st.ai_set_id = ai_set.candidate_set_id.clone();
    st.operator_set_id = operator_set.candidate_set_id.clone();
    st.operator = Some(operator);
    st.reviewer = Some(reviewer);
    st.stub = Some(stub);
    st.ai_principal = Some(ai_principal);
}
