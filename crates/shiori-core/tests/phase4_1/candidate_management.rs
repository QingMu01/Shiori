use super::support::*;
use super::*;

#[test]
fn candidate_sets_management_isolation_limits_and_expiry() {
    let mut ws = Workspace::start();
    let red_a = solid_png(64, 64, [255, 0, 0, 255]);
    let red_b = solid_png(64, 64, [250, 5, 5, 255]);
    let (asset_a, version_a) = ws.import_single("a.png", &red_a, "A", &["red"]);
    let (asset_b, _version_b) = ws.import_single("b.png", &red_b, "B", &["red"]);

    let (_, _, mut alice) = ws.issue_session("alice", CapabilityTier::ReadOnly);
    let (_, _, mut bob) = ws.issue_session("bob", CapabilityTier::ReadOnly);

    assert_candidate_create_validation_errors(&mut alice, &asset_a, &version_a, &asset_b);

    // Alice and Bob create different ordered sets.
    let alice_set = alice
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("  alice order  ".to_string()),
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: asset_a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: asset_b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
                ..Default::default()
            },
            Some("create-key-1"),
        )
        .expect("alice create");
    assert_eq!(alice_set.name.as_deref(), Some("alice order"));
    assert_eq!(alice_set.revision, 1);
    assert_eq!(alice_set.capacity, 200);
    assert_eq!(alice_set.count, 2);
    assert_eq!(alice_set.valid_count, 2);
    assert_eq!(alice_set.invalid_count, 0);
    assert_eq!(alice_set.owner_kind, CandidateSetOwnerKind::Session);
    assert_eq!(
        alice_set.owner_session_id.as_deref(),
        Some(alice_set.owner_session_id.as_deref().unwrap())
    );
    assert_eq!(alice_set.items[0].asset_id, asset_a);
    assert_eq!(alice_set.items[1].asset_id, asset_b);
    assert!(alice_set.items[0].available);
    assert_eq!(alice_set.items[0].state, CandidateItemState::Valid);
    assert!(alice_set.items[0].asset.is_none());
    // Idempotent replay returns the same set and does not create another one.
    let replay = alice
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("  alice order  ".to_string()),
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: asset_a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: asset_b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
                ..Default::default()
            },
            Some("create-key-1"),
        )
        .expect("replay create");
    assert_eq!(replay.candidate_set_id, alice_set.candidate_set_id);
    assert_eq!(
        alice
            .candidates_list(&CandidatesListParams::default())
            .unwrap()
            .sets
            .len(),
        1
    );

    let bob_set = bob
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("bob order".to_string()),
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: asset_b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: asset_a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
                ..Default::default()
            },
            None,
        )
        .expect("bob create");
    assert_eq!(bob_set.items[0].asset_id, asset_b);
    assert_eq!(bob_set.items[1].asset_id, asset_a);

    // Ordered retrieval and include_assets.
    let fetched = alice
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            include_assets: Some(true),
        })
        .expect("get");
    assert_eq!(fetched.items.len(), 2);
    assert_eq!(fetched.items[0].asset_id, asset_a);
    let asset_view = fetched.items[0].asset.as_ref().expect("asset included");
    assert_eq!(asset_view.selected_version_id, version_a);
    assert_eq!(
        asset_view.metadata_revision,
        fetched.items[0].metadata_revision
    );
    let fetched_no_assets = alice
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            include_assets: Some(false),
        })
        .expect("get");
    assert!(fetched_no_assets.items[0].asset.is_none());

    // Cross-session access is not_found (including admin visibility).
    for error in [
        expect_api_error(bob.candidates_get(&CandidatesGetParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            include_assets: None,
        })),
        expect_api_error(bob.candidates_update(
            &CandidatesUpdateParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
                ..Default::default()
            },
            None,
        )),
        expect_api_error(bob.candidates_delete(
            &CandidatesDeleteParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
            },
            None,
        )),
        expect_api_error(bob.candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })),
    ] {
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.details["reason"], json!("candidate_set_not_found"));
    }
    assert!(
        bob.candidates_list(&CandidatesListParams::default())
            .unwrap()
            .sets
            .iter()
            .all(|set| set.candidate_set_id != alice_set.candidate_set_id)
    );
    // Admin sees both sets.
    let admin_sets = ws
        .admin
        .candidates_list(&CandidatesListParams::default())
        .unwrap();
    assert_eq!(admin_sets.sets.len(), 2);

    // Update: append, expected_revision conflict, replace ordering and capacity.
    let appended = alice
        .candidates_update(
            &CandidatesUpdateParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
                expected_revision: Some(1),
                capacity: Some(3),
                ttl_seconds: Some(120),
                name: None,
                mode: Some(CandidateUpdateMode::Append),
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: Some(version_a.clone()),
                    sequence_name: None,
                    frame_key: Some("f00".to_string()),
                }]),
            },
            Some("update-key-1"),
        )
        .expect("append");
    assert_eq!(appended.revision, 2);
    assert_eq!(appended.count, 3);
    assert_eq!(appended.capacity, 3);
    let replay_update = alice
        .candidates_update(
            &CandidatesUpdateParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
                expected_revision: Some(1),
                capacity: Some(3),
                ttl_seconds: Some(120),
                name: None,
                mode: Some(CandidateUpdateMode::Append),
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: Some(version_a.clone()),
                    sequence_name: None,
                    frame_key: Some("f00".to_string()),
                }]),
            },
            Some("update-key-1"),
        )
        .expect("replay update");
    assert_eq!(replay_update.revision, 2);
    assert_eq!(replay_update.count, 3);
    let stale = expect_api_error(alice.candidates_update(
        &CandidatesUpdateParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            expected_revision: Some(1),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(stale.details["current"]["revision"], json!(2));
    let replaced = alice
        .candidates_update(
            &CandidatesUpdateParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
                expected_revision: Some(2),
                capacity: Some(2),
                mode: Some(CandidateUpdateMode::Replace),
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_b.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("replace");
    assert_eq!(replaced.revision, 3);
    assert_eq!(replaced.count, 1);
    assert_eq!(replaced.items[0].asset_id, asset_b);
    assert_eq!(replaced.capacity, 2);
    let append_duplicate = expect_api_error(alice.candidates_update(
        &CandidatesUpdateParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            expected_revision: Some(3),
            mode: Some(CandidateUpdateMode::Append),
            items: Some(vec![CandidateRefInput {
                asset_id: asset_b.clone(),
                version_id: None,
                sequence_name: None,
                frame_key: None,
            }]),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(
        append_duplicate.details["reason"],
        json!("duplicate_candidate_item")
    );

    // Per-session limit of 16 active sets.
    for index in 0..15 {
        alice
            .candidates_create(
                &CandidatesCreateParams {
                    name: Some(format!("extra-{index}")),
                    ..Default::default()
                },
                None,
            )
            .expect("create extra");
    }
    assert_eq!(
        alice
            .candidates_list(&CandidatesListParams::default())
            .unwrap()
            .sets
            .len(),
        16
    );
    let limit = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            name: Some("overflow".to_string()),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(limit.code, ErrorCode::Conflict);
    assert_eq!(limit.details["reason"], json!("candidate_set_limit"));

    // Lazy expiry: get/update/preview/delete report candidate_set_expired and clean up.
    let expired_get = alice_set.candidate_set_id.clone();
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE candidate_sets SET expires_epoch = 1 WHERE candidate_set_id = ?1",
            rusqlite::params![expired_get],
        )
        .expect("expire set");
    }
    let error = expect_api_error(alice.candidates_get(&CandidatesGetParams {
        candidate_set_id: expired_get.clone(),
        include_assets: None,
    }));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details["reason"], json!("candidate_set_expired"));
    assert_eq!(
        alice
            .candidates_list(&CandidatesListParams::default())
            .unwrap()
            .sets
            .len(),
        15
    );

    // Delete works and is idempotent by key for a fresh set.
    let temp_set = alice
        .candidates_create(&CandidatesCreateParams::default(), None)
        .expect("create temp");
    let deleted = alice
        .candidates_delete(
            &CandidatesDeleteParams {
                candidate_set_id: temp_set.candidate_set_id.clone(),
            },
            Some("delete-key"),
        )
        .expect("delete");
    assert!(deleted.deleted);
    let replay_delete = alice
        .candidates_delete(
            &CandidatesDeleteParams {
                candidate_set_id: temp_set.candidate_set_id.clone(),
            },
            Some("delete-key"),
        )
        .expect("replay delete");
    assert_eq!(replay_delete.candidate_set_id, temp_set.candidate_set_id);
    let gone = expect_api_error(alice.candidates_get(&CandidatesGetParams {
        candidate_set_id: temp_set.candidate_set_id.clone(),
        include_assets: None,
    }));
    assert_eq!(gone.details["reason"], json!("candidate_set_not_found"));
}

fn assert_candidate_create_validation_errors(
    alice: &mut ApiClient,
    asset_a: &str,
    version_a: &str,
    asset_b: &str,
) {
    let (asset_a, version_a, asset_b) = (
        asset_a.to_string(),
        version_a.to_string(),
        asset_b.to_string(),
    );
    // Validation errors.
    let bad_capacity = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            capacity: Some(0),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(bad_capacity.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_capacity.details["field"], json!("capacity"));
    let bad_ttl = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            ttl_seconds: Some(30),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(bad_ttl.details["field"], json!("ttl_seconds"));
    let long_name = "n".repeat(121);
    let bad_name = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            name: Some(long_name),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(bad_name.details["reason"], json!("too_long"));
    let duplicate = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            items: Some(vec![
                CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                },
                CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: Some(version_a.clone()),
                    sequence_name: None,
                    frame_key: None,
                },
            ]),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(
        duplicate.details["reason"],
        json!("duplicate_candidate_item")
    );
    let unknown_frame = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            items: Some(vec![CandidateRefInput {
                asset_id: asset_a.clone(),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f99".to_string()),
            }]),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(unknown_frame.details["reason"], json!("unknown_frame_key"));
    let over_capacity = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            capacity: Some(1),
            items: Some(vec![
                CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                },
                CandidateRefInput {
                    asset_id: asset_b.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                },
            ]),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(over_capacity.details["reason"], json!("capacity_exceeded"));
}

