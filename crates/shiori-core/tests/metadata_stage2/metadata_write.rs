use super::support::*;
use super::*;

#[test]
fn metadata_update_fill_missing_protection_tags_relations_and_atomic() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut human = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Human,
        "human-editor",
        CapabilityTier::MetadataWrite,
    )
    .client;
    let mut ai = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-editor",
        CapabilityTier::MetadataWrite,
    )
    .client;

    let asset1 = import_static(
        &mut admin,
        &root_id,
        SampleCode::D.relative_path(),
        MetadataFields {
            title: Some("人工标题".to_string()),
            description: Some("人工描述".to_string()),
            series: Some(" 系列甲 ".to_string()),
            tags: vec!["grey".to_string()],
            ..MetadataFields::default()
        },
    );
    let asset2 = import_static(
        &mut admin,
        &root_id,
        SampleCode::A.relative_path(),
        MetadataFields::default(),
    );

    // Imported tags normalize to their controlled canonical names.
    let imported = get_asset(&mut admin, &asset1.asset_id);
    assert_eq!(imported.metadata.fields.tags, vec!["灰白".to_string()]);
    assert_eq!(
        imported
            .metadata
            .field_sources
            .get("tags")
            .and_then(|source| source.review_status),
        Some(ReviewStatus::Accepted)
    );

    // A human writes the description; revision advances and source is accepted.
    let result = update_patch(
        &mut human,
        &asset1.asset_id,
        1,
        MetadataPatch {
            description: Some("人工描述（改）".to_string()),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(result.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(result.items[0].metadata_revision, Some(2));
    assert_eq!(
        result.items[0].changed_fields,
        vec!["description".to_string()]
    );

    // AI cannot overwrite the human value; the whole item fails.
    let error = update_patch(
        &mut ai,
        &asset1.asset_id,
        2,
        MetadataPatch {
            summary: Some("AI 摘要".to_string()),
            description: Some("AI 覆盖".to_string()),
            ..MetadataPatch::default()
        },
    );
    assert!(!error.items[0].ok);
    let api_error = error.items[0].error.as_ref().expect("error");
    assert_eq!(api_error.code, ErrorCode::Conflict);
    assert_eq!(api_error.details["reason"], "human_value_protected");
    assert_eq!(api_error.details["fields"], json!(["description"]));
    let unchanged = get_asset(&mut admin, &asset1.asset_id);
    assert_eq!(unchanged.metadata.revision, 2);
    assert_eq!(unchanged.metadata.fields.summary, None);

    // fill_missing skips the human value and fills only the missing summary.
    let fill = ai
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset1.asset_id.clone(),
                    expected_metadata_revision: 2,
                    expected_version: None,
                    mode: Some(MetadataUpdateMode::FillMissing),
                    patch: MetadataPatch {
                        summary: Some("AI 摘要".to_string()),
                        description: Some("AI 覆盖".to_string()),
                        tags_add: Some(vec!["gray".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("fill_missing");
    assert_eq!(fill.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(fill.items[0].changed_fields, vec!["summary".to_string()]);
    assert_eq!(
        fill.items[0].skipped_fields,
        vec!["description".to_string(), "tags".to_string()]
    );
    let after_fill = get_asset(&mut admin, &asset1.asset_id);
    assert_eq!(
        after_fill.metadata.fields.summary.as_deref(),
        Some("AI 摘要")
    );
    assert_eq!(
        after_fill.metadata.fields.description.as_deref(),
        Some("人工描述（改）")
    );
    let summary_source = after_fill
        .metadata
        .field_sources
        .get("summary")
        .expect("summary source");
    assert_eq!(summary_source.kind, FieldSourceKind::Ai);
    assert_eq!(summary_source.review_status, Some(ReviewStatus::Unreviewed));

    // Tag normalization, removal and conflicts.
    let tags = update_patch(
        &mut admin,
        &asset2.asset_id,
        1,
        MetadataPatch {
            tags_add: Some(vec![" gray ".to_string(), " 新标签 ".to_string()]),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(tags.items[0].status, UpdateMetadataItemStatus::Updated);
    let fields = &get_asset(&mut admin, &asset2.asset_id).metadata.fields;
    assert_eq!(fields.tags, vec!["灰白".to_string(), "新标签".to_string()]);
    let conflict = update_patch(
        &mut admin,
        &asset2.asset_id,
        2,
        MetadataPatch {
            tags_add: Some(vec!["gray".to_string()]),
            tags_remove: Some(vec!["grey".to_string()]),
            ..MetadataPatch::default()
        },
    );
    assert!(!conflict.items[0].ok);
    let tag_error = conflict.items[0].error.as_ref().expect("tag conflict");
    assert_eq!(tag_error.code, ErrorCode::InvalidRequest);
    assert_eq!(tag_error.details["reason"], "tag_conflict");

    // Relations: add, ordering, self/kind/target errors and remove.
    let relations = update_patch(
        &mut admin,
        &asset2.asset_id,
        2,
        MetadataPatch {
            relations_add: Some(vec![
                RelationRef {
                    kind: RelationKind::VariantOf,
                    asset_id: asset1.asset_id.clone(),
                },
                RelationRef {
                    kind: RelationKind::References,
                    asset_id: asset1.asset_id.clone(),
                },
            ]),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(relations.items[0].status, UpdateMetadataItemStatus::Updated);
    let with_relations = get_asset(&mut admin, &asset2.asset_id);
    assert_eq!(
        with_relations.metadata.fields.relations,
        vec![
            RelationRef {
                kind: RelationKind::References,
                asset_id: asset1.asset_id.clone()
            },
            RelationRef {
                kind: RelationKind::VariantOf,
                asset_id: asset1.asset_id.clone()
            }
        ]
    );
    let removed = update_patch(
        &mut admin,
        &asset2.asset_id,
        3,
        MetadataPatch {
            relations_remove: Some(vec![RelationRef {
                kind: RelationKind::References,
                asset_id: asset1.asset_id.clone(),
            }]),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(removed.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(
        get_asset(&mut admin, &asset2.asset_id)
            .metadata
            .fields
            .relations,
        vec![RelationRef {
            kind: RelationKind::VariantOf,
            asset_id: asset1.asset_id.clone()
        }]
    );

    let errors = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![
                    update_item(
                        &asset2.asset_id,
                        4,
                        MetadataPatch {
                            relations_add: Some(vec![RelationRef {
                                kind: RelationKind::DerivedFrom,
                                asset_id: asset1.asset_id.clone(),
                            }]),
                            ..MetadataPatch::default()
                        },
                    ),
                    update_item(
                        &asset2.asset_id,
                        4,
                        MetadataPatch {
                            relations_add: Some(vec![RelationRef {
                                kind: RelationKind::VariantOf,
                                asset_id: asset2.asset_id.clone(),
                            }]),
                            ..MetadataPatch::default()
                        },
                    ),
                    update_item(
                        &asset2.asset_id,
                        4,
                        MetadataPatch {
                            relations_add: Some(vec![RelationRef {
                                kind: RelationKind::References,
                                asset_id: "018f4c2a-0000-7000-8000-000000000099".to_string(),
                            }]),
                            ..MetadataPatch::default()
                        },
                    ),
                ],
            },
            None,
        )
        .expect("relation errors");
    assert_eq!(
        errors.items[0].error.as_ref().unwrap().details["reason"],
        "invalid_relation_kind"
    );
    assert_eq!(
        errors.items[1].error.as_ref().unwrap().details["reason"],
        "self_relation"
    );
    assert_eq!(
        errors.items[2].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        errors.items[2].error.as_ref().unwrap().details["target_asset_id"],
        "018f4c2a-0000-7000-8000-000000000099"
    );

    // Unknown and read-only patch fields are per-item errors; common misuse
    // points at the supported delta keys or commands.
    for (patch, expected_field, hint) in [
        (
            json!({ "collections": [] }),
            "collections",
            "collections.update",
        ),
        (json!({ "tags": ["甲"] }), "tags", "tags_add"),
        (json!({ "relations": [] }), "relations", "relations_add"),
    ] {
        let raw = admin
            .call_value(
                "assets.update_metadata",
                json!({
                    "items": [{
                        "asset_id": asset2.asset_id,
                        "expected_metadata_revision": 4,
                        "patch": patch
                    }]
                }),
                None,
            )
            .expect("invalid patch field");
        assert_eq!(raw["items"][0]["ok"], false);
        assert_eq!(raw["items"][0]["error"]["details"]["field"], expected_field);
        assert_eq!(
            raw["items"][0]["error"]["details"]["reason"],
            "field_not_writable"
        );
        let message = raw["items"][0]["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(hint),
            "message for {expected_field} should mention {hint}: {message}"
        );
    }

    // Field policy: restrict notes to human sessions and enforce it.
    let policy = admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("field policy set");
    assert_eq!(policy.mode, FieldPolicyMode::Restricted);
    let denied = update_patch(
        &mut ai,
        &asset2.asset_id,
        4,
        MetadataPatch {
            notes: Some("AI 备注".to_string()),
            ..MetadataPatch::default()
        },
    );
    assert!(!denied.items[0].ok);
    let denied_error = denied.items[0].error.as_ref().unwrap();
    assert_eq!(denied_error.code, ErrorCode::OutOfScope);
    assert_eq!(denied_error.details["reason"], "field_restricted");
    assert_eq!(denied_error.details["allowed_kinds"], json!(["human"]));
    let allowed = update_patch(
        &mut human,
        &asset2.asset_id,
        4,
        MetadataPatch {
            notes: Some("人工备注".to_string()),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(allowed.items[0].status, UpdateMetadataItemStatus::Updated);

    // Atomic batch: one stale item aborts the whole batch.
    let before = get_asset(&mut admin, &asset2.asset_id).metadata.revision;
    let abort = expect_api_error(admin.assets_update_metadata(
        &UpdateMetadataParams {
            approval_id: None,
            dry_run: None,
            atomic: Some(true),
            items: vec![
                update_item(
                    &asset1.asset_id,
                    3,
                    MetadataPatch {
                        title: Some("不应写入".to_string()),
                        ..MetadataPatch::default()
                    },
                ),
                update_item(
                    &asset2.asset_id,
                    1,
                    MetadataPatch {
                        title: Some("版本过期".to_string()),
                        ..MetadataPatch::default()
                    },
                ),
            ],
        },
        Some("atomic-fail"),
    ));
    assert_eq!(abort.code, ErrorCode::Conflict);
    assert_eq!(abort.details["reason"], "atomic_batch_aborted");
    assert_eq!(abort.details["failures"][0]["item_index"], 1);
    assert_eq!(get_asset(&mut admin, &asset1.asset_id).metadata.revision, 3);
    assert_eq!(
        get_asset(&mut admin, &asset2.asset_id).metadata.revision,
        before
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// revert and review metadata
// ---------------------------------------------------------------------------
