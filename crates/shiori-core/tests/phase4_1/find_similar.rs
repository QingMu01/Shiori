use super::support::*;
use super::*;

#[test]
fn find_similar_visual_search_and_no_index_errors() {
    let mut ws = Workspace::start();
    let server = StubServer::start();
    let red = solid_png(64, 64, [255, 0, 0, 255]);
    let similar = solid_png(64, 64, [250, 5, 5, 255]);
    let partial = partial_png(64, 64, [255, 0, 0, 255], 32);
    let blue = solid_png(32, 32, [0, 0, 255, 255]);
    let near_a = solid_png(64, 64, [250, 0, 0, 255]);
    let near_b = solid_png(64, 64, [249, 0, 0, 255]);
    let near_meta = Some(MetadataFields {
        title: Some("near pair".to_string()),
        tags: vec!["near".to_string()],
        ..MetadataFields::default()
    });
    let (ref_id, ref_version) = ws.import_single("ref.png", &red, "Reference", &["red"]);
    let (similar_id, _) = ws.import_single("similar.png", &similar, "Similar red", &["red"]);
    let (partial_id, _) = ws.import_single("partial.png", &partial, "Partial red", &["red"]);
    let (blue_id, blue_version) = ws.import_single("blue.png", &blue, "Blue", &["blue"]);
    // An identical source copy (same bytes as the reference).
    let copy_path = ws.samples_root.join("copy/ref_copy.png");
    fs::create_dir_all(copy_path.parent().unwrap()).unwrap();
    fs::write(&copy_path, &red).unwrap();
    let (copy_id, _) = {
        let items = ws.import_items(vec![ImportManifestItem {
            source: "copy/ref_copy.png".to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some("Same source copy".to_string()),
                tags: vec!["red".to_string()],
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: Some(single_spec()),
        }]);
        let item = items.into_iter().next().unwrap();
        (item.asset_id.unwrap(), item.version_id.unwrap())
    };
    // Near-duplicate pair with identical metadata and different blobs.
    let near_a_path = ws.samples_root.join("near/near_a.png");
    let near_b_path = ws.samples_root.join("near/near_b.png");
    fs::create_dir_all(near_a_path.parent().unwrap()).unwrap();
    fs::write(&near_a_path, &near_a).unwrap();
    fs::write(&near_b_path, &near_b).unwrap();
    let near_items = ws.import_items(vec![
        ImportManifestItem {
            source: "near/near_a.png".to_string(),
            files: None,
            metadata: near_meta.clone(),
            placement: None,
            frame_structure: Some(single_spec()),
        },
        ImportManifestItem {
            source: "near/near_b.png".to_string(),
            files: None,
            metadata: near_meta,
            placement: None,
            frame_structure: Some(single_spec()),
        },
    ]);
    let near_ids: Vec<String> = near_items
        .into_iter()
        .map(|item| item.asset_id.unwrap())
        .collect();
    let (atlas_id, _) = ws.import_sample(SampleCode::A);

    // Before any provider is configured the query fails with a stable conflict.
    let no_provider = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(ref_id.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(no_provider.code, ErrorCode::Conflict);
    assert_eq!(
        no_provider.details["reason"],
        json!("visual_provider_unavailable")
    );
    assert!(no_provider.details.contains_key("hint"));

    configure_visual_provider(&mut ws, &server, 2);
    // Provider configured but no vectors indexed yet.
    let no_index = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(ref_id.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(no_index.code, ErrorCode::Conflict);
    assert_eq!(no_index.details["reason"], json!("visual_index_missing"));

    let analyze_ids = vec![
        ref_id.clone(),
        similar_id.clone(),
        partial_id.clone(),
        blue_id.clone(),
        copy_id.clone(),
        near_ids[0].clone(),
        near_ids[1].clone(),
        atlas_id.clone(),
    ];
    let job = analyze_visual(&mut ws, &analyze_ids);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let calls_after_batch = server.calls_with_task("visual_embedding");
    assert!(calls_after_batch >= 8);

    let reference = FindSimilarReference {
        asset_id: Some(ref_id.clone()),
        version_id: None,
        sequence_name: None,
        frame_key: None,
        candidate_set_id: None,
        index: None,
        track_id: None,
        time_ms: None,
    };
    let result = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("find similar");
    // Read-only: no provider calls were made during the query.
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        calls_after_batch
    );
    assert_eq!(result.reference.asset_id, ref_id);
    assert_eq!(result.reference.version_id, ref_version);
    assert_eq!(result.reference.frames, vec!["f00".to_string()]);
    assert!(
        result
            .retrieval
            .modes_used
            .contains(&RetrievalMode::VisualVector)
    );
    assert!(result.retrieval.coverage.visual_vector_indexed >= 8);
    let ids: HashSet<String> = result
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert!(!ids.contains(&ref_id));
    assert!(
        !ids.contains(&copy_id),
        "identical source excluded by default"
    );
    assert!(ids.contains(&similar_id));
    assert!(ids.contains(&partial_id));
    assert!(ids.contains(&blue_id));
    // Near-duplicate pair collapsed into one card carrying the merge reason.
    let near_cards: Vec<&SearchCard> = result
        .items
        .iter()
        .filter(|card| near_ids.contains(&card.asset_id))
        .collect();
    assert_eq!(near_cards.len(), 1, "near duplicates must collapse");
    assert!(near_cards[0].reasons.iter().any(|reason| {
        reason.kind == HitReasonKind::Derived
            && reason.field == "near_duplicates"
            && reason.detail.contains("merged 1")
    }));
    // Deterministic ordering: similarity descending, asset_id ascending on ties.
    for pair in result.items.windows(2) {
        let left = pair[0].similar_reference.as_ref().unwrap();
        let right = pair[1].similar_reference.as_ref().unwrap();
        assert!(
            left.similarity > right.similarity
                || (left.similarity == right.similarity && pair[0].asset_id <= pair[1].asset_id),
            "ordering violated: {:?} vs {:?}",
            (left.similarity, &pair[0].asset_id),
            (right.similarity, &pair[1].asset_id)
        );
    }
    let blue_card = result
        .items
        .iter()
        .find(|card| card.asset_id == blue_id)
        .unwrap();
    let partial_card = result
        .items
        .iter()
        .find(|card| card.asset_id == partial_id)
        .unwrap();
    let similar_card = result
        .items
        .iter()
        .find(|card| card.asset_id == similar_id)
        .unwrap();
    assert!(
        similar_card.similar_reference.as_ref().unwrap().similarity
            >= partial_card.similar_reference.as_ref().unwrap().similarity
    );
    assert!(
        partial_card.similar_reference.as_ref().unwrap().similarity
            > blue_card.similar_reference.as_ref().unwrap().similarity
    );
    for card in &result.items {
        let reason = &card.reasons[0];
        assert_eq!(reason.kind, HitReasonKind::Similar);
        let matched = card.similar_reference.as_ref().unwrap();
        assert_eq!(matched.reference_asset_id, ref_id);
        assert_eq!(matched.reference_version_id, ref_version);
        assert_eq!(matched.reference_frame_key.as_deref(), Some("f00"));
        assert!(reason.detail.contains(&ref_id));
        assert!(reason.detail.contains(&ref_version));
    }

    assert_find_similar_variants(
        &mut ws,
        &reference,
        &ref_id,
        &blue_id,
        &blue_version,
        &copy_id,
        &atlas_id,
    );

    // Candidate set reference carries state/hints and still uses the captured version.
    let (_, _, mut session) = ws.issue_session("similar-user", CapabilityTier::ReadOnly);
    let set = session
        .candidates_create(
            &CandidatesCreateParams {
                items: Some(vec![CandidateRefInput {
                    asset_id: ref_id.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("candidate set");
    let from_candidate = session
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: None,
                version_id: None,
                sequence_name: None,
                frame_key: None,
                candidate_set_id: Some(set.candidate_set_id.clone()),
                index: Some(0),
                track_id: None,
                time_ms: None,
            },
            granularity: None,
            limit: Some(5),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("candidate similar");
    assert_eq!(from_candidate.reference.asset_id, ref_id);
    assert_eq!(from_candidate.reference.version_id, ref_version);
    assert_eq!(
        from_candidate.reference.candidate_set_id.as_deref(),
        Some(set.candidate_set_id.as_str())
    );
    assert_eq!(from_candidate.reference.candidate_index, Some(0));
    assert_eq!(
        from_candidate.reference.candidate_state,
        Some(CandidateItemState::Valid)
    );
    assert!(!from_candidate.items.is_empty());
    // Another session cannot use the candidate set as reference.
    let (_, _, mut other) = ws.issue_session("other-user", CapabilityTier::ReadOnly);
    let cross = expect_api_error(other.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some(set.candidate_set_id.clone()),
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(cross.code, ErrorCode::NotFound);

    // After replacing the reference asset content, the candidate reference reports version_changed
    // while the query still uses the captured version's vector space.
    let root_id = ws.add_import_root();
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: ref_id.clone(),
                expected_version: ref_version.clone(),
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
        .expect("replace reference content");
    let changed_ref = session
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: None,
                version_id: None,
                sequence_name: None,
                frame_key: None,
                candidate_set_id: Some(set.candidate_set_id),
                index: Some(0),
                track_id: None,
                time_ms: None,
            },
            granularity: None,
            limit: Some(5),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("changed candidate reference");
    assert_eq!(changed_ref.reference.version_id, ref_version);
    assert_eq!(
        changed_ref.reference.candidate_state,
        Some(CandidateItemState::VersionChanged)
    );
    assert_eq!(
        changed_ref.reference.state_reason.as_deref(),
        Some("version_changed")
    );
    assert!(changed_ref.reference.hint.is_some());
    assert!(!changed_ref.items.is_empty());
    // Invalid reference shape is rejected.
    let bad_reference = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(ref_id),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some("x".to_string()),
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(bad_reference.details["reason"], json!("invalid_reference"));
}

#[allow(clippy::too_many_arguments)]
fn assert_find_similar_variants(
    ws: &mut Workspace,
    reference: &FindSimilarReference,
    ref_id: &str,
    blue_id: &str,
    blue_version: &str,
    copy_id: &str,
    atlas_id: &str,
) {
    let (ref_id, blue_id, blue_version, copy_id, atlas_id) = (
        ref_id.to_string(),
        blue_id.to_string(),
        blue_version.to_string(),
        copy_id.to_string(),
        atlas_id.to_string(),
    );
    // exclude_same_asset=false includes the reference asset.
    let with_self = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: None,
            cursor: None,
        })
        .expect("with self");
    assert!(with_self.items.iter().any(|card| card.asset_id == ref_id));
    let self_card = with_self
        .items
        .iter()
        .find(|card| card.asset_id == ref_id)
        .unwrap();
    assert!((self_card.similar_reference.as_ref().unwrap().similarity - 1.0).abs() < 1e-6);

    // include_identical_sources=true includes the identical source copy.
    let with_identical = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: Some(true),
            cursor: None,
        })
        .expect("with identical");
    assert!(
        with_identical
            .items
            .iter()
            .any(|card| card.asset_id == copy_id)
    );

    // Filters apply before Top-K.
    let filtered = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: Some(SearchFilters {
                tags: Some(vec!["red".to_string()]),
                ..Default::default()
            }),
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("filtered");
    assert!(!filtered.items.iter().any(|card| card.asset_id == blue_id));
    let width_filtered = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: Some(SearchFilters {
                width: Some(32),
                ..Default::default()
            }),
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("width filtered");
    assert_eq!(width_filtered.items.len(), 1);
    assert_eq!(width_filtered.items[0].asset_id, blue_id);
    assert_eq!(width_filtered.items[0].version_id, blue_version);

    // Frame granularity, with reference frame selection.
    let frame_result = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(atlas_id.clone()),
                version_id: None,
                sequence_name: Some("default".to_string()),
                frame_key: Some("f02".to_string()),
                candidate_set_id: None,
                index: None,
                track_id: None,
                time_ms: None,
            },
            granularity: Some(FindSimilarGranularity::Frame),
            limit: Some(10),
            filters: None,
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: None,
            cursor: None,
        })
        .expect("frame similar");
    assert_eq!(frame_result.reference.frame_key.as_deref(), Some("f02"));
    assert_eq!(frame_result.reference.frames, vec!["f02".to_string()]);
    assert_eq!(frame_result.reference.sequence.as_deref(), Some("default"));
    assert!(!frame_result.items.is_empty());
    for (index, card) in frame_result.items.iter().enumerate() {
        assert_eq!(card.result_level, Some(SearchResultLevel::Frame));
        assert!(card.frame_key.is_some());
        let matched = card.similar_reference.as_ref().unwrap();
        assert_eq!(matched.reference_frame_key.as_deref(), Some("f02"));
        if index > 0 {
            let prev = frame_result.items[index - 1]
                .similar_reference
                .as_ref()
                .unwrap();
            let current = matched;
            assert!(
                prev.similarity > current.similarity
                    || (prev.similarity == current.similarity
                        && frame_result.items[index - 1].asset_id <= card.asset_id)
            );
        }
    }
    // The reference frame itself should be a top hit when same asset is allowed.
    assert!(
        frame_result
            .items
            .iter()
            .any(|card| { card.asset_id == atlas_id && card.frame_key.as_deref() == Some("f02") })
    );

    // Inline numbered preview on similar cards.
    let previewed = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(1),
            filters: None,
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: Some(PreviewBackground::Dark),
                inline: Some(true),
                columns: Some(2),
                max_size: None,
            }),
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("previewed similar");
    assert_eq!(previewed.items.len(), 1);
    assert!(previewed.items[0].preview_ref.is_some());
    let inline = previewed.items[0]
        .inline_preview
        .as_ref()
        .expect("inline preview");
    assert_eq!(inline.preview.asset_id, previewed.items[0].asset_id);
    assert_eq!(inline.preview.version_id, previewed.items[0].version_id);
    assert_eq!(inline.preview.background, PreviewBackground::Dark);
    assert_eq!(inline.preview.frames[0].label, 1);

    // Cursor pagination and tamper rejection.
    let page1 = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(1),
            filters: None,
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: None,
            cursor: None,
        })
        .expect("page1");
    assert!(page1.has_more);
    let cursor = page1.next_cursor.clone().expect("cursor");
    let page2 = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(1),
            filters: None,
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: None,
            cursor: Some(cursor.clone()),
        })
        .expect("page2");
    assert_ne!(page1.items[0].asset_id, page2.items[0].asset_id);
    let tampered = format!("{}x", cursor.trim_end_matches('='));
    let invalid_cursor = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: reference.clone(),
        granularity: None,
        limit: Some(1),
        filters: None,
        preview: None,
        exclude_same_asset: Some(false),
        include_identical_sources: None,
        cursor: Some(tampered),
    }));
    assert_eq!(invalid_cursor.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_cursor.details["reason"], json!("invalid_cursor"));
    let mismatched = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: reference.clone(),
        granularity: None,
        limit: Some(2),
        filters: None,
        preview: None,
        exclude_same_asset: Some(false),
        include_identical_sources: None,
        cursor: Some(cursor.clone()),
    }));
    assert_eq!(mismatched.details["reason"], json!("invalid_cursor"));
}

// ---------------------------------------------------------------------------
// 6. jobs.cancel & job_history
// ---------------------------------------------------------------------------

#[test]
fn find_similar_reference_shape_errors_are_uniform() {
    let mut ws = Workspace::start();
    let cases = [
        FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: Some(String::new()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some("set".to_string()),
            index: None,
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some(String::new()),
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: Some("asset".to_string()),
            version_id: Some(String::new()),
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: Some("asset".to_string()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some("set".to_string()),
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
    ];
    for reference in cases {
        let error = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: None,
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{reference:?}");
        assert_eq!(error.details["field"], json!("reference"), "{reference:?}");
        assert_eq!(
            error.details["reason"],
            json!("invalid_reference"),
            "{reference:?}"
        );
    }
}