// ---------------------------------------------------------------------------
// 4. candidate resolution states, preview and update_metadata writeback
// ---------------------------------------------------------------------------

#[test]
fn candidate_update_metadata_respects_session_max_batch_size() {
    let mut ws = Workspace::start();
    let red = solid_png(32, 32, [200, 0, 0, 255]);
    let green = solid_png(32, 32, [0, 200, 0, 255]);
    let (asset_a, _) = ws.import_single("quota-red.png", &red, "Quota Red", &["red"]);
    let (asset_b, _) = ws.import_single("quota-green.png", &green, "Quota Green", &["green"]);
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "quota-writer".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: Some(SessionQuota {
                max_batch_size: Some(1),
                ..Default::default()
            }),
        })
        .expect("issue quota session");
    let mut session =
        ApiClient::connect_data(&ws.runtime, issued.token.clone()).expect("connect data");
    let set = session
        .candidates_create(
            &CandidatesCreateParams {
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: asset_a,
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: asset_b,
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
                ..Default::default()
            },
            None,
        )
        .expect("create set");
    let error = expect_api_error(session.candidates_update_metadata(
        &CandidatesUpdateMetadataParams {
            candidate_set_id: set.candidate_set_id,
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![
                CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("One".to_string()),
                        ..Default::default()
                    },
                },
                CandidateUpdateMetadataItem {
                    index: 1,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Two".to_string()),
                        ..Default::default()
                    },
                },
            ],
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::RateLimited);
    assert_eq!(error.details["limit"], json!("max_batch_size"));
    assert_eq!(error.details["retry_after_ms"], json!(0));
}
