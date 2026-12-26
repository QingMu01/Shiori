use super::support::*;
use super::*;

fn create_and_manage_collection_membership(
    ai: &mut ApiClient,
    admin: &mut ApiClient,
    ids: &[String],
) -> String {
    // Dry-run create does not persist or return IDs.
    let dry_create = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: Some(true),
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: " 特效 ".to_string(),
                    description: Some("测试集合".to_string()),
                }],
            },
            None,
        )
        .expect("dry create");
    assert_eq!(
        dry_create.operations[0].status,
        CollectionOperationStatus::WouldApply
    );
    assert!(dry_create.operations[0].collection_id.is_none());
    assert!(dry_create.operations[0].revision.is_none());
    assert!(
        admin
            .collections_list(&CollectionsListParams::default())
            .unwrap()
            .collections
            .is_empty()
    );

    let created = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: " 特效 ".to_string(),
                        description: Some("测试集合".to_string()),
                    },
                    CollectionOperation::Create {
                        name: "特效".to_string(),
                        description: None,
                    },
                ],
            },
            Some("create-collection"),
        )
        .expect("create collection");
    assert_eq!(
        created.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(created.operations[0].revision, Some(1));
    let collection_id = created.operations[0]
        .collection_id
        .clone()
        .expect("collection id");
    assert!(!created.operations[1].ok);
    assert_eq!(
        created.operations[1].error.as_ref().unwrap().details["reason"],
        "collection_name_exists"
    );

    let replay = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: " 特效 ".to_string(),
                        description: Some("测试集合".to_string()),
                    },
                    CollectionOperation::Create {
                        name: "特效".to_string(),
                        description: None,
                    },
                ],
            },
            Some("create-collection"),
        )
        .expect("create replay");
    assert_eq!(
        replay.operations[0].collection_id,
        Some(collection_id.to_string())
    );

    // Add members with dedupe: each changed asset gets a metadata revision.
    let added = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.to_string(),
                    asset_ids: vec![ids[0].clone(), ids[1].clone(), ids[0].clone()],
                }],
            },
            Some("add-members"),
        )
        .expect("add members");
    assert_eq!(
        added.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(
        added.operations[0].added,
        vec![ids[0].clone(), ids[1].clone()]
    );
    assert_eq!(added.operations[0].revision, Some(2));
    let listed = admin
        .collections_list(&CollectionsListParams {
            collection_ids: Some(vec![collection_id.to_string(), "unknown".to_string()]),
        })
        .expect("list")
        .collections;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].member_count, 2);
    assert_eq!(listed[0].revision, 2);
    let asset0 = get_asset(admin, &ids[0]);
    assert_eq!(asset0.metadata.revision, 2);
    assert_eq!(
        asset0.metadata.fields.collections,
        vec![collection_id.to_string()]
    );
    assert_eq!(
        asset0.metadata.history.last().unwrap().changes[0].field,
        "collections"
    );
    assert_eq!(
        asset0.metadata.field_sources["collections"].kind,
        FieldSourceKind::Ai
    );
    assert_eq!(
        asset0.metadata.field_sources["collections"].review_status,
        Some(ReviewStatus::Accepted)
    );

    // Adding existing members again is unchanged and does not bump revisions.
    let unchanged = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.to_string(),
                    asset_ids: vec![ids[0].clone()],
                }],
            },
            None,
        )
        .expect("unchanged add");
    assert_eq!(
        unchanged.operations[0].status,
        CollectionOperationStatus::Unchanged
    );
    assert_eq!(unchanged.operations[0].revision, Some(2));
    assert_eq!(get_asset(admin, &ids[0]).metadata.revision, 2);

    // Dry-run remove reports would_apply without changing state.
    let dry_remove = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: Some(true),
                atomic: None,
                operations: vec![CollectionOperation::RemoveMembers {
                    collection_id: collection_id.to_string(),
                    asset_ids: vec![ids[1].clone()],
                }],
            },
            None,
        )
        .expect("dry remove");
    assert_eq!(
        dry_remove.operations[0].status,
        CollectionOperationStatus::WouldApply
    );
    assert_eq!(dry_remove.operations[0].removed, vec![ids[1].clone()]);
    assert_eq!(get_asset(admin, &ids[1]).metadata.revision, 2);

    // Trashed asset semantics: cannot be added, can be removed, not counted.
    admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: ids[1].clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let add_trashed = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.to_string(),
                    asset_ids: vec![ids[1].clone()],
                }],
            },
            None,
        )
        .expect("add existing trashed member");
    assert!(!add_trashed.operations[0].ok);
    assert_eq!(
        add_trashed.operations[0].error.as_ref().unwrap().details["reason"],
        "asset_not_active"
    );
    let listed = admin
        .collections_list(&CollectionsListParams::default())
        .unwrap()
        .collections;
    assert_eq!(listed[0].member_count, 1);
    let removed = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::RemoveMembers {
                    collection_id: collection_id.to_string(),
                    asset_ids: vec![ids[1].clone()],
                }],
            },
            None,
        )
        .expect("remove trashed");
    assert_eq!(
        removed.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(removed.operations[0].removed, vec![ids[1].clone()]);
    let removed_asset = get_asset(admin, &ids[1]);
    assert!(removed_asset.metadata.fields.collections.is_empty());
    let add_trashed_new = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.to_string(),
                    asset_ids: vec![ids[1].clone()],
                }],
            },
            None,
        )
        .expect("add trashed");
    assert!(!add_trashed_new.operations[0].ok);
    assert_eq!(
        add_trashed_new.operations[0]
            .error
            .as_ref()
            .unwrap()
            .details["reason"],
        "asset_not_active"
    );

    // Rename and stale revision checks.
    let stale = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Rename {
                    collection_id: collection_id.to_string(),
                    expected_revision: Some(1),
                    name: Some("不应改名".to_string()),
                    description: None,
                }],
            },
            None,
        )
        .expect("stale rename");
    assert!(!stale.operations[0].ok);
    assert_eq!(
        stale.operations[0].error.as_ref().unwrap().code,
        ErrorCode::StaleRevision
    );
    let renamed = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Rename {
                    collection_id: collection_id.to_string(),
                    expected_revision: Some(3),
                    name: Some("爆发特效".to_string()),
                    description: Some("更新描述".to_string()),
                }],
            },
            None,
        )
        .expect("rename");
    assert_eq!(
        renamed.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(renamed.operations[0].revision, Some(4));
    collection_id
}

