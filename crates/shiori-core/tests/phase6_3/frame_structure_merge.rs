use super::support::*;
use super::*;

#[test]
fn frame_structure_merge_versions_diff_audit_and_acl() {
    let mut ws = Workspace::start();
    ws.write("frames.png", &texture_png(16, 8));
    ws.write("other.png", &texture_png(16, 8));
    let (asset_id, v1) = import_one(&mut ws, frame_item("frames.png", "mergeframealpha", 12.0));
    let (other_asset, _) = import_one(&mut ws, frame_item("other.png", "other-frame", 12.0));
    let (h1_id, _h1_token, mut h1) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "frame-human-one",
        CapabilityTier::FullContentWrite,
        "h1",
    );
    let (_h2_id, _h2_token, mut h2) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "frame-human-two",
        CapabilityTier::FullContentWrite,
        "h2",
    );
    let (ai_id, _ai_token, mut ai) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "frame-ai",
        CapabilityTier::FullContentWrite,
        "ai",
    );
    let _ = ai_id;

    // A (H1) based on v1 creates v2 with fps 24.
    let set = h1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                frame_structure: grid_spec(24.0),
                dry_run: None,
            },
            None,
        )
        .expect("set fps 24");
    let v2 = set.current_version_id.clone();
    assert_eq!(set.version.as_ref().unwrap().version_number, 2);

    // B (H2) still expects v1 => stale_version with current summary.
    let stale = expect_api_error(h2.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v1, grid_spec(30.0), None, false),
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);
    assert_eq!(stale.details["current"]["current_version_id"], json!(v2));
    assert_eq!(stale.details["current"]["version_number"], json!(2));
    assert_eq!(
        stale.details["current"]["frame_structure_summary"]["fps"],
        json!(24.0)
    );
    assert_eq!(stale.details["base_version_id"], json!(v1));
    assert!(
        stale.details["current"].get("version").is_none(),
        "stale_version details.current must only carry contracted fields: {stale:?}"
    );

    // B dry_run merge based on v1 expected v2.
    let dry = h2
        .assets_merge_frame_structure(
            &merge_frame_params(
                &asset_id,
                &v1,
                &v2,
                grid_spec(30.0),
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
                true,
            ),
            None,
        )
        .expect("dry frame merge");
    assert_eq!(dry.status, FrameStructureMergeStatus::WouldMerge);
    assert!(dry.version_id.is_none());
    assert!(dry.version_number.is_none());
    assert_eq!(dry.summary.as_ref().unwrap().fps, Some(30.0));
    assert_eq!(
        dry.diff.as_ref().unwrap().sequences_changed[0].fields,
        vec!["fps"]
    );
    assert_eq!(dry.decisions.len(), 1);
    assert_eq!(ws.get_asset(&asset_id).current_version_id, v2);

    // Formal merge creates v3, records decision/audit/events, preserves history.
    let merged = h2
        .assets_merge_frame_structure(
            &merge_frame_params(
                &asset_id,
                &v1,
                &v2,
                grid_spec(30.0),
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
                false,
            ),
            Some("frame-merge-key"),
        )
        .expect("merge frame");
    assert_eq!(merged.status, FrameStructureMergeStatus::Merged);
    let v3 = merged.version_id.clone().expect("v3");
    assert_eq!(merged.version_number, Some(3));
    assert_eq!(merged.summary.as_ref().unwrap().fps, Some(30.0));
    assert_eq!(merged.asset_id, asset_id);
    assert_eq!(merged.base_version_id, v1);
    assert_eq!(merged.expected_version_id, v2);
    let replay = h2
        .assets_merge_frame_structure(
            &merge_frame_params(
                &asset_id,
                &v1,
                &v2,
                grid_spec(30.0),
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
                false,
            ),
            Some("frame-merge-key"),
        )
        .expect("replay merge frame");
    assert_eq!(replay, merged);
    let reused = expect_api_error(h2.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v2, grid_spec(45.0), None, false),
        Some("frame-merge-key"),
    ));
    assert_eq!(reused.code, ErrorCode::Conflict);

    // History v1/v2/v3 remains readable and current version is v3.
    let current = ws.get_asset(&asset_id);
    assert_eq!(current.current_version_id, v3);
    assert_eq!(current.selected_version_id, v3);
    assert_eq!(current.version.sequences[0].fps, Some(30.0));
    for (version_id, expected_number, expected_fps, expected_origin) in [
        (v1.as_str(), 1u32, 12.0f64, VersionOrigin::Import),
        (v2.as_str(), 2, 24.0, VersionOrigin::StructureUpdate),
        (v3.as_str(), 3, 30.0, VersionOrigin::StructureUpdate),
    ] {
        let result = ws
            .admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.to_string()),
                }],
                include_suggestions: None,
            })
            .expect("get version");
        let asset = result.items[0].asset.as_ref().expect("asset");
        assert_eq!(asset.selected_version_id, version_id);
        assert_eq!(asset.version.version_number, expected_number);
        assert_eq!(asset.version.sequences[0].fps, Some(expected_fps));
        assert_eq!(asset.version.origin, expected_origin);
        assert_eq!(asset.version.file_refs, current.version.file_refs);
    }
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    let (kind, base_ref, expected_ref, result_ref, choices_json, actor_json): (
        String,
        String,
        String,
        Option<String>,
        String,
        String,
    ) = db
        .query_row(
            "SELECT kind, base_ref, expected_ref, result_ref, choices_json, actor_json
             FROM conflict_decisions WHERE kind = 'frame_structure'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(kind, "frame_structure");
    assert_eq!(base_ref, v1);
    assert_eq!(expected_ref, v2);
    assert_eq!(result_ref.as_deref(), Some(v3.as_str()));
    let choices: Value = serde_json::from_str(&choices_json).unwrap();
    assert_eq!(choices["summary"]["fps"], json!(30.0));
    assert_eq!(choices["choices"][0]["field"], json!("fps"));
    assert_eq!(choices["choices"][0]["decision"], json!("manual"));
    let actor: Value = serde_json::from_str(&actor_json).unwrap();
    assert_eq!(actor["principal_id"], json!("frame-human-two"));

    let events = read_events(&mut ws.admin, 0).0;
    let merged_event = events
        .iter()
        .rev()
        .find(|event| event.event_type == "asset.frame_structure_merged")
        .expect("frame merge event");
    assert_eq!(merged_event.data["asset_id"], json!(asset_id));
    assert_eq!(merged_event.data["base_version_id"], json!(v1));
    assert_eq!(merged_event.data["expected_version_id"], json!(v2));
    assert_eq!(merged_event.data["version_id"], json!(v3));
    assert_eq!(merged_event.data["previous_version_id"], json!(v2));
    assert_eq!(
        merged_event.data["actor"]["principal_id"],
        json!("frame-human-two")
    );
    let version_event = events
        .iter()
        .rev()
        .find(|event| {
            event.event_type == "asset.version_created" && event.data["version_id"] == json!(v3)
        })
        .expect("version event");
    assert_eq!(version_event.data["origin"], json!("structure_update"));
    assert_eq!(
        version_event.data["actor"]["principal_id"],
        json!("frame-human-two")
    );
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(100),
            asset_id: Some(asset_id.clone()),
            session_id: None,
            command: Some("assets.merge_frame_structure".to_string()),
            result: None,
        })
        .expect("audit");
    assert_eq!(audit.events.len(), 1);
    assert_eq!(audit.events[0].detail["base_version_id"], json!(v1));
    assert_eq!(audit.events[0].detail["version_id"], json!(v3));

    // Search only points at the current version (poll until reconcile completes).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let search = ws
            .admin
            .assets_search(&SearchParams {
                query: Some("mergeframealpha".to_string()),
                filters: SearchFilters::default(),
                limit: Some(10),
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("search");
        if let Some(card) = search.items.iter().find(|card| card.asset_id == asset_id)
            && card.version_id == v3
        {
            break;
        }
        assert!(Instant::now() < deadline, "search did not refresh to {v3}");
        std::thread::sleep(Duration::from_millis(50));
    }

    // No-changes and invalid structure / base validation.
    let unchanged = h2
        .assets_merge_frame_structure(
            &merge_frame_params(&asset_id, &v1, &v3, grid_spec(30.0), None, false),
            None,
        )
        .expect("unchanged merge");
    assert_eq!(unchanged.status, FrameStructureMergeStatus::NoChanges);
    assert!(unchanged.version_id.is_none());
    assert!(!unchanged.diff.as_ref().unwrap().changed);
    let mut bad = grid_spec(30.0);
    bad.grid.as_mut().unwrap().cell = [100, 100];
    let invalid = expect_api_error(h2.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v3, bad, None, false),
        None,
    ));
    assert_eq!(invalid.code, ErrorCode::InvalidRequest);
    assert_eq!(detail_str(&invalid, "reason"), Some("grid_out_of_bounds"));
    for base in ["missing-base-version", other_asset.as_str()] {
        let error = expect_api_error(h2.assets_merge_frame_structure(
            &merge_frame_params(&asset_id, base, &v3, grid_spec(30.0), None, false),
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(detail_str(&error, "reason"), Some("invalid_base_version"));
    }

    // Read-only session lacks capability; ACL-hidden asset is not_found.
    let (_ro_id, _ro_token, mut ro) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "frame-reader",
        CapabilityTier::ReadOnly,
        "ro",
    );
    let denied = expect_api_error(ro.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v3, grid_spec(30.0), None, false),
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "frame-ai".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny ai");
    let hidden = expect_api_error(ai.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v3, grid_spec(30.0), None, false),
        None,
    ));
    assert_eq!(hidden.code, ErrorCode::NotFound);

    // Concurrent merges: H1 and H2 both target v3; first wins, second gets stale.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "frame-ai".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow ai");
    let first = h1
        .assets_merge_frame_structure(
            &merge_frame_params(&asset_id, &v3, &v3, grid_spec(36.0), None, false),
            None,
        )
        .expect("first concurrent merge");
    let v4 = first.version_id.clone().expect("v4");
    assert_eq!(first.version_number, Some(4));
    let second = expect_api_error(h2.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v3, &v3, grid_spec(48.0), None, false),
        None,
    ));
    assert_eq!(second.code, ErrorCode::StaleVersion);
    assert_eq!(second.details["current"]["current_version_id"], json!(v4));
    let retried = h2
        .assets_merge_frame_structure(
            &merge_frame_params(&asset_id, &v3, &v4, grid_spec(48.0), None, false),
            None,
        )
        .expect("retry merge");
    let v5 = retried.version_id.clone().expect("v5");
    assert_eq!(retried.version_number, Some(5));
    // Revoking H1 leaves H2 able to continue editing.
    ws.admin
        .admin_session_revoke(&RevokeSessionParams { session_id: h1_id }, None)
        .expect("revoke h1");
    let revoked = expect_api_error(h1.assets_get(&AssetsGetParams {
        items: vec![AssetGetRequest {
            asset_id: asset_id.clone(),
            version_id: None,
        }],
        include_suggestions: None,
    }));
    assert_eq!(revoked.code, ErrorCode::Unauthenticated);
    let continued = h2
        .assets_merge_frame_structure(
            &merge_frame_params(&asset_id, &v4, &v5, grid_spec(60.0), None, false),
            None,
        )
        .expect("continue after revoke");
    assert_eq!(continued.version_number, Some(6));
    assert_eq!(ws.get_asset(&asset_id).version.sequences[0].fps, Some(60.0));
}
