use super::*;

pub(crate) fn step3_model_switch(st: &mut JointState) {
    let source = &mut st.source;
    let effect_asset = st.effect_asset.clone();
    let peer_asset = st.peer_asset.clone();
    let hidden_asset = st.hidden_asset.clone();
    let spine_asset = st.spine_asset.clone();
    let gltf_asset = st.gltf_asset.clone();
    let stub = st.stub.as_ref().expect("provider stub");
    let mut ai = st.ai.take().expect("ai session");

    // --- Step 3: model switch, restart recovery, reconnect, backup restore ---
    let fingerprint_ids = vec![
        effect_asset.clone(),
        peer_asset.clone(),
        hidden_asset.clone(),
        spine_asset.clone(),
        gltf_asset.clone(),
    ];
    let fingerprint_before = {
        let db = open_db(&source.library);
        authority_fingerprint(&db, &fingerprint_ids)
    };
    configure_provider(
        &mut source.admin,
        "provider-b",
        &stub.endpoint,
        "model-b",
        "2",
        vec![
            TaskKind::VisualEmbedding,
            TaskKind::Transcription,
            TaskKind::Ocr,
            TaskKind::SemanticAnalysis,
        ],
        2,
        AnalysisProviderDeployment::External,
    );
    let switch_assets = vec![
        effect_asset.clone(),
        peer_asset.clone(),
        hidden_asset.clone(),
    ];
    let switch_preview = source
        .admin
        .analysis_switch_preview(&AnalysisSwitchParams {
            targets: vec![AnalysisSwitchTarget {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "provider-b".to_string(),
            }],
            asset_ids: Some(switch_assets.clone()),
            asset_class: None,
            collection_id: None,
            retry_failed: Some(false),
        })
        .expect("switch preview");
    let target_preview = &switch_preview.targets[0];
    assert_eq!(target_preview.model, "model-b");
    assert_eq!(target_preview.model_version, "2");
    assert_eq!(target_preview.space_id.len(), 64);
    assert_eq!(target_preview.eligible_assets, 3);
    assert!(target_preview.pending_units > 0);
    let target_space_id = target_preview.space_id.clone();
    let switch_submit = source
        .admin
        .analysis_switch_submit(
            &AnalysisSwitchParams {
                targets: vec![AnalysisSwitchTarget {
                    task_kind: TaskKind::VisualEmbedding,
                    provider_id: "provider-b".to_string(),
                }],
                asset_ids: Some(switch_assets.clone()),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(false),
            },
            Some("phase7-switch-submit"),
        )
        .expect("switch submit");
    let switch_job = wait_job(&mut source.admin, &switch_submit.targets[0].submit.job_id);
    assert_eq!(switch_job.status, JobStatus::Succeeded);
    let calls_after_switch = stub.calls_with_task_model("visual_embedding", "model-b");
    assert!(calls_after_switch > 0);
    let head = source
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "provider-b".to_string(),
                expected_generation: None,
                allow_partial: Some(true),
            },
            None,
        )
        .expect("activate switch");
    assert_eq!(head.active.provider_id, "provider-b");
    assert_eq!(head.active.model, "model-b");
    assert_eq!(head.active.model_version, "2");
    assert_eq!(head.active.generation, 1);
    assert_eq!(head.active.space_id, target_space_id);
    let index_status = source
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams {
            task_kind: Some(TaskKind::VisualEmbedding),
        })
        .expect("index status");
    assert!(index_status.heads.iter().any(|head| {
        head.task_kind == TaskKind::VisualEmbedding
            && head
                .head
                .as_ref()
                .is_some_and(|view| view.active.provider_id == "provider-b")
    }));
    assert!(index_status.spaces.iter().any(|space| {
        space.provider_id == "provider-b"
            && space.active
            && space.space_id == target_space_id
            && space
                .coverage
                .iter()
                .any(|coverage| coverage.covered_assets >= 3)
    }));
    let similar_after_switch = ai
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
        .expect("find similar under new head");
    assert!(
        similar_after_switch
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    assert!(
        similar_after_switch
            .items
            .iter()
            .all(|card| card.asset_id != hidden_asset)
    );
    assert_eq!(
        similar_after_switch
            .retrieval
            .coverage
            .visual_space_id
            .as_deref(),
        Some(target_space_id.as_str())
    );
    assert_eq!(
        similar_after_switch
            .retrieval
            .coverage
            .visual_head_generation,
        Some(1)
    );
    assert_eq!(
        stub.calls_with_task_model("visual_embedding", "model-b"),
        calls_after_switch,
        "find_similar must use indexed vectors"
    );
    let rollback = source
        .admin
        .analysis_switch_rollback(
            &AnalysisSwitchRollbackParams {
                task_kind: TaskKind::VisualEmbedding,
                expected_generation: Some(1),
            },
            None,
        )
        .expect("rollback switch");
    assert_eq!(rollback.task_kind, TaskKind::VisualEmbedding);
    assert!(rollback.head.is_none());
    assert!(rollback.fallback_to_policy);
    let fingerprint_after_switch = {
        let db = open_db(&source.library);
        authority_fingerprint(&db, &fingerprint_ids)
    };
    assert_eq!(fingerprint_before, fingerprint_after_switch);
    let rollback_missing = expect_api_error(source.admin.assets_find_similar(&FindSimilarParams {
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
    assert_eq!(rollback_missing.code, ErrorCode::Conflict);
    assert_eq!(
        rollback_missing.details["reason"],
        json!("visual_index_missing")
    );
    let rebuild_job_id = submit_batch(
        &mut source.admin,
        TaskKind::VisualEmbedding,
        vec![
            effect_asset.clone(),
            peer_asset.clone(),
            hidden_asset.clone(),
        ],
    );
    let rebuild_job = wait_job(&mut source.admin, &rebuild_job_id);
    assert_eq!(rebuild_job.status, JobStatus::Succeeded, "{rebuild_job:?}");
    let similar_after_rollback = source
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
        .expect("find similar after rollback rebuild");
    assert!(
        similar_after_rollback
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    assert_eq!(
        similar_after_rollback
            .retrieval
            .coverage
            .visual_head_generation,
        None
    );
    {
        let db = open_db(&source.library);
        let old_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'provider-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let new_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'provider-b'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(old_vectors > 0, "old space vectors must be retained");
        assert!(new_vectors > 0, "new space vectors must be built");
    }

    st.ai = Some(ai);
}
