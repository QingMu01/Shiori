use super::support::*;
use super::*;

#[test]
fn collaboration_end_to_end_cursor_actor_approval_export_restore_epoch() {
    let mut ws = Workspace::start();
    ws.write("a.png", &texture_png(16, 8));
    ws.write("b.png", &texture_png(16, 8));
    let (asset_a, _va) = import_one(&mut ws, frame_item("a.png", "e2ealpha", 12.0));
    let (asset_b, _vb) = import_one(&mut ws, metadata_item("b.png", "e2ebeta", vec![]));
    let (h1_id, _h1_token, mut h1) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "e2e-h1",
        CapabilityTier::FullContentWrite,
        "desktop-h1",
    );
    let (h2_id, h2_token, mut h2) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "e2e-h2",
        CapabilityTier::MetadataWrite,
        "desktop-h2",
    );
    let (ai1_id, ai1_token, mut ai1) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "e2e-ai1",
        CapabilityTier::FullContentWrite,
        "agent-ai1",
    );
    let (ai2_id, ai2_token, mut ai2) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "e2e-ai2",
        CapabilityTier::ReadOnly,
        "agent-ai2",
    );
    let _ = h1_id;

    // H2 and AI2 read their cursor, then "disconnect".
    let (h2_initial, h2_cursor, _) = read_events(&mut h2, 0);
    let h2_epoch = 0;
    assert_eq!(h2_epoch, 0);
    assert!(
        h2_initial
            .iter()
            .any(|event| event.event_type == "asset.created")
    );
    let (_ai2_events, ai2_cursor, _) = read_events(&mut ai2, 0);
    drop(h2);
    drop(ai2);

    // AI1 searches and keeps an ordered candidate set.
    let search = ai1
        .assets_search(&SearchParams {
            query: Some("e2ealpha".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search");
    assert!(search.items.iter().any(|card| card.asset_id == asset_a));
    let candidates = ai1
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("e2e order".to_string()),
                capacity: Some(10),
                ttl_seconds: Some(3600),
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
            },
            Some("e2e-candidates"),
        )
        .expect("candidates create");
    assert_eq!(candidates.count, 2);

    // Playback semantics: H1 edits v1 -> v2; AI1 merges based on v1 -> v3.
    let set = h1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_a.clone(),
                expected_version: _va.clone(),
                frame_structure: grid_spec(24.0),
                dry_run: None,
            },
            None,
        )
        .expect("frame set");
    let v2 = set.current_version_id.clone();
    let frame_merge = ai1
        .assets_merge_frame_structure(
            &merge_frame_params(
                &asset_a,
                &_va,
                &v2,
                grid_spec(30.0),
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
                false,
            ),
            Some("e2e-frame-merge"),
        )
        .expect("frame merge");
    let v3 = frame_merge.version_id.clone().expect("v3");

    // Annotation conflict and merge.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_a.clone(),
                expected_metadata_revision: 1,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    title: Some("H1 title".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("h1 update");
    let merged = ai1
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_a,
                1,
                2,
                json!({"title": "AI title", "summary": "AI summary"}),
                Some(json!([{"field": "title", "decision": "current"}])),
                false,
            ),
            Some("e2e-meta-merge"),
        )
        .expect("metadata merge");
    assert_eq!(merged.revision, Some(3));

    // Approval: restricted notes update by AI1, approved by admin, retried.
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
    let denied_update = ai1
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_a.clone(),
                    expected_metadata_revision: 3,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("AI notes".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update attempt");
    assert!(!denied_update.items[0].ok);
    let approval_error = denied_update.items[0]
        .error
        .as_ref()
        .expect("restricted error");
    assert_eq!(approval_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        detail_str(approval_error, "reason"),
        Some("field_restricted")
    );
    assert_eq!(approval_error.details["approval_required"], json!(true));
    let approval_id = approval_error.details["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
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
    let approved_update = ai1
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: Some(approval_id.clone()),
                items: vec![UpdateMetadataItem {
                    asset_id: asset_a.clone(),
                    expected_metadata_revision: 3,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("AI notes".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("e2e-ai-notes"),
        )
        .expect("approved update");
    assert_eq!(approved_update.items[0].metadata_revision, Some(4));

    // Export delivery.
    let export_dir = ws._tmp.path().join("e2e-export");
    fs::create_dir_all(&export_dir).expect("export dir");
    let export = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_dir.to_string_lossy().into_owned(),
                relative_dir: Some("e2e".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_a.clone(),
                    version_id: None,
                }],
            },
            Some("e2e-export"),
        )
        .expect("export submit");
    let export_job = ws.wait_job(&export.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");

    // Trash and restore B while H2/AI2 are disconnected.
    let _ = h2_token;
    let trash = h1
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_b.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash b");
    assert!(trash.items[0].applied);
    let restore = ws
        .admin
        .assets_restore(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_b.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore b");
    assert!(restore.items[0].applied);

    // Restrict AI2 to asset A only; its cursor reconnect must not expose B.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "e2e-ai2".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_a.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("ai2 rule");

    // Revoke AI1; its token stops working while others continue.
    ws.admin
        .admin_session_revoke(&RevokeSessionParams { session_id: ai1_id }, None)
        .expect("revoke ai1");
    let ai1_denied = expect_api_error(ai1.assets_get(&AssetsGetParams {
        items: vec![AssetGetRequest {
            asset_id: asset_a.clone(),
            version_id: None,
        }],
        include_suggestions: None,
    }));
    assert_eq!(ai1_denied.code, ErrorCode::Unauthenticated);
    assert_eq!(detail_str(&ai1_denied, "reason"), Some("session_revoked"));
    let _ = ai1_token;

    let _ = h2_id;
    let _ = ai2_id;
    collaboration_reconnect_and_restore(
        &mut ws,
        h2_token,
        ai2_token,
        h2_cursor,
        ai2_cursor,
        asset_a,
        asset_b,
        approval_id,
        export.delivery_id.clone(),
        v3,
    );
}

#[allow(clippy::too_many_arguments)]
fn collaboration_reconnect_and_restore(
    ws: &mut Workspace,
    h2_token: String,
    ai2_token: String,
    h2_cursor: u64,
    ai2_cursor: u64,
    asset_a: String,
    asset_b: String,
    approval_id: String,
    export_delivery_id: String,
    effect_v3: String,
) {
    // Reconnect H2 using its stored token and drain the increment from cursor.
    let mut h2_reconnected =
        ApiClient::connect_data(&ws.runtime, h2_token.clone()).expect("reconnect h2");
    let (h2_increment, _cursor, _) = {
        let mut page_cursor = h2_cursor;
        let mut all = Vec::new();
        loop {
            let page = h2_reconnected
                .events_watch(&EventsWatchParams {
                    after_seq: Some(page_cursor),
                    limit: Some(100),
                    timeout_ms: Some(0),
                })
                .expect("h2 watch increment");
            assert_eq!(page.stream_epoch, 0);
            let has_more = page.has_more;
            let next = page.next_seq;
            all.extend(page.events);
            page_cursor = next;
            if !has_more {
                break;
            }
        }
        (all, page_cursor, 0)
    };
    let mut seqs = HashSet::new();
    let mut last_seq = 0u64;
    for event in &h2_increment {
        assert!(event.seq > h2_cursor);
        assert!(seqs.insert(event.seq), "duplicate event {}", event.seq);
        assert!(
            event.seq > last_seq,
            "events not ordered: {last_seq} -> {}",
            event.seq
        );
        last_seq = event.seq;
    }
    let types: BTreeSet<&str> = h2_increment
        .iter()
        .map(|event| event.event_type.as_str())
        .collect();
    for expected in [
        "asset.metadata_updated",
        "asset.metadata_merged",
        "asset.version_created",
        "asset.frame_structure_merged",
        "approval.requested",
        "approval.decided",
        "approval.executed",
        "export.delivered",
        "asset.trashed",
        "asset.restored",
        "session.changed",
    ] {
        assert!(types.contains(expected), "missing {expected} in {types:?}");
    }
    assert!(h2_increment.iter().any(|event| {
        event.event_type == "asset.metadata_merged"
            && event.data["asset_id"] == json!(asset_a)
            && event.data["actor"]["principal_id"] == json!("e2e-ai1")
    }));
    assert!(h2_increment.iter().any(|event| {
        event.event_type == "approval.decided"
            && event.data["approval_id"] == json!(approval_id)
            && event.data["actor"]["principal_id"] == json!("local-admin")
    }));
    assert!(h2_increment.iter().any(|event| {
        event.event_type == "export.delivered"
            && event.data["actor"]["principal_id"] == json!("local-admin")
            && event.data["actor"]["adapter"] == json!("admin")
    }));

    // Reconnect AI2: its restricted scope hides asset B events.
    let mut ai2_reconnected =
        ApiClient::connect_data(&ws.runtime, ai2_token).expect("reconnect ai2");
    let mut ai2_increment = Vec::new();
    let mut ai2_page_cursor = ai2_cursor;
    loop {
        let page = ai2_reconnected
            .events_watch(&EventsWatchParams {
                after_seq: Some(ai2_page_cursor),
                limit: Some(100),
                timeout_ms: Some(0),
            })
            .expect("ai2 watch increment");
        let has_more = page.has_more;
        let next = page.next_seq;
        ai2_increment.extend(page.events);
        ai2_page_cursor = next;
        if !has_more {
            break;
        }
    }
    assert!(
        ai2_increment
            .iter()
            .all(|event| event.data.get("asset_id") != Some(&json!(asset_b))),
        "AI2 saw hidden asset B events"
    );
    assert!(ai2_increment.iter().any(|event| {
        event.event_type == "asset.metadata_merged" && event.data["asset_id"] == json!(asset_a)
    }));

    // Final view matches Core authority.
    let view_a = h2_reconnected
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("h2 get a")
        .items[0]
        .asset
        .clone()
        .expect("asset a");
    assert_eq!(view_a.current_version_id, effect_v3);
    assert_eq!(view_a.metadata_revision, 4);
    assert_eq!(view_a.metadata.fields.title.as_deref(), Some("H1 title"));
    assert_eq!(view_a.metadata.fields.notes.as_deref(), Some("AI notes"));
    assert_eq!(view_a.version.sequences[0].fps, Some(30.0));
    let view_b = h2_reconnected
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_b.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("h2 get b")
        .items[0]
        .asset
        .clone()
        .expect("asset b");
    assert_eq!(view_b.lifecycle.status, LifecycleState::Active);
    assert_eq!(view_b.placement.path, "/");
    let audits = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(200),
            asset_id: Some(asset_a.clone()),
            session_id: None,
            command: None,
            result: None,
        })
        .expect("audit a");
    for command in [
        "assets.update_metadata",
        "assets.merge_metadata",
        "assets.set_frame_structure",
        "assets.merge_frame_structure",
    ] {
        assert!(
            audits.events.iter().any(|event| event.command == command),
            "missing audit {command}"
        );
    }
    let decisions = ws
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(asset_a.clone()),
            kind: None,
            limit: Some(50),
            cursor: None,
        })
        .expect("decisions");
    assert_eq!(decisions.decisions.len(), 2);
    let deliveries = ws
        .admin
        .deliveries_list(&DeliveriesListParams {
            limit: Some(10),
            cursor: None,
            status: None,
        })
        .expect("deliveries");
    assert!(
        deliveries
            .deliveries
            .iter()
            .any(|delivery| delivery.delivery_id == export_delivery_id)
    );

    // Backup, restore to a new library and start a fresh Core: epoch changes,
    // sessions are revoked, events/audit/decisions/deliveries are preserved.
    let backup_parent = ws._tmp.path().join("e2e-backups");
    fs::create_dir_all(&backup_parent).expect("backup parent");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("e2e").to_string_lossy().into_owned(),
            },
            Some("e2e-backup"),
        )
        .expect("backup");
    let latest_before_restore = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("latest")
        .latest_seq;
    let restored_target = ws._tmp.path().join("e2e-restored");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restored_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("e2e-restore"),
        )
        .expect("restore");
    assert_eq!(restored.library_schema_version, 23);
    ws.stop();
    let restored_runtime = ws._tmp.path().join("e2e-restored-runtime");
    let restored_log = ws._tmp.path().join("e2e-restored.log");
    let envs = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
    ];
    let (mut restored_proc, mut restored_admin) =
        start_core(&restored_target, &restored_runtime, &restored_log, &envs);
    let reopened = ApiClient::open_session(
        &restored_runtime,
        &OpenSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Human,
                id: "e2e-reopened".to_string(),
                display_name: None,
            },
            adapter: "desktop-reopen".to_string(),
            client_name: None,
        },
    )
    .expect("reopen session")
    .token;
    let mut reopened_client =
        ApiClient::connect_data(&restored_runtime, reopened).expect("restored data");
    // Old token is no longer valid after restore.
    let mut old_client =
        ApiClient::connect_data(&restored_runtime, h2_token).expect("old token connection");
    let old_error = expect_api_error(old_client.session_info());
    assert_eq!(old_error.code, ErrorCode::Unauthenticated);
    assert_eq!(detail_str(&old_error, "reason"), Some("session_revoked"));
    let page = reopened_client
        .events_watch(&EventsWatchParams {
            after_seq: Some(h2_cursor),
            limit: Some(100),
            timeout_ms: Some(0),
        })
        .expect("restored watch");
    assert_eq!(page.stream_epoch, 1, "restore bumps stream epoch");
    assert!(page.latest_seq > latest_before_restore);
    let restored_events = read_events(&mut restored_admin, 0).0;
    assert!(restored_events.iter().any(|event| {
        event.event_type == "library.restored" && event.seq == latest_before_restore + 1
    }));
    let view_a = reopened_client
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("restored get a")
        .items[0]
        .asset
        .clone()
        .expect("asset a");
    assert_eq!(view_a.current_version_id, effect_v3);
    assert_eq!(view_a.metadata_revision, 4);
    assert_eq!(view_a.metadata.fields.title.as_deref(), Some("H1 title"));
    let restored_decisions = restored_admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(asset_a.clone()),
            kind: None,
            limit: Some(50),
            cursor: None,
        })
        .expect("restored decisions");
    assert_eq!(restored_decisions.decisions.len(), 2);
    let restored_audits = restored_admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(200),
            asset_id: Some(asset_a.clone()),
            session_id: None,
            command: None,
            result: None,
        })
        .expect("restored audit");
    assert!(
        restored_audits
            .events
            .iter()
            .any(|event| event.command == "assets.merge_metadata")
    );
    let restored_deliveries = restored_admin
        .deliveries_list(&DeliveriesListParams {
            limit: Some(10),
            cursor: None,
            status: None,
        })
        .expect("restored deliveries");
    assert!(
        restored_deliveries
            .deliveries
            .iter()
            .any(|delivery| delivery.delivery_id == export_delivery_id)
    );
    restored_proc.stop();
}