fn assert_collection_audit_filters_and_facets(
    ai: &mut ApiClient,
    admin: &mut ApiClient,
    workspace: &Workspace,
    collection_id: &str,
    ids: &[String],
) {
    // Membership change events and audit.
    let db = open_db(&workspace.library);
    let mut statement = db
        .prepare(
            "SELECT detail_json FROM audit_events
             WHERE command = 'collections.update' AND resource = ?1
             ORDER BY seq ASC",
        )
        .expect("collection audit prepare");
    let audit_rows: Vec<String> = statement
        .query_map(
            rusqlite::params![format!("collection:{collection_id}")],
            |row| row.get(0),
        )
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let add_audit = audit_rows
        .iter()
        .map(|row| serde_json::from_str::<Value>(row).unwrap())
        .find(|detail| detail["op"] == "add_members")
        .expect("add_members audit detail");
    assert_eq!(add_audit["added"], json!([ids[0], ids[1]]));
    let updated_events: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM events WHERE event_type = 'collection.updated'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(updated_events >= 1);
    let mut event_statement = db
        .prepare("SELECT data_json FROM events WHERE event_type = 'collection.updated'")
        .unwrap();
    let event_rows: Vec<String> = event_statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    for row in event_rows {
        let data: Value = serde_json::from_str(&row).unwrap();
        assert!(
            data["actor"]["principal_id"].is_string(),
            "collection.updated event missing actor: {data}"
        );
        assert!(
            data["actor"]["adapter"].is_string(),
            "collection.updated event missing adapter: {data}"
        );
        assert!(data.get("token").is_none());
    }

    // Filters, facets and keyset paging use the same normalized data.
    // Give asset 4 a collection too so collection filters have two members.
    ai.collections_update(
        &CollectionsUpdateParams {
            dry_run: None,
            atomic: None,
            operations: vec![CollectionOperation::AddMembers {
                collection_id: collection_id.to_string(),
                asset_ids: vec![ids[4].clone()],
            }],
        },
        None,
    )
    .expect("add asset4");

    let search_res = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                collection_ids: Some(vec![collection_id.to_string()]),
                series: Some("系列甲".to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("collection search");
    let mut found: Vec<String> = search_res
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    found.sort();
    assert_eq!(found, vec![ids[0].clone()]);
    assert_eq!(search_res.items[0].series.as_deref(), Some("系列甲"));

    let facets = admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "series".to_string(),
                "collection".to_string(),
                "completeness".to_string(),
                "tags".to_string(),
            ]),
        })
        .expect("facets");
    let by_name: HashMap<&str, &FacetField> = facets
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    let series_field = by_name["series"];
    assert!(
        series_field
            .values
            .iter()
            .any(|value| value.value == "系列甲" && value.count == 2)
    );
    assert_eq!(series_field.unknown_count, 2);
    let collection_field = by_name["collection"];
    let cv = collection_field
        .values
        .iter()
        .find(|value| value.value == collection_id)
        .expect("collection facet value");
    assert_eq!(cv.count, 2);
    assert_eq!(cv.aliases, vec!["爆发特效".to_string()]);
    assert_eq!(collection_field.unknown_count, 2);
    let completeness = by_name["completeness"];
    let missing_map: HashMap<&str, u64> = completeness
        .values
        .iter()
        .map(|value| (value.value.as_str(), value.count))
        .collect();
    assert_eq!(missing_map.get("description"), Some(&2));
    let tags_field = by_name["tags"];
    assert!(
        tags_field
            .values
            .iter()
            .any(|value| value.value == "灰白" && value.count == 1)
    );
}

