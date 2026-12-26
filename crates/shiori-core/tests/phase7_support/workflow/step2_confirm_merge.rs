use super::*;

pub(crate) fn step2_confirm_merge(st: &mut JointState) {
    let source = &mut st.source;
    let effect_asset = st.effect_asset.clone();
    let effect_v1 = st.effect_v1.clone();
    let peer_asset = st.peer_asset.clone();
    let scratch_asset = st.scratch_asset.clone();
    let scratch_version = st.scratch_version.clone();
    let original_effect_blob = st.original_effect_blob.clone();
    let allowed_ids = st.allowed_ids.clone();
    let ai_rule_source = st.ai_rule_source.clone();
    let ai_token = st.ai_token.clone();
    let ai_set_id = st.ai_set_id.clone();
    let operator_set_id = st.operator_set_id.clone();
    let mut operator = st.operator.take().expect("operator session");
    let mut reviewer = st.reviewer.take().expect("reviewer session");

    // --- Step 2: human confirmation, frame structure edit/merge, model
    // selection, hub move, exports and previews ---
    let confirm_preview = operator
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: operator_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("confirm preview");
    assert_eq!(confirm_preview.state, CandidateItemState::Valid);
    assert_eq!(confirm_preview.version_id, effect_v1);
    let confirmed = operator
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: operator_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("人工确认：向上爆发序列".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("candidate metadata writeback");
    assert_eq!(confirmed.status, BatchStatus::Succeeded, "{confirmed:?}");
    assert!(confirmed.items[0].applied);
    assert_eq!(confirmed.items[0].metadata_revision, Some(2));
    let effect_after_confirm = source.get_asset(&effect_asset);
    assert_eq!(effect_after_confirm.metadata_revision, 2);
    assert_eq!(
        effect_after_confirm.metadata.fields.summary.as_deref(),
        Some("人工确认：向上爆发序列")
    );

    let set_v2 = operator
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: effect_asset.clone(),
                expected_version: effect_v1.clone(),
                frame_structure: frame_merge_structure(24.0),
                dry_run: None,
            },
            None,
        )
        .expect("set frame structure");
    let effect_v2 = set_v2.current_version_id.clone();
    assert_eq!(set_v2.version.as_ref().unwrap().version_number, 2);
    assert_eq!(
        set_v2.version.as_ref().unwrap().sequences[0].fps,
        Some(24.0)
    );
    let stale_merge = expect_api_error(reviewer.assets_merge_frame_structure(
        &merge_frame_params(&effect_asset, &effect_v1, &effect_v1, 30.0, None),
        None,
    ));
    assert_eq!(stale_merge.code, ErrorCode::StaleVersion);
    assert_eq!(
        stale_merge.details["current"]["current_version_id"],
        json!(effect_v2)
    );
    let merged = reviewer
        .assets_merge_frame_structure(
            &merge_frame_params(
                &effect_asset,
                &effect_v1,
                &effect_v2,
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
    let effect_v3 = merged.version_id.clone().expect("merged version");
    assert_eq!(merged.status, FrameStructureMergeStatus::Merged);
    assert_eq!(merged.version_number, Some(3));
    assert_eq!(merged.summary.as_ref().unwrap().fps, Some(30.0));
    let decisions = source
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(effect_asset.clone()),
            kind: Some(ConflictDecisionKind::FrameStructure),
            limit: Some(10),
            cursor: None,
        })
        .expect("frame decisions");
    assert_eq!(decisions.decisions.len(), 1);
    assert_eq!(
        decisions.decisions[0].result_ref.as_deref(),
        Some(effect_v3.as_str())
    );

    // Tighten the AI read policy while its client is disconnected.
    let mut acl_update = access_rule_params(
        PrincipalKind::Ai,
        AI_PRINCIPAL,
        AccessEffect::Allow,
        AccessResourceScope::AssetIds,
        Some(&allowed_ids),
        AccessFieldScope::Names,
        Some(&[
            "title",
            "summary",
            "tags",
            "series",
            "category",
            "license_scope",
            "valid_from",
            "valid_until",
            "review_status",
        ]),
        AccessCollectionScope::All,
        None,
    );
    acl_update.rule_id = Some(ai_rule_source.rule.rule_id.clone());
    acl_update.expected_revision = Some(ai_rule_source.rule.revision);
    let updated_rule = source
        .admin
        .admin_access_rule_set(&acl_update, None)
        .expect("update ai access rule");
    assert!(updated_rule.access_generation > ai_rule_source.access_generation);

    // Reconnect the AI client with the same credential; its read view now
    // reflects the tightened fields, the new version and the stale candidates.
    let mut ai = ApiClient::connect_data(&source.runtime, ai_token.clone()).expect("ai reconnect");
    let after_acl = ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("ai get after acl")
        .items[0]
        .asset
        .clone()
        .expect("ai effect after acl");
    assert_eq!(after_acl.metadata.fields.description, None);
    assert_eq!(
        after_acl.metadata.fields.summary.as_deref(),
        Some("人工确认：向上爆发序列")
    );
    assert_eq!(after_acl.metadata_revision, 2);
    assert_eq!(after_acl.current_version_id, effect_v3);
    assert_eq!(after_acl.version.version_number, 3);
    assert_eq!(after_acl.version.sequences[0].fps, Some(30.0));
    assert_eq!(
        after_acl.version.file_refs[0].blob_sha256,
        original_effect_blob
    );
    for (version_id, number, fps, origin) in [
        (&effect_v1, 1u32, 12.0f64, VersionOrigin::Import),
        (&effect_v2, 2, 24.0, VersionOrigin::StructureUpdate),
        (&effect_v3, 3, 30.0, VersionOrigin::StructureUpdate),
    ] {
        let view = ai
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: effect_asset.clone(),
                    version_id: Some(version_id.clone()),
                }],
                include_suggestions: None,
            })
            .expect("ai historical version")
            .items[0]
            .asset
            .clone()
            .expect("historical version asset");
        assert_eq!(view.selected_version_id, *version_id);
        assert_eq!(view.version.version_number, number);
        assert_eq!(view.version.sequences[0].fps, Some(fps));
        assert_eq!(view.version.origin, origin);
        assert_eq!(view.version.file_refs[0].blob_sha256, original_effect_blob);
        assert_eq!(view.version.frame_map.frames.len(), 8);
        assert!(view.version.frame_map.frames[7].empty);
    }
    let ai_desc_after = ai
        .assets_search(&SearchParams {
            query: Some(DESCRIPTION_MARKER.to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("ai hidden description search");
    assert!(ai_desc_after.items.is_empty());
    let admin_desc_after = source
        .admin
        .assets_search(&SearchParams {
            query: Some(DESCRIPTION_MARKER.to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("admin description search");
    assert!(
        admin_desc_after
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    let ai_candidates = ai
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: ai_set_id.clone(),
            include_assets: None,
        })
        .expect("ai candidates after version change");
    let stale_effect_item = ai_candidates
        .items
        .iter()
        .find(|item| item.asset_id == effect_asset)
        .expect("effect candidate item");
    assert_eq!(stale_effect_item.state, CandidateItemState::VersionChanged);
    assert_eq!(
        stale_effect_item.current_version_id.as_deref(),
        Some(effect_v3.as_str())
    );
    assert!(
        stale_effect_item
            .hint
            .as_deref()
            .unwrap_or("")
            .contains(&effect_v3)
    );
    let stale_index = stale_effect_item.index;
    let stale_preview = ai
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: ai_set_id.clone(),
            index: stale_index,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("stale candidate preview");
    assert_eq!(stale_preview.state, CandidateItemState::VersionChanged);
    assert_eq!(stale_preview.version_id, effect_v1);
    assert_eq!(stale_preview.preview.frames[0].frame_key, "f01");
    assert_eq!(
        stale_preview.current_version_id.as_deref(),
        Some(effect_v3.as_str())
    );

    // Lifecycle change during the disconnected window: trash and restore.
    let trash = operator
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: scratch_asset.clone(),
                    expected_version: Some(scratch_version.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash scratch");
    assert_eq!(trash.status, BatchStatus::Succeeded, "{trash:?}");
    assert_eq!(trash.items[0].status, LifecycleItemStatus::Trashed);
    let trash_list = source
        .admin
        .admin_trash_list(&TrashListParams {
            limit: None,
            cursor: None,
        })
        .expect("trash list");
    assert!(
        trash_list
            .items
            .iter()
            .any(|item| item.asset_id == scratch_asset)
    );
    let restored_scratch = operator
        .assets_restore(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: scratch_asset.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore scratch");
    assert_eq!(
        restored_scratch.items[0].status,
        LifecycleItemStatus::Restored
    );
    assert_eq!(
        source.get_asset(&scratch_asset).lifecycle.status,
        LifecycleState::Active
    );

    st.effect_v3 = effect_v3.clone();
    st.ai = Some(ai);
    st.operator = Some(operator);
    st.reviewer = Some(reviewer);
}
