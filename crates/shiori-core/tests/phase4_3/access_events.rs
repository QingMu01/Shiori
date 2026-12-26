use super::support::*;
use super::*;

#[test]
fn access_replay_filters_hidden_fields_assets_and_collections() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_custom(
        SampleCode::A,
        None,
        MetadataFields {
            title: Some("ReplayAlpha".to_string()),
            summary: Some("Replay summary".to_string()),
            ..MetadataFields::default()
        },
    );
    let (b, _) = ws.import_custom(
        SampleCode::B,
        None,
        MetadataFields {
            title: Some("ReplayBeta".to_string()),
            ..MetadataFields::default()
        },
    );
    let (_sid, mut session) = ws.issue_session("replay-agent", CapabilityTier::FullContentWrite);

    let collections = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: "replay-c1".to_string(),
                        description: None,
                    },
                    CollectionOperation::Create {
                        name: "replay-c2".to_string(),
                        description: None,
                    },
                ],
            },
            None,
        )
        .expect("create replay collections");
    let c1 = collections.operations[0].collection_id.clone().unwrap();
    let c2 = collections.operations[1].collection_id.clone().unwrap();

    let updated = session
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("TopSecretTitle".to_string()),
                        summary: Some("VisibleSummary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-meta"),
        )
        .expect("write metadata");
    assert_eq!(updated.success_count, 1);
    assert_eq!(updated.items[0].metadata_revision, Some(2));

    let candidate_set = session
        .candidates_create(
            &CandidatesCreateParams {
                items: Some(vec![CandidateRefInput {
                    asset_id: a.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("create candidate set");
    let candidate_update = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: candidate_set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("CandidateSecretTitle".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-candidate"),
        )
        .expect("candidate write");
    assert!(candidate_update.items[0].ok);

    let members_update = CollectionsUpdateParams {
        dry_run: None,
        atomic: None,
        operations: vec![CollectionOperation::AddMembers {
            collection_id: c1.clone(),
            asset_ids: vec![a.clone(), b.clone()],
        }],
    };
    let added = session
        .collections_update(&members_update, Some("access-replay-collections"))
        .expect("add members");
    assert_eq!(added.success_count, 1);
    assert_eq!(added.operations[0].added.len(), 2);

    // Rule: A visible only with `summary`, only collection C2 visible.
    let rule1 = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "replay-agent",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary"]),
            AccessCollectionScope::Ids,
            Some(&[&c2]),
        ),
        None,
    );
    let meta_replay = session
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("TopSecretTitle".to_string()),
                        summary: Some("VisibleSummary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-meta"),
        )
        .expect("replay metadata");
    assert_eq!(
        meta_replay.items[0].changed_fields,
        vec!["summary".to_string()]
    );
    let meta_view = meta_replay.items[0].metadata.clone().expect("metadata");
    assert_eq!(meta_view.fields.title, None);
    assert_eq!(meta_view.fields.summary.as_deref(), Some("VisibleSummary"));
    assert!(
        meta_view
            .history
            .iter()
            .all(|entry| entry.changes.iter().all(|change| change.field != "title"))
    );
    let meta_json = serde_json::to_string(&meta_replay).unwrap();
    assert!(!meta_json.contains("TopSecretTitle"));

    let candidate_replay = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: candidate_set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("CandidateSecretTitle".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-candidate"),
        )
        .expect("replay candidate");
    assert!(candidate_replay.items[0].ok);
    assert!(candidate_replay.items[0].changed_fields.is_empty());
    assert_eq!(
        candidate_replay.items[0]
            .metadata
            .as_ref()
            .unwrap()
            .fields
            .title,
        None
    );
    assert!(
        !serde_json::to_string(&candidate_replay)
            .unwrap()
            .contains("CandidateSecretTitle")
    );

    // Hidden collection: no collection id, membership or staged revision leaks.
    let collection_replay = session
        .collections_update(&members_update, Some("access-replay-collections"))
        .expect("replay hidden collection");
    assert_eq!(collection_replay.failure_count, 1);
    assert_eq!(collection_replay.success_count, 0);
    assert_eq!(collection_replay.status, BatchStatus::Failed);
    let op = &collection_replay.operations[0];
    assert_eq!(op.collection_id, None);
    assert_eq!(op.revision, None);
    assert!(op.added.is_empty());
    assert!(op.removed.is_empty());
    assert_eq!(op.error.as_ref().unwrap().code, ErrorCode::NotFound);
    let collection_json = serde_json::to_string(&collection_replay).unwrap();
    assert!(!collection_json.contains(&c1));
    assert!(!collection_json.contains(&a));
    assert!(!collection_json.contains(&b));

    // Collection visible, member B hidden: only visible members remain.
    let rule_visible_collection = set_rule(
        &mut ws.admin,
        AccessRuleSetParams {
            rule_id: Some(rule1.rule.rule_id.clone()),
            expected_revision: Some(rule1.rule.revision),
            ..rule_params(
                PrincipalKind::Ai,
                "replay-agent",
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(&[&a]),
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            )
        },
        None,
    );
    let member_replay = session
        .collections_update(&members_update, Some("access-replay-collections"))
        .expect("replay collection members");
    assert_eq!(member_replay.success_count, 1);
    assert_eq!(
        member_replay.operations[0].collection_id.as_deref(),
        Some(c1.as_str())
    );
    assert_eq!(member_replay.operations[0].added, vec![a.clone()]);

    // Hide A entirely: metadata and candidate replays report not found without
    // exposing the stored metadata view.
    let _rule_hidden_asset = set_rule(
        &mut ws.admin,
        AccessRuleSetParams {
            rule_id: Some(rule_visible_collection.rule.rule_id.clone()),
            expected_revision: Some(rule_visible_collection.rule.revision),
            ..rule_params(
                PrincipalKind::Ai,
                "replay-agent",
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(&[&b]),
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            )
        },
        None,
    );
    let meta_hidden = session
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("TopSecretTitle".to_string()),
                        summary: Some("VisibleSummary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-meta"),
        )
        .expect("replay hidden asset metadata");
    let hidden_item = &meta_hidden.items[0];
    assert!(!hidden_item.ok);
    assert!(!hidden_item.applied);
    assert!(hidden_item.metadata.is_none());
    assert!(hidden_item.changed_fields.is_empty());
    assert_eq!(
        hidden_item.error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let hidden_meta_json = serde_json::to_string(&meta_hidden).unwrap();
    assert!(!hidden_meta_json.contains("TopSecretTitle"));
    assert!(!hidden_meta_json.contains("VisibleSummary"));

    let cand_hidden = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: candidate_set.candidate_set_id,
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("CandidateSecretTitle".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-candidate"),
        )
        .expect("replay hidden candidate");
    let cand_item = &cand_hidden.items[0];
    assert!(!cand_item.ok);
    assert!(cand_item.metadata.is_none());
    assert!(cand_item.changed_fields.is_empty());
    assert_eq!(cand_item.error.as_ref().unwrap().code, ErrorCode::NotFound);
    assert!(
        !serde_json::to_string(&cand_hidden)
            .unwrap()
            .contains("CandidateSecretTitle")
    );
}

#[test]
fn access_jobs_cancel_hidden_outputs_not_returned() {
    let mut ws = Workspace::start();
    let root_id = ws.add_import_root();
    let (other, _) = ws.import_sample(SampleCode::C);
    let (source, source_version) = ws.import_sample(SampleCode::A);
    let (_sid, mut session) =
        ws.issue_session("cancel-hidden-agent", CapabilityTier::FullContentWrite);

    let plan = session
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::B)],
                },
                preview_options: None,
            },
            None,
        )
        .expect("session import plan");
    let commit = session
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            None,
        )
        .expect("session import commit");
    let import_job = ws.wait_job(&commit.job_id);
    assert_eq!(import_job.status, JobStatus::Succeeded, "{import_job:?}");
    let imported_asset = match import_job.result.clone().expect("import result") {
        JobResult::ImportCommit(result) => result.items[0].asset_id.clone().expect("asset"),
        other => panic!("unexpected {other:?}"),
    };

    let save_as = session
        .assets_save_as(
            &SaveAsParams {
                asset_id: source.clone(),
                version_id: Some(source_version.clone()),
                selection: None,
                placement: Some(Placement {
                    path: "/saved/cancel-hidden".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("session save_as");
    let save_as_job = ws.wait_job(&save_as.job_id);
    assert_eq!(save_as_job.status, JobStatus::Succeeded, "{save_as_job:?}");
    let saved_asset = match save_as_job.result.clone().expect("save_as result") {
        JobResult::SaveAs(result) => result.asset_id,
        other => panic!("unexpected {other:?}"),
    };

    let target_dir = ws.tmp_path("cancel-hidden-target");
    fs::create_dir_all(&target_dir).expect("target dir");
    let export = session
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("cancel-hidden".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: source.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("session export");
    let export_job = ws.wait_job(&export.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");

    // Before restrictions all published outputs are present.
    for (job_id, expected_id, expected_kind) in [
        (&commit.job_id, imported_asset.as_str(), "asset"),
        (&save_as.job_id, saved_asset.as_str(), "asset"),
        (&export.job_id, export.delivery_id.as_str(), "delivery"),
    ] {
        let cancelled = session
            .jobs_cancel(&CancelJobParams {
                job_id: job_id.clone(),
                reason: None,
            })
            .expect("cancel visible terminal job");
        assert_eq!(cancelled.published_outputs.len(), 1, "{job_id}");
        assert_eq!(cancelled.published_outputs[0].id, expected_id);
        assert_eq!(cancelled.published_outputs[0].kind, expected_kind);
    }

    // Allow only an unrelated asset: every published reference is now hidden
    // (export delivery items, import asset, save_as source/child).
    allow_assets(&mut ws.admin, "cancel-hidden-agent", &[&other]);
    for job_id in [&commit.job_id, &save_as.job_id, &export.job_id] {
        let cancelled = session
            .jobs_cancel(&CancelJobParams {
                job_id: job_id.clone(),
                reason: None,
            })
            .expect("cancel hidden terminal job");
        assert_eq!(cancelled.cancel_outcome, JobCancelOutcome::AlreadyTerminal);
        assert!(cancelled.published_outputs.is_empty(), "{job_id}");
        let json_text = serde_json::to_string(&cancelled).unwrap();
        assert!(!json_text.contains(&imported_asset));
        assert!(!json_text.contains(&saved_asset));
        assert!(!json_text.contains(&source));
        assert!(!json_text.contains(&export.delivery_id));
    }
}

#[test]
fn access_events_filter_source_references_and_invalidated_fields() {
    let mut ws = Workspace::start();
    let root_id = ws.add_import_root();
    let (source, source_version) = ws.import_sample(SampleCode::A);
    let saved = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: source.clone(),
                version_id: Some(source_version.clone()),
                selection: None,
                placement: Some(Placement {
                    path: "/saved/events".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as");
    let saved_job = ws.wait_job(&saved.job_id);
    let saved_asset = match saved_job.result.expect("save_as result") {
        JobResult::SaveAs(result) => result.asset_id,
        other => panic!("unexpected {other:?}"),
    };
    let (metadata_asset, metadata_version) = ws.import_sample(SampleCode::C);
    let (_writer_sid, mut writer) = ws.issue_session("event-writer", CapabilityTier::MetadataWrite);
    writer
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: metadata_asset.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("AiEventTitle".to_string()),
                        summary: Some("AiEventSummary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("ai metadata");
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: metadata_asset.clone(),
                expected_version: metadata_version,
                root_id: Some(root_id),
                source: SampleCode::D.relative_path().to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
                upload_id: None,
            },
            None,
        )
        .expect("replace content");

    let (_reader_sid, mut reader) = ws.issue_session("event-reader", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "event-reader",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&saved_asset, &metadata_asset]),
            None,
            AccessFieldScope::Names,
            Some(&["summary"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let reader_events = reader
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("reader events");
    let created = reader_events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.created" && event.data["asset_id"] == json!(saved_asset)
        })
        .expect("saved asset.created visible");
    assert!(created.data.get("source_asset_id").is_none());
    assert!(created.data.get("source_version_id").is_none());
    assert_eq!(created.data["actor"]["adapter"], json!("admin"));
    assert_eq!(created.data["actor"]["principal_id"], json!("local-admin"));
    assert!(!serde_json::to_string(created).unwrap().contains(&source));

    let invalidated = reader_events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.metadata_reverted"
                && event.data["asset_id"] == json!(metadata_asset)
        })
        .expect("invalidated event visible");
    assert_eq!(invalidated.data["changed_fields"], json!(["summary"]));
    assert_eq!(invalidated.data["invalidated_fields"], json!(["summary"]));

    // Admin still sees the source reference and full invalidated field list.
    let admin_events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("admin events");
    assert!(admin_events.events.iter().any(|event| {
        event.event_type == "asset.created"
            && event.data["asset_id"] == json!(saved_asset)
            && event.data["source_asset_id"] == json!(source)
            && event.data["source_version_id"] == json!(source_version)
    }));
    assert!(admin_events.events.iter().any(|event| {
        event.event_type == "asset.metadata_reverted"
            && event.data["asset_id"] == json!(metadata_asset)
            && event.data["invalidated_fields"] == json!(["title", "summary"])
    }));
}

#[test]
fn access_events_has_more_and_next_seq_ignore_hidden_events() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &["a"], None);
    let (_b, _) = ws.import_named(SampleCode::B, None, "Beta", &["b"], None);
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Alpha Updated".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("admin metadata");
    let (_sid, mut reader) = ws.issue_session("page-reader", CapabilityTier::ReadOnly);
    allow_assets(&mut ws.admin, "page-reader", &[&a]);

    let all = reader
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("all visible");
    assert!(all.events.len() >= 2, "{:?}", all.events);
    let last_visible = all.events.last().unwrap().seq;
    assert!(all.latest_seq > last_visible);
    let first_visible = all.events[0].seq;

    let tail_page = reader
        .events_read(&EventsReadParams {
            after_seq: Some(last_visible.saturating_sub(1)),
            limit: Some(1),
        })
        .expect("tail page");
    assert_eq!(tail_page.events.len(), 1);
    assert_eq!(tail_page.events[0].seq, last_visible);
    assert!(!tail_page.has_more);
    assert_eq!(tail_page.next_seq, tail_page.latest_seq);

    let first_page = reader
        .events_read(&EventsReadParams {
            after_seq: Some(first_visible.saturating_sub(1)),
            limit: Some(1),
        })
        .expect("first page");
    assert_eq!(first_page.events.len(), 1);
    assert_downstream_visible(&all.events, first_page.events[0].seq);
    assert!(first_page.has_more);
    assert_eq!(first_page.next_seq, first_page.events[0].seq);
}

#[test]
fn access_metadata_history_filters_hidden_relations() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_sample(SampleCode::A);
    let (b, _) = ws.import_sample(SampleCode::B);
    let (c, _) = ws.import_sample(SampleCode::C);
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        relations_add: Some(vec![
                            RelationRef {
                                kind: RelationKind::References,
                                asset_id: b.clone(),
                            },
                            RelationRef {
                                kind: RelationKind::References,
                                asset_id: c.clone(),
                            },
                        ]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("add relations");
    let (_sid, mut reader) = ws.issue_session("relation-reader", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "relation-reader",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a, &c]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let asset = reader
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get")
        .items[0]
        .asset
        .clone()
        .expect("asset");
    assert_eq!(
        asset.metadata.fields.relations,
        vec![RelationRef {
            kind: RelationKind::References,
            asset_id: c.clone(),
        }]
    );
    let serialized = serde_json::to_string(&asset.metadata).unwrap();
    assert!(
        !serialized.contains(&b),
        "hidden relation target leaked: {serialized}"
    );
    assert!(serialized.contains(&c));
}

#[test]
fn access_derivation_hides_unreadable_delivery_reference() {
    let mut ws = Workspace::start();
    let (source, source_version) = ws.import_sample(SampleCode::A);
    let (_owner_sid, mut owner) =
        ws.issue_session("delivery-owner", CapabilityTier::FullContentWrite);
    let target_dir = ws.tmp_path("derivation-export");
    fs::create_dir_all(&target_dir).expect("target dir");
    let export = owner
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("delivery".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: source.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("export");
    let export_job = ws.wait_job(&export.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    let save_as = owner
        .assets_save_as(
            &SaveAsParams {
                asset_id: source.clone(),
                version_id: Some(source_version.clone()),
                selection: None,
                placement: Some(Placement {
                    path: "/saved/derivation".to_string(),
                }),
                metadata: None,
                delivery_id: Some(export.delivery_id.clone()),
                delivery_item_index: Some(0),
            },
            None,
        )
        .expect("save_as from delivery");
    let save_as_job = ws.wait_job(&save_as.job_id);
    assert_eq!(save_as_job.status, JobStatus::Succeeded, "{save_as_job:?}");
    let child = match save_as_job.result.expect("save_as result") {
        JobResult::SaveAs(result) => result.asset_id,
        other => panic!("unexpected {other:?}"),
    };
    let admin_child = ws.get_asset(&child).asset.expect("admin child");
    assert_eq!(
        admin_child
            .derivation
            .as_ref()
            .unwrap()
            .source_delivery_id
            .as_deref(),
        Some(export.delivery_id.as_str())
    );

    let (_reader_sid, mut reader) = ws.issue_session("derivation-reader", CapabilityTier::ReadOnly);
    allow_assets(&mut ws.admin, "derivation-reader", &[&source, &child]);
    let visible = reader
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: child.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("reader get")
        .items[0]
        .asset
        .clone()
        .expect("child asset");
    let serialized_visible = serde_json::to_string(&visible).unwrap();
    let derivation = visible.derivation.expect("derivation");
    assert_eq!(derivation.source_asset_id, source);
    assert_eq!(derivation.source_delivery_id, None);
    assert_eq!(derivation.source_delivery_item_index, None);
    assert!(!serialized_visible.contains(&export.delivery_id));
}
