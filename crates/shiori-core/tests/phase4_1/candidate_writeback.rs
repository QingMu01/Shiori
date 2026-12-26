use super::support::*;
use super::*;

#[test]
fn candidate_set_resolution_preview_and_writeback() {
    let mut ws = Workspace::start();
    let red = solid_png(64, 64, [255, 0, 0, 255]);
    let blue = solid_png(32, 32, [0, 0, 255, 255]);
    let (asset_id, version_id) = ws.import_single("red.png", &red, "Original", &["red"]);
    fs::write(ws.samples_root.join("blue.png"), &blue).unwrap();
    let (_, _, mut session) = ws.issue_session("writer", CapabilityTier::MetadataWrite);

    let set = session
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("writeback".to_string()),
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_id.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("create set");
    let captured_revision = set.items[0].metadata_revision;
    assert_eq!(captured_revision, 1);

    // Preview uses the captured version and returns a manifest.
    let preview = session
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("preview");
    assert_eq!(preview.state, CandidateItemState::Valid);
    assert_eq!(preview.asset_id, asset_id);
    assert_eq!(preview.version_id, version_id);
    assert_eq!(preview.preview.asset_id, asset_id);
    assert_eq!(preview.preview.version_id, version_id);
    assert_eq!(preview.preview.background, PreviewBackground::Dark);
    assert_eq!(preview.preview.frames.len(), 1);
    assert_eq!(preview.preview.frames[0].frame_key, "f00");

    // Valid writeback succeeds, bumps the revision and writes audit under the new command.
    let updated = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Renamed".to_string()),
                        ..Default::default()
                    },
                }],
            },
            Some("cand-update-key"),
        )
        .expect("update metadata");
    assert_eq!(updated.success_count, 1);
    assert_eq!(updated.status, BatchStatus::Succeeded);
    assert_eq!(updated.items[0].index, 0);
    assert_eq!(updated.items[0].asset_id, asset_id);
    assert!(updated.items[0].ok);
    assert!(updated.items[0].applied);
    assert_eq!(updated.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(updated.items[0].changed_fields, vec!["title".to_string()]);
    assert_eq!(updated.items[0].metadata_revision, Some(2));
    assert_eq!(
        updated.items[0]
            .metadata
            .as_ref()
            .unwrap()
            .fields
            .title
            .as_deref(),
        Some("Renamed")
    );
    assert!(latest_audit_command(&mut ws, "candidates.update_metadata"));
    // Same idempotency key replays without incrementing again.
    let replay = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Renamed".to_string()),
                        ..Default::default()
                    },
                }],
            },
            Some("cand-update-key"),
        )
        .expect("replay update metadata");
    assert_eq!(replay.items[0].metadata_revision, Some(2));
    assert_eq!(ws.asset(&asset_id).metadata_revision, 2);

    // Captured revision is now stale.
    let stale = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Stale".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("stale response");
    assert_eq!(stale.failure_count, 1);
    assert!(!stale.items[0].ok);
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleRevision
    );
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().details["current"]["metadata_revision"],
        json!(2)
    );

    assert_candidate_dry_run_atomic_and_approval(&mut ws, &mut session, &asset_id);

    // Version change: state, preview hint and writeback rejection.
    let red_now = ws.asset(&asset_id);
    assert_eq!(red_now.version.version_id, version_id);
    let root_id = ws.add_import_root();
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: version_id.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "blue.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace content");
    let current = ws.asset(&asset_id);
    let current_version = current.current_version_id.clone();
    assert_ne!(current_version, version_id);

    let changed = session
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: set.candidate_set_id.clone(),
            include_assets: None,
        })
        .expect("get changed");
    assert_eq!(changed.items[0].state, CandidateItemState::VersionChanged);
    assert_eq!(
        changed.items[0].state_reason.as_deref(),
        Some("version_changed")
    );
    assert_eq!(
        changed.items[0].current_version_id.as_deref(),
        Some(current_version.as_str())
    );
    assert_eq!(
        changed.items[0].current_metadata_revision,
        Some(current.metadata_revision)
    );
    assert!(!changed.items[0].available);
    assert!(
        changed.items[0]
            .hint
            .as_deref()
            .unwrap()
            .contains(&current_version)
    );
    assert_eq!(changed.valid_count, 0);
    assert_eq!(changed.invalid_count, 1);

    let changed_preview = session
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("changed preview");
    assert_eq!(changed_preview.state, CandidateItemState::VersionChanged);
    assert_eq!(changed_preview.version_id, version_id);
    assert_eq!(changed_preview.preview.version_id, version_id);
    assert_eq!(
        changed_preview.current_version_id.as_deref(),
        Some(current_version.as_str())
    );
    assert!(changed_preview.hint.is_some());

    let stale_version = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Stale version".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("stale version response");
    let error = stale_version.items[0].error.as_ref().expect("error");
    assert_eq!(error.code, ErrorCode::StaleVersion);
    assert_eq!(error.details["current_version_id"], json!(current_version));
    assert_eq!(error.details["state"], json!("version_changed"));
    assert!(error.details.contains_key("hint"));

    // Trashed state and preview.
    let current_now = ws.asset(&asset_id);
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: Some(current_now.current_version_id.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let trashed = session
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: set.candidate_set_id.clone(),
            include_assets: None,
        })
        .expect("get trashed");
    assert_eq!(trashed.items[0].state, CandidateItemState::Trashed);
    assert_eq!(
        trashed.items[0].state_reason.as_deref(),
        Some("asset_trashed")
    );
    let trashed_preview = session
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("trashed preview");
    assert_eq!(trashed_preview.state, CandidateItemState::Trashed);
    assert_eq!(trashed_preview.preview.version_id, version_id);
    let trashed_update = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Trashed".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("trashed update response");
    let trashed_error = trashed_update.items[0].error.as_ref().unwrap();
    assert_eq!(trashed_error.code, ErrorCode::Conflict);
    assert_eq!(trashed_error.details["reason"], json!("asset_not_active"));

    // Missing index is a per-item failure; preview of a missing item is not_found.
    let missing_preview = expect_api_error(session.candidates_preview(&CandidatesPreviewParams {
        candidate_set_id: set.candidate_set_id.clone(),
        index: 5,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(missing_preview.code, ErrorCode::NotFound);
    assert_eq!(
        missing_preview.details["reason"],
        json!("candidate_item_not_found")
    );

    ws.admin
        .assets_restore(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore");
}

fn assert_candidate_dry_run_atomic_and_approval(
    ws: &mut Workspace,
    session: &mut ApiClient,
    asset_id: &str,
) {
    let asset_id = asset_id.to_string();
    // Dry run reports would_update; atomic batch aborts without writing.
    let fresh = session
        .candidates_create(
            &CandidatesCreateParams {
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_id.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("fresh set");
    let dry = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: fresh.candidate_set_id.clone(),
                dry_run: Some(true),
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("dry summary".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("dry run");
    assert!(dry.dry_run);
    assert_eq!(dry.items[0].status, UpdateMetadataItemStatus::WouldUpdate);
    assert_eq!(ws.asset(&asset_id).metadata_revision, 2);

    let atomic_err = expect_api_error(session.candidates_update_metadata(
        &CandidatesUpdateMetadataParams {
            candidate_set_id: fresh.candidate_set_id.clone(),
            dry_run: None,
            atomic: Some(true),
            approval_id: None,
            items: vec![
                CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("atomic summary".to_string()),
                        ..Default::default()
                    },
                },
                CandidateUpdateMetadataItem {
                    index: 9,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("bad index".to_string()),
                        ..Default::default()
                    },
                },
            ],
        },
        None,
    ));
    assert_eq!(atomic_err.code, ErrorCode::Conflict);
    assert_eq!(atomic_err.details["reason"], json!("atomic_batch_aborted"));
    assert_eq!(ws.asset(&asset_id).metadata_revision, 2);

    // Restricted field write requires approval and binds the captured item.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let restricted = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: fresh.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("needs approval".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("restricted response");
    let restricted_error = restricted.items[0].error.as_ref().expect("error");
    assert_eq!(restricted_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        restricted_error.details["reason"],
        json!("field_restricted")
    );
    assert_eq!(restricted_error.details["approval_required"], json!(true));
    let approval_id = restricted_error.details["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    let approval = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get approval");
    assert_eq!(approval.action, "assets.update_metadata");
    assert_eq!(approval.status, ApprovalStatus::Pending);
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: Some("ok".to_string()),
            },
            None,
        )
        .expect("approve");
    let approved_result = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: fresh.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: Some(approval_id.clone()),
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("needs approval".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("approved update");
    assert_eq!(approved_result.success_count, 1);
    assert_eq!(approved_result.items[0].metadata_revision, Some(3));
    assert_eq!(
        ws.admin
            .admin_approval_get(&ApprovalGetParams { approval_id })
            .unwrap()
            .status,
        ApprovalStatus::Consumed
    );
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Open,
                allowed_kinds: Some(vec![]),
            },
            None,
        )
        .expect("reopen notes");
}

