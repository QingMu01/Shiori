use super::support::*;
use super::*;

#[test]
fn access_previews_events_jobs_deliveries_and_export_publish_recheck() {
    let gate_tmp = tempfile::tempdir().expect("gate tempdir");
    let gate_dir = gate_tmp.path().join("export-gate");
    let gate_env = gate_dir.to_string_lossy().into_owned();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str())]);
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &["shared"], None);
    let (b, _) = ws.import_named(SampleCode::B, None, "Beta", &["shared"], None);
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: "visible".to_string(),
                        description: None,
                    },
                    CollectionOperation::Create {
                        name: "hidden".to_string(),
                        description: None,
                    },
                ],
            },
            None,
        )
        .expect("collections");
    let c_visible = created.operations[0].collection_id.clone().unwrap();
    let c_hidden = created.operations[1].collection_id.clone().unwrap();

    let (_sid_bob, mut bob) = ws.issue_session("agent-bob", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-bob",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::Ids,
            Some(&[&c_visible]),
        ),
        None,
    );

    // Generate and cache previews for both assets as admin.
    let preview_a = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: a.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f00".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview a");
    let preview_b = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: b.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f00".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview b");
    ws.admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_b.preview_id.clone(),
            max_size: None,
        })
        .expect("cache b preview");
    let hidden_preview = expect_api_error(bob.previews_read(&PreviewReadParams {
        preview_id: preview_b.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(hidden_preview.code, ErrorCode::NotFound);
    let visible_preview = bob
        .previews_read(&PreviewReadParams {
            preview_id: preview_a.preview_id.clone(),
            max_size: None,
        })
        .expect("bob preview a");
    assert_eq!(visible_preview.preview.asset_id, a);
    let hidden_content = expect_api_error(bob.content_read(&ContentReadParams {
        asset_id: b.clone(),
        version_id: None,
        file_role: None,
        ordinal: None,
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(hidden_content.code, ErrorCode::NotFound);

    // Deliveries: admin submits mixed delivery (A+B) and a B-only delivery.
    let target_dir = ws.tmp_path("export-target");
    fs::create_dir_all(&target_dir).expect("target dir");
    let mixed = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("mixed".to_string()),
                spec: None,
                items: vec![
                    ExportItemRequest {
                        asset_id: a.clone(),
                        version_id: None,
                    },
                    ExportItemRequest {
                        asset_id: b.clone(),
                        version_id: None,
                    },
                ],
            },
            None,
        )
        .expect("export mixed");
    wait_export_stage_ready(&gate_dir, &mixed.job_id, 1);
    release_export_stage_gate(&gate_dir, &mixed.job_id, 1);
    let mixed_job = ws.wait_job(&mixed.job_id);
    assert_eq!(mixed_job.status, JobStatus::Succeeded, "{mixed_job:?}");
    let only_b = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("only-b".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: b.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("export b");
    wait_export_stage_ready(&gate_dir, &only_b.job_id, 1);
    release_export_stage_gate(&gate_dir, &only_b.job_id, 1);
    let only_b_job = ws.wait_job(&only_b.job_id);
    assert_eq!(only_b_job.status, JobStatus::Succeeded, "{only_b_job:?}");

    // Bob's job view filters hidden items and recomputes counts.
    let bob_job = bob
        .jobs_get(&GetJobParams {
            job_id: mixed.job_id.clone(),
        })
        .expect("bob job");
    match bob_job.result.expect("job result") {
        JobResult::ExportAssets(result) => {
            assert_eq!(result.items.len(), 1);
            assert_eq!(result.items[0].asset_id, a);
            assert_eq!(result.success_count, 1);
            assert_eq!(result.failure_count, 0);
        }
        other => panic!("unexpected {other:?}"),
    }
    // Admin job view keeps both items.
    let admin_job = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: mixed.job_id.clone(),
        })
        .expect("admin job");
    match admin_job.result.expect("job result") {
        JobResult::ExportAssets(result) => {
            assert_eq!(result.items.len(), 2);
            assert_eq!(result.success_count, 2);
        }
        other => panic!("unexpected {other:?}"),
    }

    let bob_deliveries = bob
        .deliveries_list(&DeliveriesListParams::default())
        .expect("bob deliveries");
    assert_eq!(bob_deliveries.deliveries.len(), 1);
    assert_eq!(bob_deliveries.deliveries[0].delivery_id, mixed.delivery_id);
    assert_eq!(bob_deliveries.deliveries[0].item_count, 1);
    assert_eq!(bob_deliveries.deliveries[0].manifest_sha256, None);
    let bob_delivery = bob
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: mixed.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("bob mixed delivery");
    let manifest_text = bob_delivery.manifest_json.expect("manifest");
    let manifest: Value = serde_json::from_str(&manifest_text).unwrap();
    assert_eq!(manifest["items"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["items"][0]["source"]["asset_id"], json!(a));
    assert_eq!(bob_delivery.delivery.manifest_sha256, None);
    let hidden_delivery = expect_api_error(bob.deliveries_get(&DeliveriesGetParams {
        delivery_id: only_b.delivery_id.clone(),
        include_manifest: Some(true),
    }));
    assert_eq!(hidden_delivery.code, ErrorCode::NotFound);
    let admin_delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: mixed.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("admin delivery");
    assert_eq!(admin_delivery.delivery.item_count, 2);
    assert!(admin_delivery.delivery.manifest_sha256.is_some());

    // Events: no hidden asset references, hidden collections, access details or
    // hidden delivery/job events leak to Bob.
    let bob_events = bob
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("bob events");
    assert!(
        bob_events
            .events
            .iter()
            .all(|event| !event.event_type.starts_with("access."))
    );
    for event in &bob_events.events {
        let text = event.data.to_string();
        assert!(!text.contains(&b), "event leaked B: {event:?}");
        assert!(
            !text.contains(&c_hidden),
            "event leaked hidden collection: {event:?}"
        );
    }
    assert!(
        bob_events
            .events
            .iter()
            .any(|event| event.event_type == "asset.created" && event.data["asset_id"] == json!(a))
    );
    assert!(bob_events.events.iter().any(|event| {
        event.event_type == "asset.created" && event.data["asset_id"] == json!(a)
    }));
    assert!(
        !bob_events
            .events
            .iter()
            .any(|event| event.event_type == "export.delivered")
    );

    // Export publish recheck: rule change during a running export aborts publish.
    let (_sid_alice, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let export_target = ws.tmp_path("export-target");
    let submitted = alice
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("revoked".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: a.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("alice export");
    wait_export_stage_ready(&gate_dir, &submitted.job_id, 1);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::All,
            None,
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    release_export_stage_gate(&gate_dir, &submitted.job_id, 1);
    let job = ws.wait_job(&submitted.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("asset_out_of_scope"),
        "{error:?}"
    );
    assert!(
        !export_target.join("revoked").exists(),
        "failed publish must not create target"
    );
}

#[test]
fn access_candidates_similar_and_coverage_filtering() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &[], None);
    let (b, _) = ws.import_named(SampleCode::B, None, "Beta", &[], None);
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "both".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("collection");
    let collection_id = created.operations[0].collection_id.clone().unwrap();
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![a.clone(), b.clone()],
                }],
            },
            None,
        )
        .expect("members");

    let (_sid, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    // Candidate sets captured before the rule change are kept; after the rule
    // hides B, resolution reports it as unauthorized without leaking details.
    let created_set = ws
        .admin
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("shared".to_string()),
                capacity: None,
                ttl_seconds: None,
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
            },
            None,
        )
        .expect("candidate create admin");
    // Admin-owned set is not accessible to alice even without rules.
    let hidden_set = expect_api_error(alice.candidates_get(&CandidatesGetParams {
        candidate_set_id: created_set.candidate_set_id.clone(),
        include_assets: None,
    }));
    assert_eq!(hidden_set.code, ErrorCode::NotFound);
    let alice_set = alice
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("mine".to_string()),
                capacity: None,
                ttl_seconds: None,
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
            },
            None,
        )
        .expect("alice own set");
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let rejected_item = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            name: None,
            capacity: None,
            ttl_seconds: None,
            items: Some(vec![CandidateRefInput {
                asset_id: b.clone(),
                version_id: None,
                sequence_name: None,
                frame_key: None,
            }]),
        },
        None,
    ));
    assert_eq!(rejected_item.code, ErrorCode::NotFound);
    let own = alice
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            include_assets: Some(true),
        })
        .expect("alice set");
    assert_eq!(own.count, 2);
    assert_eq!(own.valid_count, 1);
    assert_eq!(own.invalid_count, 1);
    assert_eq!(own.items[0].state, CandidateItemState::Valid);
    let own_asset = own.items[0].asset.clone().expect("filtered asset view");
    assert_eq!(own_asset.metadata.fields.title, None);
    assert_eq!(
        own_asset.metadata.fields.summary.as_deref(),
        Some("summary of Alpha")
    );
    let unauthorized = &own.items[1];
    assert_eq!(unauthorized.state, CandidateItemState::Unauthorized);
    assert!(!unauthorized.available);
    assert!(unauthorized.current_version_id.is_none());
    assert!(unauthorized.current_metadata_revision.is_none());
    assert!(unauthorized.hint.is_none());
    assert!(unauthorized.asset.is_none());
    alice
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f00".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("candidate preview");
    let hidden_candidate_preview =
        expect_api_error(alice.candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            index: 1,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f00".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        }));
    assert_eq!(hidden_candidate_preview.code, ErrorCode::NotFound);
    // Similar reference hidden asset or hidden candidate item -> not_found
    // before provider availability is checked.
    let hidden_reference = expect_api_error(alice.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(b.clone()),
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
    assert_eq!(hidden_reference.code, ErrorCode::NotFound);
    let hidden_candidate_reference =
        expect_api_error(alice.assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: None,
                version_id: None,
                sequence_name: None,
                frame_key: None,
                candidate_set_id: Some(alice_set.candidate_set_id.clone()),
                index: Some(1),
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
    assert_eq!(hidden_candidate_reference.code, ErrorCode::NotFound);

    // Coverage: only visible assets and readable fields count.
    let coverage = alice
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    assert_eq!(coverage.total_active, 1);
    assert_eq!(coverage.authoritative_descriptions.covered, 0);
    assert_eq!(coverage.authoritative_descriptions.total, 0);
    assert_eq!(coverage.authoritative_tags.covered, 0);
    assert_eq!(coverage.authoritative_tags.total, 0);
    assert_eq!(coverage.machine_suggestions.total, 0);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 0);
    let semantic_task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::SemanticAnalysis)
        .unwrap();
    assert_eq!(semantic_task.covered_assets, 0);
    assert_eq!(semantic_task.pending_assets, 0);
    let ocr_task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Ocr)
        .unwrap();
    assert_eq!(ocr_task.covered_assets, 0);
    assert_eq!(ocr_task.pending_assets, 0);
    let scoped_assets = alice
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: Some(vec![a.clone(), b.clone()]),
            collection_id: None,
        })
        .expect("coverage assets");
    assert_eq!(scoped_assets.total_active, 1);
    let visible_collection = alice
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: None,
            collection_id: Some(collection_id.clone()),
        })
        .expect("coverage collection");
    assert_eq!(visible_collection.total_active, 1);
    // Hidden collection requires a collection rule; test via deny rule on C.
    let deny_collection = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::All,
            None,
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::Ids,
            Some(&[&collection_id]),
        ),
        None,
    );
    let hidden_collection_coverage =
        expect_api_error(alice.analysis_coverage(&AnalysisCoverageParams {
            asset_ids: None,
            collection_id: Some(collection_id.clone()),
        }));
    assert_eq!(hidden_collection_coverage.code, ErrorCode::NotFound);
    let hidden_collection_list = alice
        .collections_list(&CollectionsListParams {
            collection_ids: Some(vec![collection_id.clone()]),
        })
        .expect("hidden collection list");
    assert!(hidden_collection_list.collections.is_empty());
    assert!(deny_collection.rule.rule_id.len() > 5);
}