fn assert_collection_keyset_coverage_and_delete(
    ai: &mut ApiClient,
    admin: &mut ApiClient,
    collection_id: &str,
    ids: &[String],
) {
    // Missing-field keyset paging: 5 assets, 3 missing description? assets 1 and 3.
    let page1 = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                missing_fields: Some(vec!["description".to_string()]),
                ..SearchFilters::default()
            },
            limit: Some(1),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("keyset page1");
    assert_eq!(page1.items.len(), 1);
    assert!(page1.has_more);
    let first_id = page1.items[0].asset_id.clone();
    let mut missing_ids = [ids[2].clone(), ids[3].clone()];
    missing_ids.sort();
    assert_eq!(first_id, missing_ids[0]);
    let cursor1 = page1.next_cursor.clone().expect("next cursor");
    // Fill the first page's asset; continuation must still return the rest.
    let first_revision = get_asset(admin, &first_id).metadata.revision;
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: first_id.clone(),
                    expected_metadata_revision: first_revision,
                    expected_version: None,
                    mode: Some(MetadataUpdateMode::FillMissing),
                    patch: MetadataPatch {
                        description: Some("补写".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("fill first page item");
    let page2 = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                missing_fields: Some(vec!["description".to_string()]),
                ..SearchFilters::default()
            },
            limit: Some(1),
            cursor: Some(cursor1.clone()),
            preview: None,
            result_level: None,
        })
        .expect("keyset page2");
    assert_eq!(page2.items.len(), 1);
    assert_eq!(page2.items[0].asset_id, missing_ids[1]);
    // Offset-type cursors and keyset cursors do not mix.
    let mismatch = expect_api_error(admin.assets_search(&SearchParams {
        query: None,
        filters: SearchFilters {
            missing_fields: Some(vec!["description".to_string()]),
            ..SearchFilters::default()
        },
        limit: Some(1),
        cursor: Some(cursor1.clone()),
        preview: None,
        result_level: Some(SearchResultLevel::Frame),
    }));
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert_eq!(mismatch.details["reason"], "invalid_cursor");
    let non_keyset = expect_api_error(admin.assets_search(&SearchParams {
        query: None,
        filters: SearchFilters::default(),
        limit: Some(10),
        cursor: Some(cursor1),
        preview: None,
        result_level: None,
    }));
    assert_eq!(non_keyset.details["reason"], "invalid_cursor");

    // Coverage scoped to the collection.
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: None,
            collection_id: Some(collection_id.to_string()),
        })
        .expect("collection coverage");
    assert_eq!(coverage.collection_id.as_deref(), Some(collection_id));
    assert_eq!(coverage.total_active, 2);
    let preview = admin
        .analysis_batch_preview(&AnalysisBatchParams {
            task_kind: TaskKind::SemanticAnalysis,
            asset_ids: None,
            asset_class: None,
            collection_id: Some(collection_id.to_string()),
            retry_failed: None,
        })
        .expect("collection batch preview");
    assert_eq!(preview.eligible_assets, 2);
    let conflict = expect_api_error(admin.analysis_batch_preview(&AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: Some(vec![ids[0].clone()]),
        asset_class: None,
        collection_id: Some(collection_id.to_string()),
        retry_failed: None,
    }));
    assert_eq!(conflict.code, ErrorCode::InvalidRequest);

    // Atomic collections batch aborts when one operation fails.
    let atomic = expect_api_error(ai.collections_update(
        &CollectionsUpdateParams {
            dry_run: None,
            atomic: Some(true),
            operations: vec![
                CollectionOperation::Create {
                    name: "原子集合".to_string(),
                    description: None,
                },
                CollectionOperation::Delete {
                    collection_id: "018f4c2a-0000-7000-8000-000000000099".to_string(),
                    expected_revision: None,
                },
            ],
        },
        Some("atomic-collections"),
    ));
    assert_eq!(atomic.code, ErrorCode::Conflict);
    assert_eq!(atomic.details["reason"], "atomic_batch_aborted");
    assert_eq!(atomic.details["failures"][0]["item_index"], 1);
    assert!(
        admin
            .collections_list(&CollectionsListParams::default())
            .unwrap()
            .collections
            .iter()
            .all(|collection| collection.name != "原子集合")
    );

    // Delete collection clears memberships and increments member revisions.
    let before_delete_rev = get_asset(admin, &ids[0]).metadata.revision;
    let deleted = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Delete {
                    collection_id: collection_id.to_string(),
                    expected_revision: Some(5),
                }],
            },
            None,
        )
        .expect("delete collection");
    assert_eq!(
        deleted.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert!(
        get_asset(admin, &ids[0])
            .metadata
            .fields
            .collections
            .is_empty()
    );
    assert_eq!(
        get_asset(admin, &ids[0]).metadata.revision,
        before_delete_rev + 1
    );
    assert!(
        admin
            .collections_list(&CollectionsListParams::default())
            .unwrap()
            .collections
            .is_empty()
    );
}