// ---------------------------------------------------------------------------
// 5. find_similar
// ---------------------------------------------------------------------------

#[test]
fn candidate_update_metadata_idempotency_and_prerequisite_order() {
    let mut ws = Workspace::start();
    let red = solid_png(32, 32, [200, 0, 0, 255]);
    let green = solid_png(32, 32, [0, 200, 0, 255]);
    let (asset_a, _) = ws.import_single("red.png", &red, "Red", &["red"]);
    let (asset_b, _) = ws.import_single("green.png", &green, "Green", &["green"]);
    let (_, _, mut session) = ws.issue_session("candidate-idem", CapabilityTier::MetadataWrite);

    let create_set = |session: &mut ApiClient, items: Vec<CandidateRefInput>| {
        session
            .candidates_create(
                &CandidatesCreateParams {
                    items: Some(items),
                    ..Default::default()
                },
                None,
            )
            .expect("create set")
    };
    let item_for = |asset_id: &str| CandidateRefInput {
        asset_id: asset_id.to_string(),
        version_id: None,
        sequence_name: None,
        frame_key: None,
    };
    let update_params = |set_id: &str, title: &str| CandidatesUpdateMetadataParams {
        candidate_set_id: set_id.to_string(),
        dry_run: None,
        atomic: None,
        approval_id: None,
        items: vec![CandidateUpdateMetadataItem {
            index: 0,
            mode: None,
            patch: MetadataPatch {
                title: Some(title.to_string()),
                ..Default::default()
            },
        }],
    };

    // Successful writeback, then delete the set: same-key replay still returns
    // the stored result; same key with different params is a conflict.
    let set = create_set(&mut session, vec![item_for(&asset_a)]);
    let params = update_params(&set.candidate_set_id, "Renamed");
    let first = session
        .candidates_update_metadata(&params, Some("cand-idem-delete"))
        .expect("first update");
    assert_eq!(first.success_count, 1);
    assert_eq!(ws.asset(&asset_a).metadata_revision, 2);
    session
        .candidates_delete(
            &CandidatesDeleteParams {
                candidate_set_id: set.candidate_set_id.clone(),
            },
            None,
        )
        .expect("delete set");
    let replay_after_delete = session
        .candidates_update_metadata(&params, Some("cand-idem-delete"))
        .expect("replay after delete");
    assert_eq!(replay_after_delete, first);
    assert_eq!(ws.asset(&asset_a).metadata_revision, 2);
    let different = update_params(&set.candidate_set_id, "Different");
    let conflict =
        expect_api_error(session.candidates_update_metadata(&different, Some("cand-idem-delete")));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );

    // Expired and lazily deleted set: same-key replay still returns the stored
    // result.
    let set2 = create_set(&mut session, vec![item_for(&asset_b)]);
    let params2 = update_params(&set2.candidate_set_id, "Expiring");
    let write2 = session
        .candidates_update_metadata(&params2, Some("cand-idem-expire"))
        .expect("write before expiry");
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE candidate_sets SET expires_epoch = 1 WHERE candidate_set_id = ?1",
            rusqlite::params![set2.candidate_set_id],
        )
        .unwrap();
    }
    let expired = expect_api_error(session.candidates_get(&CandidatesGetParams {
        candidate_set_id: set2.candidate_set_id.clone(),
        include_assets: None,
    }));
    assert_eq!(expired.code, ErrorCode::NotFound);
    assert_eq!(expired.details["reason"], json!("candidate_set_expired"));
    let replay_after_expiry = session
        .candidates_update_metadata(&params2, Some("cand-idem-expire"))
        .expect("replay after expiry");
    assert_eq!(replay_after_expiry, write2);

    // Approval replay returns the stored result without re-consuming or
    // rejecting the already consumed approval.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let set3 = create_set(&mut session, vec![item_for(&asset_a)]);
    let approval_params = CandidatesUpdateMetadataParams {
        candidate_set_id: set3.candidate_set_id.clone(),
        dry_run: None,
        atomic: None,
        approval_id: None,
        items: vec![CandidateUpdateMetadataItem {
            index: 0,
            mode: None,
            patch: MetadataPatch {
                notes: Some("approved note".to_string()),
                ..Default::default()
            },
        }],
    };
    let restricted = session
        .candidates_update_metadata(&approval_params, None)
        .expect("restricted response");
    let approval_id = restricted.items[0]
        .error
        .as_ref()
        .and_then(|error| error.details.get("approval_id"))
        .and_then(Value::as_str)
        .expect("approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve");
    let approved_params = CandidatesUpdateMetadataParams {
        approval_id: Some(approval_id.clone()),
        ..approval_params
    };
    let approved = session
        .candidates_update_metadata(&approved_params, Some("cand-idem-approval"))
        .expect("approved update");
    assert_eq!(approved.success_count, 1);
    let revision_after_approval = ws.asset(&asset_a).metadata_revision;
    let approval_replay = session
        .candidates_update_metadata(&approved_params, Some("cand-idem-approval"))
        .expect("approval replay");
    assert_eq!(approval_replay, approved);
    assert_eq!(
        ws.asset(&asset_a).metadata_revision,
        revision_after_approval
    );
    assert_eq!(
        ws.admin
            .admin_approval_get(&ApprovalGetParams { approval_id })
            .unwrap()
            .status,
        ApprovalStatus::Consumed
    );
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Open,
                allowed_kinds: Some(vec![]),
            },
            None,
        )
        .expect("reopen notes");

    // Invalid patch/self-relation errors precede candidate state errors.
    let set4 = create_set(&mut session, vec![item_for(&asset_b)]);
    let b_view = ws.asset(&asset_b);
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_b.clone(),
                    expected_version: Some(b_view.current_version_id.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash b");
    let self_relation = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set4.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        relations_add: Some(vec![RelationRef {
                            kind: RelationKind::References,
                            asset_id: asset_b.clone(),
                        }]),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("self relation response");
    assert_eq!(self_relation.failure_count, 1);
    let error = self_relation.items[0]
        .error
        .as_ref()
        .expect("self relation error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("relations"));
    assert_eq!(error.details["reason"], json!("self_relation"));
    let mut bad_patch = MetadataPatch::default();
    bad_patch
        .unknown
        .insert("bogus_field".to_string(), json!("value"));
    let unknown_field = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set4.candidate_set_id,
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: bad_patch,
                }],
            },
            None,
        )
        .expect("unknown patch field response");
    let error = unknown_field.items[0].error.as_ref().expect("patch error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("bogus_field"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));

    // Version-changed state also lets an invalid patch win.
    let set5 = create_set(&mut session, vec![item_for(&asset_a)]);
    let a_view = ws.asset(&asset_a);
    let root_id = ws.add_import_root();
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_a.clone(),
                expected_version: a_view.current_version_id.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "green.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace content");
    let mut bad_patch = MetadataPatch::default();
    bad_patch
        .unknown
        .insert("bogus_field".to_string(), json!("value"));
    let version_changed_patch = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set5.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: bad_patch,
                }],
            },
            None,
        )
        .expect("version changed invalid patch");
    let error = version_changed_patch.items[0]
        .error
        .as_ref()
        .expect("patch error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("bogus_field"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));

    // Set visibility/ownership precedes envelope/approval validation.
    let (_, _, mut other) = ws.issue_session("candidate-other", CapabilityTier::MetadataWrite);
    let valid_patch = MetadataPatch {
        title: Some("Other".to_string()),
        ..Default::default()
    };
    let two_items = CandidatesUpdateMetadataParams {
        candidate_set_id: set5.candidate_set_id.clone(),
        dry_run: None,
        atomic: None,
        approval_id: Some("missing-approval".to_string()),
        items: vec![
            CandidateUpdateMetadataItem {
                index: 0,
                mode: None,
                patch: valid_patch.clone(),
            },
            CandidateUpdateMetadataItem {
                index: 0,
                mode: None,
                patch: valid_patch,
            },
        ],
    };
    let hidden = expect_api_error(other.candidates_update_metadata(&two_items, None));
    assert_eq!(hidden.code, ErrorCode::NotFound);
    assert_eq!(hidden.details["reason"], json!("candidate_set_not_found"));
}