#[test]
fn access_hides_machine_suggestions_and_ocr_evidence() {
    let mut ws = Workspace::start();
    let stub = AnalysisStub::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &[], None);
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: stub.endpoint.clone(),
                model: "stub-m".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis, TaskKind::Ocr],
                cost_cents_per_call: 0,
                api_key_env: None,
                enabled: Some(true),
                deployment: AnalysisProviderDeployment::Local,
                local_capabilities: vec![],
                shared_image_text_space: false,
            },
            None,
        )
        .expect("provider");
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    for task in [TaskKind::SemanticAnalysis, TaskKind::Ocr] {
        ws.admin
            .analysis_policy_set(
                &AnalysisPolicy {
                    task_kind: task,
                    enabled: true,
                    trigger: AnalysisTrigger::Manual,
                    windows: None,
                    provider_id: Some("stub".to_string()),
                    outbound_authorized: false,
                },
                None,
            )
            .expect("policy");
        let submitted = ws
            .admin
            .analysis_batch_submit(
                &AnalysisBatchParams {
                    task_kind: task,
                    asset_ids: Some(vec![a.clone()]),
                    asset_class: None,
                    collection_id: None,
                    retry_failed: Some(false),
                },
                None,
            )
            .expect("batch submit");
        let job = ws.wait_job(&submitted.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "{task:?}: {job:?}");
    }
    // Admin sees both derived suggestions and OCR text. The derived index may
    // lag; fresh queries fall back to authoritative/current derived rows.
    let admin_view = ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: Some(true),
        })
        .expect("admin get")
        .items[0]
        .suggestions
        .clone()
        .expect("admin suggestions");
    assert_eq!(
        admin_view
            .semantic
            .as_ref()
            .and_then(|semantic| semantic.summary.as_deref()),
        Some("UniqueSemanticPhrase")
    );
    assert!(admin_view.ocr_frame_count.unwrap_or(0) >= 1);
    let admin_ocr = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("SecretOcrText".to_string()),
            ..SearchParams::default()
        })
        .expect("admin ocr search");
    assert!(admin_ocr.items.iter().any(|card| card.asset_id == a));
    let admin_semantic = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("UniqueSemanticPhrase".to_string()),
            ..SearchParams::default()
        })
        .expect("admin semantic search");
    assert!(admin_semantic.items.iter().any(|card| card.asset_id == a));

    // Alice can read summary but neither machine_suggestions nor ocr.
    let (_sid, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    let rule = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary", "tags"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let view = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: Some(true),
        })
        .expect("alice get")
        .items[0]
        .clone();
    assert!(view.suggestions.is_none());
    let ocr_search = alice
        .assets_search(&SearchParams {
            query: Some("SecretOcrText".to_string()),
            ..SearchParams::default()
        })
        .expect("alice ocr search");
    assert!(ocr_search.items.is_empty());
    let semantic_search = alice
        .assets_search(&SearchParams {
            query: Some("UniqueSemanticPhrase".to_string()),
            ..SearchParams::default()
        })
        .expect("alice semantic search");
    assert!(semantic_search.items.is_empty());
    let coverage = alice
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("alice coverage");
    assert_eq!(coverage.machine_suggestions.total, 0);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 0);

    // Allow only OCR; semantic suggestions stay hidden while OCR evidence is visible.
    let mut update = AccessRuleSetParams {
        rule_id: Some(rule.rule.rule_id.clone()),
        expected_revision: Some(rule.rule.revision),
        ..rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary", "ocr"]),
            AccessCollectionScope::All,
            None,
        )
    };
    let updated = set_rule(&mut ws.admin, update.clone(), None);
    assert!(!updated.created);
    update.expected_revision = Some(updated.rule.revision);
    let partial = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: Some(true),
        })
        .expect("alice get partial")
        .items[0]
        .suggestions
        .clone()
        .expect("ocr suggestion remains");
    assert!(partial.semantic.is_none());
    assert!(partial.source.is_none());
    assert!(partial.ocr_frame_count.unwrap_or(0) >= 1);
    let ocr_visible = alice
        .assets_search(&SearchParams {
            query: Some("SecretOcrText".to_string()),
            ..SearchParams::default()
        })
        .expect("alice ocr search visible");
    assert!(ocr_visible.items.iter().any(|card| card.asset_id == a));
    let semantic_hidden = alice
        .assets_search(&SearchParams {
            query: Some("UniqueSemanticPhrase".to_string()),
            ..SearchParams::default()
        })
        .expect("alice semantic hidden");
    assert!(semantic_hidden.items.is_empty());
    let coverage = alice
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("alice coverage partial");
    assert_eq!(coverage.machine_suggestions.total, 0);
    let ocr_task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Ocr)
        .unwrap();
    assert_eq!(ocr_task.covered_assets, 1);
}

