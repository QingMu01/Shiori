use super::support::*;
use super::*;

#[test]
fn tag_promotion_suggestions_review_revert_and_invalidation() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let stub = StubServer::start();
    configure_semantic_provider(&mut admin, &stub);
    let mut human = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Human,
        "human-promo",
        CapabilityTier::MetadataWrite,
    )
    .client;

    let asset = import_static(
        &mut admin,
        &root_id,
        SampleCode::D.relative_path(),
        MetadataFields {
            title: Some("特效素材".to_string()),
            tags: vec!["已有".to_string()],
            ..MetadataFields::default()
        },
    );
    let asset2 = import_static(
        &mut admin,
        &root_id,
        SampleCode::A.relative_path(),
        MetadataFields::default(),
    );

    // Default promotion policy is disabled; enabling requires valid confidence.
    let policy = admin.admin_tag_promotion_get().expect("promotion get");
    assert!(!policy.enabled);
    assert_eq!(policy.min_confidence, 0.8);
    let bad = expect_api_error(admin.admin_tag_promotion_set(
        &TagPromotionSetParams {
            enabled: None,
            min_confidence: Some(1.5),
        },
        None,
    ));
    assert_eq!(bad.code, ErrorCode::InvalidRequest);
    admin
        .admin_tag_promotion_set(
            &TagPromotionSetParams {
                enabled: Some(true),
                min_confidence: Some(0.8),
            },
            Some("promo-policy"),
        )
        .expect("promotion set");

    let batch = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::SemanticAnalysis,
                asset_ids: Some(vec![asset.asset_id.clone(), asset2.asset_id.clone()]),
                asset_class: None,
                collection_id: None,
                retry_failed: None,
            },
            Some("promo-batch"),
        )
        .expect("analysis submit");
    let job = wait_job(&mut admin, &batch.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");

    let promoted = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(
        promoted.metadata.fields.tags,
        vec![
            "已有".to_string(),
            "向上爆发".to_string(),
            "灰白".to_string()
        ]
    );
    assert_eq!(promoted.metadata.revision, 2);
    let source = promoted.metadata.field_sources.get("tags").unwrap();
    assert_eq!(source.kind, FieldSourceKind::System);
    assert_eq!(source.policy.as_deref(), Some("tag_promotion"));
    assert_eq!(
        source.promotion_batch.as_deref(),
        Some(batch.job_id.as_str())
    );
    assert_eq!(
        source.based_on_version_id.as_deref(),
        Some(asset.version_id.as_str())
    );
    assert_eq!(source.review_status, Some(ReviewStatus::Unreviewed));

    let records = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: Some(batch.job_id.clone()),
            asset_id: Some(asset.asset_id.clone()),
        })
        .expect("promotion list");
    assert_eq!(records.promotions.len(), 1);
    let record = &records.promotions[0];
    assert_eq!(record.asset_id, asset.asset_id);
    assert_eq!(record.from_revision, 1);
    assert_eq!(record.to_revision, 2);
    assert_eq!(record.tags, vec!["向上爆发", "灰白"]);
    assert_eq!(record.provider_id, "stub");
    assert!(record.reverted_at.is_none());

    // Suggestions expose the effective semantic suggestion without counting
    // as authoritative fields.
    let with_suggestions = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: Some(true),
        })
        .expect("get suggestions")
        .items
        .remove(0);
    let suggestions = with_suggestions.suggestions.expect("suggestions");
    let semantic = suggestions.semantic.expect("semantic");
    assert_eq!(semantic.summary.as_deref(), Some("stub semantic summary"));
    assert_eq!(semantic.coverage, SuggestionCoverageState::Full);
    assert!(!semantic.frames_seen.is_empty());
    assert_eq!(suggestions.source.unwrap().provider_id, "stub");

    // Review accepts the promoted tag source while keeping policy metadata.
    let reviewed = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset2.asset_id.clone(),
                    expected_metadata_revision: get_asset(&mut admin, &asset2.asset_id)
                        .metadata
                        .revision,
                    fields: vec!["tags".to_string()],
                }],
            },
            None,
        )
        .expect("review promoted tags");
    assert_eq!(reviewed.items[0].status, ReviewItemStatus::Reviewed);

    // Explicit rewrite on asset2 keeps its tags across a version change and
    // only retires the old promotion records.
    let rev_asset2 = get_asset(&mut admin, &asset2.asset_id).metadata.revision;
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset2.asset_id,
                    rev_asset2,
                    MetadataPatch {
                        tags_add: Some(vec!["额外".to_string()]),
                        ..MetadataPatch::default()
                    },
                )],
            },
            None,
        )
        .expect("rewrite tags on asset2");
    let rewritten = get_asset(&mut admin, &asset2.asset_id);
    assert_eq!(
        rewritten.metadata.field_sources["tags"].kind,
        FieldSourceKind::Admin
    );
    assert!(rewritten.metadata.field_sources["tags"].policy.is_none());

    // Replace content on both assets creates new versions; asset1 loses its
    // promoted tags, asset2 keeps its explicitly rewritten tags.
    admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset.asset_id.clone(),
                expected_version: asset.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: SampleCode::D.relative_path().to_string(),
                files: None,
                frame_structure: None,
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace asset1");
    admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset2.asset_id.clone(),
                expected_version: asset2.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: SampleCode::A.relative_path().to_string(),
                files: None,
                frame_structure: None,
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace asset2");
    let invalidated = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(invalidated.metadata.fields.tags, vec!["已有".to_string()]);
    let invalidated_source = &invalidated.metadata.field_sources["tags"];
    assert_eq!(
        invalidated_source.policy.as_deref(),
        Some("tag_promotion_invalidate")
    );
    assert_eq!(
        invalidated_source.review_status,
        Some(ReviewStatus::Accepted)
    );
    let kept = get_asset(&mut admin, &asset2.asset_id);
    assert!(kept.metadata.fields.tags.contains(&"额外".to_string()));
    assert!(kept.metadata.fields.tags.contains(&"向上爆发".to_string()));
    let after_records = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: Some(batch.job_id.clone()),
            asset_id: None,
        })
        .expect("promotion records after replace");
    assert!(
        after_records
            .promotions
            .iter()
            .all(|record| record.reverted_at.is_some())
    );

    // Batch rollback on a fresh promotion.
    let asset3 = import_static(
        &mut admin,
        &root_id,
        SampleCode::B.relative_path(),
        MetadataFields {
            title: Some("回滚素材".to_string()),
            ..MetadataFields::default()
        },
    );
    let batch3 = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::SemanticAnalysis,
                asset_ids: Some(vec![asset3.asset_id.clone()]),
                asset_class: None,
                collection_id: None,
                retry_failed: None,
            },
            Some("promo-batch3"),
        )
        .expect("batch3");
    let job3 = wait_job(&mut admin, &batch3.job_id);
    assert_eq!(job3.status, JobStatus::Succeeded);
    let before_revert = get_asset(&mut admin, &asset3.asset_id);
    assert!(
        before_revert
            .metadata
            .fields
            .tags
            .contains(&"向上爆发".to_string())
    );
    let dry_revert = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: batch3.job_id.clone(),
                dry_run: Some(true),
            },
            None,
        )
        .expect("revert dry");
    assert_eq!(
        dry_revert.items[0].status,
        TagPromotionRevertItemStatus::WouldRevert
    );
    assert_eq!(dry_revert.items[0].removed_tags, vec!["向上爆发", "灰白"]);
    let reverted = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: batch3.job_id.clone(),
                dry_run: None,
            },
            Some("revert-batch3"),
        )
        .expect("revert");
    assert_eq!(
        reverted.items[0].status,
        TagPromotionRevertItemStatus::Reverted
    );
    assert_eq!(reverted.items[0].removed_tags, vec!["向上爆发", "灰白"]);
    let after_revert = get_asset(&mut admin, &asset3.asset_id);
    assert!(after_revert.metadata.fields.tags.is_empty());
    assert_eq!(
        after_revert.metadata.field_sources["tags"].kind,
        FieldSourceKind::Admin
    );
    let unknown_batch = expect_api_error(admin.admin_tag_promotion_revert(
        &TagPromotionRevertParams {
            batch_key: "no-such-batch".to_string(),
            dry_run: None,
        },
        None,
    ));
    assert_eq!(unknown_batch.code, ErrorCode::NotFound);

    proc.stop();
}

