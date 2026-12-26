use super::support::*;
use super::*;

#[test]
fn metadata_revert_and_review_lifecycle() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut ai = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-review",
        CapabilityTier::MetadataWrite,
    )
    .client;
    let mut human = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Human,
        "human-review",
        CapabilityTier::MetadataWrite,
    )
    .client;
    let asset = import_static(
        &mut admin,
        &root_id,
        SampleCode::D.relative_path(),
        MetadataFields {
            title: Some("原题".to_string()),
            summary: Some("原摘要".to_string()),
            tags: vec!["初始".to_string()],
            ..MetadataFields::default()
        },
    );

    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset.asset_id,
                    1,
                    MetadataPatch {
                        title: Some("第二版".to_string()),
                        ..MetadataPatch::default()
                    },
                )],
            },
            None,
        )
        .expect("rev2");
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset.asset_id,
                    2,
                    MetadataPatch {
                        title: Some("第三版".to_string()),
                        tags_add: Some(vec!["第二标签".to_string()]),
                        ..MetadataPatch::default()
                    },
                )],
            },
            None,
        )
        .expect("rev3");

    let dry = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 3,
                    to_revision: 1,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            None,
        )
        .expect("revert dry run");
    assert_eq!(dry.items[0].status, UpdateMetadataItemStatus::WouldUpdate);
    assert!(!dry.items[0].applied);
    assert_eq!(dry.items[0].changed_fields, vec!["title".to_string()]);
    assert_eq!(get_asset(&mut admin, &asset.asset_id).metadata.revision, 3);

    let reverted = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 3,
                    to_revision: 1,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            Some("revert-key"),
        )
        .expect("revert");
    assert_eq!(reverted.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(reverted.items[0].metadata_revision, Some(4));
    assert_eq!(reverted.items[0].changed_fields, vec!["title".to_string()]);
    let view = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(view.metadata.fields.title.as_deref(), Some("原题"));
    assert_eq!(view.metadata.fields.summary.as_deref(), Some("原摘要"));
    assert_eq!(
        view.metadata.fields.tags,
        vec!["初始".to_string(), "第二标签".to_string()]
    );
    assert_eq!(
        view.metadata.history.last().unwrap().changes[0].after,
        json!("原题")
    );
    let replay = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 3,
                    to_revision: 1,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            Some("revert-key"),
        )
        .expect("revert replay");
    assert_eq!(replay.items[0].metadata_revision, Some(4));
    assert_eq!(get_asset(&mut admin, &asset.asset_id).metadata.revision, 4);

    let invalid_to = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 4,
                    to_revision: 4,
                    fields: None,
                }],
            },
            None,
        )
        .expect("invalid to_revision");
    assert!(!invalid_to.items[0].ok);
    assert_eq!(
        invalid_to.items[0].error.as_ref().unwrap().details["reason"],
        "invalid_to_revision"
    );
    let invalid_field = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 4,
                    to_revision: 1,
                    fields: Some(vec!["collections".to_string()]),
                }],
            },
            None,
        )
        .expect("invalid field");
    assert_eq!(
        invalid_field.items[0].error.as_ref().unwrap().details["reason"],
        "unknown_field"
    );

    // AI-written fields start unreviewed; AI cannot review, a human can.
    let ai_write = ai
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset.asset_id,
                    4,
                    MetadataPatch {
                        description: Some("AI 描述".to_string()),
                        category: Some("AI 分类".to_string()),
                        ..MetadataPatch::default()
                    },
                )],
            },
            None,
        )
        .expect("ai write");
    assert_eq!(ai_write.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(ai_write.items[0].metadata_revision, Some(5));
    let ai_review = ai
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["description".to_string()],
                }],
            },
            None,
        )
        .expect("ai review");
    let ai_error = ai_review.items[0].error.as_ref().unwrap();
    assert_eq!(ai_error.code, ErrorCode::OutOfScope);
    assert_eq!(ai_error.details["reason"], "review_requires_human");

    let review_dry = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: Some(true),
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["category".to_string(), "description".to_string()],
                }],
            },
            None,
        )
        .expect("review dry run");
    assert_eq!(review_dry.items[0].status, ReviewItemStatus::WouldReview);
    assert_eq!(
        review_dry.items[0].fields,
        vec!["description".to_string(), "category".to_string()]
    );
    assert_eq!(review_dry.items[0].metadata_revision, Some(5));

    let review = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["description".to_string(), "category".to_string()],
                }],
            },
            Some("review-key"),
        )
        .expect("review");
    assert_eq!(review.items[0].status, ReviewItemStatus::Reviewed);
    assert!(review.items[0].applied);
    assert_eq!(
        review.items[0].fields,
        vec!["description".to_string(), "category".to_string()]
    );
    assert_eq!(review.items[0].metadata_revision, Some(5));
    let view = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(view.metadata.revision, 5);
    let source = view.metadata.field_sources.get("description").unwrap();
    assert_eq!(source.review_status, Some(ReviewStatus::Accepted));
    assert_eq!(source.reviewer_id.as_deref(), Some("human-review"));
    assert!(source.reviewed_at.is_some());
    assert_eq!(source.kind, FieldSourceKind::Ai);

    let again = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["description".to_string(), "category".to_string()],
                }],
            },
            Some("review-key"),
        )
        .expect("review replay");
    assert_eq!(again.items[0].status, ReviewItemStatus::Reviewed);
    assert_eq!(again.items[0].metadata_revision, Some(5));

    let again_new_key = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["description".to_string()],
                }],
            },
            None,
        )
        .expect("review unchanged");
    assert_eq!(again_new_key.items[0].status, ReviewItemStatus::Unchanged);
    assert!(again_new_key.items[0].fields.is_empty());

    let missing_field = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["notes".to_string()],
                }],
            },
            None,
        )
        .expect("review missing field");
    assert!(!missing_field.items[0].ok);
    assert_eq!(
        missing_field.items[0].error.as_ref().unwrap().details["reason"],
        "field_missing"
    );

    let request_error = expect_api_error(human.assets_review_metadata(
        &ReviewMetadataParams {
            dry_run: None,
            atomic: None,
            items: vec![ReviewMetadataItem {
                asset_id: asset.asset_id.clone(),
                expected_metadata_revision: 5,
                fields: vec!["tags_add".to_string()],
            }],
        },
        None,
    ));
    assert_eq!(request_error.code, ErrorCode::InvalidRequest);
    assert_eq!(request_error.details["field"], "fields");

    // Human value protection and field policy also guard reverts.
    let protected = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    to_revision: 2,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            None,
        )
        .expect("revert title");
    assert_eq!(protected.items[0].status, UpdateMetadataItemStatus::Updated);
    // AI reverting a human/admin-written value is protected.
    let protected_ai = ai
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 6,
                    to_revision: 3,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            None,
        )
        .expect("ai revert");
    assert!(!protected_ai.items[0].ok);
    assert_eq!(
        protected_ai.items[0].error.as_ref().unwrap().details["reason"],
        "human_value_protected"
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// collections, keyset pagination, facets and coverage scopes
// ---------------------------------------------------------------------------