#[test]
fn access_filters_find_similar_results_across_principals() {
    let mut ws = Workspace::start();
    let stub = AnalysisStub::start();
    let (a, _) = ws.import_named(SampleCode::A, Some("/p/a"), "Alpha", &["one"], None);
    let (b, _) = ws.import_named(SampleCode::A, Some("/p/b"), "Beta", &["two"], None);
    let (c, _) = ws.import_named(SampleCode::A, Some("/p/c"), "Gamma", &["three"], None);
    let (d, _) = ws.import_named(SampleCode::A, Some("/p/d"), "Delta", &["four"], None);
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: stub.endpoint.clone(),
                model: "stub-visual".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 0,
                api_key_env: None,
                enabled: Some(true),
                deployment: AnalysisProviderDeployment::Local,
                local_capabilities: vec![],
                shared_image_text_space: false,
            },
            None,
        )
        .expect("provider");
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    ws.admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::VisualEmbedding,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: false,
            },
            None,
        )
        .expect("policy");
    let submitted = ws
        .admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::VisualEmbedding,
                asset_ids: Some(vec![a.clone(), b.clone(), c.clone(), d.clone()]),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(false),
            },
            None,
        )
        .expect("visual batch");
    let job = ws.wait_job(&submitted.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");

    let similar = |client: &mut ApiClient| -> Vec<String> {
        client
            .assets_find_similar(&FindSimilarParams {
                reference: FindSimilarReference {
                    asset_id: Some(a.clone()),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                    candidate_set_id: None,
                    index: None,
                    track_id: None,
                    time_ms: None,
                },
                granularity: Some(FindSimilarGranularity::Asset),
                limit: Some(10),
                filters: None,
                preview: None,
                exclude_same_asset: Some(true),
                include_identical_sources: Some(true),
                cursor: None,
            })
            .expect("find similar")
            .items
            .into_iter()
            .map(|card| card.asset_id)
            .collect()
    };
    let admin_ids = similar(&mut ws.admin);
    assert!(admin_ids.contains(&b));
    assert!(admin_ids.contains(&c));
    assert!(admin_ids.contains(&d));
    assert!(!admin_ids.contains(&a));

    let (_sid, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a, &c, &d]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let alice_ids = similar(&mut alice);
    assert!(alice_ids.contains(&c));
    assert!(alice_ids.contains(&d));
    assert!(!alice_ids.contains(&b));
    assert!(!alice_ids.contains(&a));
    // Cursor created before a rule change is rejected for the restricted principal.
    let first = alice
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(a.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: None,
                candidate_set_id: None,
                index: None,
                track_id: None,
                time_ms: None,
            },
            granularity: Some(FindSimilarGranularity::Asset),
            limit: Some(1),
            filters: None,
            preview: None,
            exclude_same_asset: Some(true),
            include_identical_sources: Some(true),
            cursor: None,
        })
        .expect("limited similar");
    assert!(first.has_more);
    let cursor = first.next_cursor.expect("cursor");
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::AssetIds,
            Some(&[&c]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let error = expect_api_error(alice.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(a.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        granularity: Some(FindSimilarGranularity::Asset),
        limit: Some(1),
        filters: None,
        preview: None,
        exclude_same_asset: Some(true),
        include_identical_sources: Some(true),
        cursor: Some(cursor),
    }));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("invalid_cursor"));
}