#[test]
fn collections_membership_revisions_filters_and_keyset_paging() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut ai = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-collections",
        CapabilityTier::MetadataWrite,
    )
    .client;

    let mut assets = Vec::new();
    for index in 0..5 {
        let source = match index {
            0 => SampleCode::D.relative_path(),
            1 => SampleCode::A.relative_path(),
            2 => SampleCode::B.relative_path(),
            3 => SampleCode::C.relative_path(),
            _ => SampleCode::D.relative_path(),
        };
        let metadata = MetadataFields {
            title: Some(format!("资产 {index}")),
            description: (index == 0 || index == 4).then_some(format!("描述 {index}")),
            series: (index < 3).then_some("系列甲".to_string()),
            tags: if index == 4 {
                vec!["gray".to_string()]
            } else {
                vec![]
            },
            ..MetadataFields::default()
        };
        assets.push(import_static(&mut admin, &root_id, source, metadata));
    }
    let ids: Vec<String> = assets.iter().map(|asset| asset.asset_id.clone()).collect();

    let collection_id = create_and_manage_collection_membership(&mut ai, &mut admin, &ids);
    assert_collection_audit_filters_and_facets(
        &mut ai,
        &mut admin,
        &workspace,
        &collection_id,
        &ids,
    );
    assert_collection_keyset_coverage_and_delete(&mut ai, &mut admin, &collection_id, &ids);

    proc.stop();
}

// ---------------------------------------------------------------------------
// field policies, controlled terms, jobs.list and audit.read
// ---------------------------------------------------------------------------