// ---------------------------------------------------------------------------
// schema v10 -> v11 migration
// ---------------------------------------------------------------------------

#[test]
fn tag_promotion_multi_batch_ownership_rollback_and_invalidation() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let stub = StubServer::start();
    configure_semantic_provider_version(&mut admin, &stub, "tag-batch-1");
    admin
        .admin_tag_promotion_set(
            &TagPromotionSetParams {
                enabled: Some(true),
                min_confidence: Some(0.8),
            },
            None,
        )
        .expect("promotion set");
    let human = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Human,
        "human-rewrite",
        CapabilityTier::MetadataWrite,
    );
    let mut human = human.client;

    let grid_spec = samples::sample_frame_structure(SampleCode::A);
    let items: Vec<ImportManifestItem> = (0..5)
        .map(|index| ImportManifestItem {
            source: SampleCode::A.relative_path().to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some(format!("批次素材{index}")),
                ..MetadataFields::default()
            }),
            frame_structure: Some(grid_spec.clone()),
            placement: None,
        })
        .collect();
    let imported = import_items(&mut admin, &root_id, items);
    let a = imported[0].asset_id.clone();
    let b = imported[1].asset_id.clone();
    let c = imported[2].asset_id.clone();
    let d = imported[3].asset_id.clone();
    let e = imported[4].asset_id.clone();

    let submit_semantic = |admin: &mut ApiClient, asset_id: &str| -> String {
        let result = admin
            .analysis_batch_submit(
                &AnalysisBatchParams {
                    task_kind: TaskKind::SemanticAnalysis,
                    asset_ids: Some(vec![asset_id.to_string()]),
                    asset_class: None,
                    collection_id: None,
                    retry_failed: None,
                },
                None,
            )
            .expect("semantic submit");
        let job = wait_job(admin, &result.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
        result.job_id
    };

    let mut first_batch = HashMap::new();
    let mut second_batch = HashMap::new();
    for asset_id in [&a, &b, &c, &d, &e] {
        let job_id = submit_semantic(&mut admin, asset_id);
        first_batch.insert(asset_id.clone(), job_id);
    }
    for asset_id in [&a, &b, &c, &d, &e] {
        let asset = get_asset(&mut admin, asset_id);
        assert_eq!(asset.metadata.fields.tags, vec!["灰白".to_string()]);
        let source = asset
            .metadata
            .field_sources
            .get("tags")
            .expect("tags source");
        assert_eq!(source.policy.as_deref(), Some("tag_promotion"));
        assert_eq!(
            source.promotion_batch.as_deref(),
            first_batch.get(asset_id).map(String::as_str)
        );
    }

    // Explicit human rewrite between two batches takes over the existing tag.
    let current_e = get_asset(&mut admin, &e);
    let rewritten = human
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: e.clone(),
                    expected_metadata_revision: current_e.metadata_revision,
                    expected_version: Some(current_e.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        tags_add: Some(vec!["额外".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("explicit rewrite");
    assert!(rewritten.items[0].applied);
    let current_e = get_asset(&mut admin, &e);
    assert_eq!(
        current_e.metadata.fields.tags,
        vec!["灰白".to_string(), "额外".to_string()]
    );
    assert_eq!(
        current_e.metadata.field_sources["tags"].kind,
        FieldSourceKind::Human
    );
    assert!(current_e.metadata.field_sources["tags"].policy.is_none());

    configure_semantic_provider_version(&mut admin, &stub, "tag-batch-2");
    for asset_id in [&a, &b, &d, &e] {
        let job_id = submit_semantic(&mut admin, asset_id);
        second_batch.insert(asset_id.clone(), job_id);
    }
    for asset_id in [&a, &b, &d] {
        let asset = get_asset(&mut admin, asset_id);
        assert_eq!(
            asset.metadata.fields.tags,
            vec!["灰白".to_string(), "向上爆发".to_string()]
        );
        assert_eq!(
            asset.metadata.field_sources["tags"]
                .promotion_batch
                .as_deref(),
            second_batch.get(asset_id).map(String::as_str)
        );
    }
    let rewritten_e = get_asset(&mut admin, &e);
    assert_eq!(
        rewritten_e.metadata.fields.tags,
        vec![
            "灰白".to_string(),
            "额外".to_string(),
            "向上爆发".to_string()
        ]
    );
    assert_eq!(
        rewritten_e.metadata.field_sources["tags"].policy.as_deref(),
        Some("tag_promotion")
    );
    let records_a = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: None,
            asset_id: Some(a.clone()),
        })
        .expect("promotion records");
    assert_eq!(records_a.promotions.len(), 2);
    assert_eq!(records_a.promotions[0].tags, vec!["灰白".to_string()]);
    assert_eq!(records_a.promotions[1].tags, vec!["向上爆发".to_string()]);

    // Version change invalidates every still-owned promoted tag of both
    // batches and retires both records.
    let asset_a = get_asset(&mut admin, &a);
    let mut spec = grid_spec.clone();
    spec.sequences.as_mut().unwrap()[0].fps = Some(24.0);
    admin
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: a.clone(),
                expected_version: asset_a.current_version_id.clone(),
                frame_structure: spec.clone(),
                dry_run: None,
            },
            None,
        )
        .expect("fps update a");
    let invalidated_a = get_asset(&mut admin, &a);
    assert!(invalidated_a.metadata.fields.tags.is_empty());
    assert_eq!(
        invalidated_a.metadata.field_sources["tags"]
            .policy
            .as_deref(),
        Some("tag_promotion_invalidate")
    );
    let records_a = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: None,
            asset_id: Some(a.clone()),
        })
        .expect("records after invalidation");
    assert!(
        records_a
            .promotions
            .iter()
            .all(|record| record.reverted_at.is_some())
    );
    let by_tag = admin
        .assets_search(&SearchParams {
            filters: SearchFilters {
                tags: Some(vec!["灰白".to_string()]),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("tag search");
    assert!(by_tag.items.iter().all(|card| card.asset_id != a));

    // Rollback order 1 then 2 on b removes exactly one batch's tags at a time.
    let revert_b1 = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&b].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("revert b batch 1");
    let item = revert_b1
        .items
        .iter()
        .find(|item| item.asset_id == b)
        .expect("b item");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["灰白".to_string()]);
    assert_eq!(
        get_asset(&mut admin, &b).metadata.fields.tags,
        vec!["向上爆发".to_string()]
    );
    let revert_b2 = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: second_batch[&b].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("revert b batch 2");
    let item = revert_b2
        .items
        .iter()
        .find(|item| item.asset_id == b)
        .expect("b item 2");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["向上爆发".to_string()]);
    assert!(get_asset(&mut admin, &b).metadata.fields.tags.is_empty());

    // Reverse order 2 then 1 on d.
    let revert_d2 = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: second_batch[&d].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("revert d batch 2");
    let item = revert_d2
        .items
        .iter()
        .find(|item| item.asset_id == d)
        .expect("d item 2");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["向上爆发".to_string()]);
    assert_eq!(
        get_asset(&mut admin, &d).metadata.fields.tags,
        vec!["灰白".to_string()]
    );
    let revert_d1 = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&d].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("revert d batch 1");
    let item = revert_d1
        .items
        .iter()
        .find(|item| item.asset_id == d)
        .expect("d item 1");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["灰白".to_string()]);
    assert!(get_asset(&mut admin, &d).metadata.fields.tags.is_empty());

    // Single-batch rollback is idempotent; repeating or using an unknown batch
    // stays well defined.
    let revert_c = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&c].clone(),
                dry_run: None,
            },
            Some("revert-c-single"),
        )
        .expect("revert c");
    let item = revert_c
        .items
        .iter()
        .find(|item| item.asset_id == c)
        .expect("c item");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["灰白".to_string()]);
    assert!(get_asset(&mut admin, &c).metadata.fields.tags.is_empty());
    let replay_c = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&c].clone(),
                dry_run: None,
            },
            Some("revert-c-single"),
        )
        .expect("replay c");
    assert_eq!(replay_c, revert_c);
    let already = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&c].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("already reverted");
    assert_eq!(already.success_count, 0);
    assert!(already.items.is_empty());
    let unknown = expect_api_error(admin.admin_tag_promotion_revert(
        &TagPromotionRevertParams {
            batch_key: "no-such-batch".to_string(),
            dry_run: None,
        },
        None,
    ));
    assert_eq!(unknown.code, ErrorCode::NotFound);

    // e: tags explicitly rewritten before the second batch stay across a
    // version change; only the second batch's still-owned tag is removed.
    let asset_e = get_asset(&mut admin, &e);
    admin
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: e.clone(),
                expected_version: asset_e.current_version_id.clone(),
                frame_structure: spec,
                dry_run: None,
            },
            None,
        )
        .expect("fps update e");
    let invalidated_e = get_asset(&mut admin, &e);
    assert_eq!(
        invalidated_e.metadata.fields.tags,
        vec!["灰白".to_string(), "额外".to_string()]
    );
    let records_e = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: None,
            asset_id: Some(e.clone()),
        })
        .expect("records e");
    assert_eq!(records_e.promotions.len(), 2);
    assert!(
        records_e
            .promotions
            .iter()
            .all(|record| record.reverted_at.is_some())
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// schema v12 -> v13 migration
// ---------------------------------------------------------------------------
