use super::*;

/// Exercises the capabilities introduced after an old schema was created:
/// seeded rights, independent access rules, candidate sets, similarity,
/// frame-structure conflict merging, library transfer and backup restore.
pub(crate) fn verify_upgraded_capabilities(ws: &mut Workspace, seed: &HistoricalLibrary) {
    let effect = asset_by_code(seed, "A");
    let hidden = asset_by_code(seed, "D");

    // v17 rights seed for existing assets.
    let seeded_rights = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: effect.asset_id.clone(),
            include_history: Some(true),
        })
        .expect("seeded rights");
    assert_eq!(seeded_rights.revision, 1);
    assert_eq!(seeded_rights.status, RightsStatus::Unknown);
    assert!(!seeded_rights.fields["license_scope"].known);
    let history = seeded_rights.history.expect("rights history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].source.policy.as_deref(), Some("schema_v17_seed"));

    // Rights revision and access rule filtering on the upgraded library.
    let revised = revise_rights(
        &mut ws.admin,
        &effect.asset_id,
        1,
        &[
            ("license_scope", rights_update(true, Some("commercial"))),
            (
                "valid_from",
                rights_update(true, Some("2026-01-01T00:00:00Z")),
            ),
            (
                "valid_until",
                rights_update(true, Some("2027-12-31T00:00:00Z")),
            ),
            ("review_status", rights_update(true, Some("accepted"))),
            (
                "source_credential",
                rights_update(true, Some("contract-legacy-1")),
            ),
            ("note", rights_update(true, Some("private legal note"))),
        ],
    );
    assert_eq!(revised.revision, 2);
    assert_eq!(revised.status, RightsStatus::Valid);

    let allowed_ids = vec![effect.asset_id.clone()];
    let rule = allow_assets_with_fields(
        &mut ws.admin,
        "legacy-ai",
        &allowed_ids,
        &[
            "title",
            "summary",
            "license_scope",
            "valid_from",
            "valid_until",
            "review_status",
        ],
    );
    assert_eq!(rule.access_generation, 1);
    let (_session_id, _token, mut ai) = ws.issue_session(
        PrincipalKind::Ai,
        "legacy-ai",
        CapabilityTier::ReadOnly,
        "phase7",
    );
    let search = ai
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            ..SearchParams::default()
        })
        .expect("ai search");
    assert_eq!(search.items.len(), 1);
    assert_eq!(search.items[0].asset_id, effect.asset_id);
    let hidden_get = ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: hidden.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("hidden get result");
    assert_eq!(hidden_get.failure_count, 1);
    assert_eq!(
        hidden_get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let rights = ai
        .assets_rights_get(&RightsGetParams {
            asset_id: effect.asset_id.clone(),
            fields: None,
            include_history: None,
        })
        .expect("filtered rights");
    assert_eq!(rights.fields.len(), 4);
    assert!(!rights.fields.contains_key("note"));
    assert!(!rights.fields.contains_key("source_credential"));
    let hidden_field = expect_api_error(ai.assets_rights_get(&RightsGetParams {
        asset_id: effect.asset_id.clone(),
        fields: Some(vec![RightsField::Note]),
        include_history: None,
    }));
    assert_eq!(hidden_field.code, ErrorCode::OutOfScope);
    assert_eq!(hidden_field.details["reason"], json!("field_out_of_scope"));

    // Candidate set references survive migration and render captured previews.
    let candidates = ai
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("legacy candidates".to_string()),
                items: Some(vec![CandidateRefInput {
                    asset_id: effect.asset_id.clone(),
                    version_id: None,
                    sequence_name: Some("default".to_string()),
                    frame_key: Some("f01".to_string()),
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("legacy candidates");
    assert_eq!(candidates.items[0].state, CandidateItemState::Valid);
    let preview = ai
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: candidates.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("candidate preview");
    assert_eq!(preview.preview.frames[0].frame_key, "f01");

    // Reference-frame similarity on upgraded indexes with hidden assets
    // filtered for the AI principal.
    let stub = ProviderStub::start();
    configure_provider(
        &mut ws.admin,
        "legacy-visual",
        &stub.endpoint,
        "legacy-model",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        AnalysisProviderDeployment::External,
    );
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("analysis settings");
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "legacy-visual",
        true,
    );
    let no_index = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(effect.asset_id.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: Some("f01".to_string()),
            time_ms: None,
            track_id: None,
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: Some(10),
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(no_index.code, ErrorCode::Conflict);
    assert_eq!(no_index.details["reason"], json!("visual_index_missing"));
    let visual_job_id = submit_batch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        vec![effect.asset_id.clone(), hidden.asset_id.clone()],
    );
    let job = wait_job(&mut ws.admin, &visual_job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let similar_admin = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect.asset_id.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(10),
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
            .any(|card| card.asset_id == hidden.asset_id)
    );
    assert!(
        similar_admin
            .items
            .iter()
            .all(|card| card.asset_id != effect.asset_id)
    );
    let similar_ai = ai
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect.asset_id.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(10),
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
            .all(|card| card.asset_id != hidden.asset_id)
    );

    // Content profile derived from the migrated legacy version.
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: effect.asset_id.clone(),
            version_id: Some(effect.version_id.clone()),
            include_units: Some(true),
            units_limit: Some(50),
            units_cursor: None,
        })
        .expect("content inspect legacy");
    assert_eq!(inspect.capability.asset_class, AssetClass::FrameSequence);
    assert_eq!(inspect.capability.format_id, "png");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);

    // Frame-structure conflict merge records a decision and events.
    let (_, _, mut human_one) = ws.issue_session(
        PrincipalKind::Human,
        "legacy-editor",
        CapabilityTier::FullContentWrite,
        "ui",
    );
    let (_, _, mut human_two) = ws.issue_session(
        PrincipalKind::Human,
        "legacy-reviewer",
        CapabilityTier::FullContentWrite,
        "ui",
    );
    let set = human_one
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: effect.asset_id.clone(),
                expected_version: effect.version_id.clone(),
                frame_structure: frame_merge_structure(24.0),
                dry_run: None,
            },
            None,
        )
        .expect("set frame structure fps 24");
    let v2 = set.current_version_id.clone();
    let stale = expect_api_error(human_two.assets_merge_frame_structure(
        &merge_frame_params(
            &effect.asset_id,
            &effect.version_id,
            &effect.version_id,
            30.0,
            None,
        ),
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);
    let merged = human_two
        .assets_merge_frame_structure(
            &merge_frame_params(
                &effect.asset_id,
                &effect.version_id,
                &v2,
                30.0,
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
            ),
            None,
        )
        .expect("merge frame structure");
    let v3 = merged.version_id.clone().expect("v3");
    assert_eq!(merged.summary.as_ref().unwrap().fps, Some(30.0));
    let decisions = ws
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(effect.asset_id.clone()),
            kind: Some(ConflictDecisionKind::FrameStructure),
            limit: Some(10),
            cursor: None,
        })
        .expect("conflict decisions");
    assert_eq!(decisions.decisions.len(), 1);
    assert_eq!(
        decisions.decisions[0].result_ref.as_deref(),
        Some(v3.as_str())
    );
    let events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("events after merge");
    assert!(
        events
            .events
            .iter()
            .any(|event| event.event_type == "asset.frame_structure_merged")
    );

    // Transfer receipts work on the upgraded library.
    let mut target = Workspace::start();
    let target_info = target.admin.admin_server_info().expect("target info");
    let package_dir = ws.tmp_path("legacy-transfer-package");
    let export = ws
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "legacy-transfer-1".to_string(),
                asset_id: hidden.asset_id.clone(),
                target_library_id: target_info.server.library_id.clone(),
                package_dir: package_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("transfer export");
    let import = target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "legacy-transfer-1".to_string(),
                source_library_id: ws.admin.admin_server_info().unwrap().server.library_id,
                package_dir: package_dir.to_string_lossy().into_owned(),
                placement_override: None,
            },
            None,
        )
        .expect("transfer import");
    assert_eq!(import.asset_id, hidden.asset_id);
    let finalized = ws
        .admin
        .admin_transfer_finalize(
            &TransferFinalizeParams {
                transfer_id: "legacy-transfer-1".to_string(),
                target_library_id: target_info.server.library_id.clone(),
                package_digest: export.package_digest.clone(),
            },
            None,
        )
        .expect("transfer finalize");
    assert_eq!(finalized.lifecycle.status, LifecycleState::Trashed);
    let status = ws
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: "legacy-transfer-1".to_string(),
        })
        .expect("transfer status");
    assert_eq!(status.receipts.len(), 1);
    assert_eq!(status.export.unwrap().state, "finalized");
    target.stop();

    // Backup restore keeps old versions, metadata, rights and access rules.
    let backup_dir = ws.tmp_path("legacy-backup");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    assert_eq!(backup.library_id, seed.library_id);
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("backup verify");
    assert!(verified.valid, "{verified:?}");
    let restore_path = ws.tmp_path("legacy-restored");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_path.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("backup restore");
    assert_eq!(restored.library_id, seed.library_id);
    assert_eq!(restored.library_schema_version, 23);
    assert!(restored.sessions_revoked >= 1);
    assert!(restored.derived_cleared);
    assert!(restored.requires_session_reissue);
    let runtime = ws.tmp_path("legacy-restored-runtime");
    let log = ws.tmp_path("legacy-restored-core.log");
    let mut restored_ws = Workspace::attach(
        &ws.base_dir.clone(),
        &restore_path,
        &runtime,
        &log,
        &base_envs(),
    );
    let restored_asset = restored_ws.get_asset(&effect.asset_id);
    assert_eq!(restored_asset.current_version_id, v3);
    assert_eq!(restored_asset.version.version_number, 3);
    let old_version = restored_ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect.asset_id.clone(),
                version_id: Some(effect.version_id.clone()),
            }],
            include_suggestions: None,
        })
        .expect("old version after restore")
        .items[0]
        .asset
        .clone()
        .expect("old version asset");
    assert_eq!(old_version.version.version_number, 1);
    let restored_rights = restored_ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: effect.asset_id.clone(),
            include_history: Some(true),
        })
        .expect("rights after restore");
    assert_eq!(restored_rights.revision, 2);
    assert_eq!(
        restored_rights.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );
    let rules = restored_ws
        .admin
        .admin_access_rule_list(&AccessRuleListParams::default())
        .expect("rules after restore");
    assert!(
        rules
            .rules
            .iter()
            .any(|rule| rule.principal_id == "legacy-ai")
    );
    let restored_preview = restored_ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: effect.asset_id.clone(),
            version_id: Some(effect.version_id.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview after restore");
    assert_eq!(restored_preview.frames[0].frame_key, "f01");
    let audit = restored_ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(500),
            asset_id: None,
            session_id: None,
            command: Some("admin.backup.restore".to_string()),
            result: None,
        })
        .expect("restore audit");
    assert!(!audit.events.is_empty());
    restored_ws.stop();
}
