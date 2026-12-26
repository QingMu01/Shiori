use super::support::*;
use super::*;

#[test]
fn field_policies_controlled_terms_jobs_list_and_audit_read() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut session = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-audit",
        CapabilityTier::FullContentWrite,
    );

    let policies = admin.admin_field_policy_list().expect("field policy list");
    assert_eq!(policies.policies.len(), 10);
    assert_eq!(
        policies
            .policies
            .iter()
            .map(|policy| policy.field.as_str())
            .collect::<Vec<_>>(),
        vec![
            "title",
            "summary",
            "description",
            "category",
            "series",
            "applicable_scenes",
            "avoid_scenes",
            "notes",
            "tags",
            "relations"
        ]
    );
    assert!(
        policies
            .policies
            .iter()
            .all(|policy| policy.mode == FieldPolicyMode::Open)
    );
    let set = admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "series".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![]),
            },
            Some("policy-1"),
        )
        .expect("policy set");
    assert_eq!(set.mode, FieldPolicyMode::Restricted);
    assert!(set.allowed_kinds.is_empty());
    let replay = admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "series".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![]),
            },
            Some("policy-1"),
        )
        .expect("policy replay");
    assert_eq!(replay.updated_at, set.updated_at);
    let bad = expect_api_error(admin.admin_field_policy_set(
        &FieldPolicySetParams {
            field: "series".to_string(),
            mode: FieldPolicyMode::Open,
            allowed_kinds: Some(vec![FieldSourceKind::Ai]),
        },
        None,
    ));
    assert_eq!(bad.details["reason"], "not_allowed");
    let unknown = expect_api_error(admin.admin_field_policy_get(&GetFieldPolicyParams {
        field: "collections".to_string(),
    }));
    assert_eq!(unknown.details["reason"], "unknown_field");

    admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    let terms = admin.admin_controlled_terms_list().expect("terms");
    assert!(terms.terms.iter().any(|term| term.canonical == "灰白"));
    let updated_term = admin
        .admin_controlled_terms_set(
            &ControlledTermSetParams {
                canonical: "受击反馈".to_string(),
                aliases: vec!["hit feedback".to_string(), "impact feedback".to_string()],
            },
            Some("term-1"),
        )
        .expect("term set");
    assert_eq!(updated_term.term.canonical, "受击反馈");
    let conflict = expect_api_error(admin.admin_controlled_terms_set(
        &ControlledTermSetParams {
            canonical: "新词".to_string(),
            aliases: vec!["gray".to_string()],
        },
        None,
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(conflict.details["canonical"], "灰白");
    let invalid_alias = expect_api_error(admin.admin_controlled_terms_set(
        &ControlledTermSetParams {
            canonical: "新词".to_string(),
            aliases: vec!["新词".to_string()],
        },
        None,
    ));
    assert_eq!(invalid_alias.code, ErrorCode::InvalidRequest);
    let db = open_db(&workspace.library);
    let reconcile: String = db
        .query_row(
            "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reconcile, "true");
    admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let reconcile: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if reconcile != "true" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "search index reconcile did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // Import a private session job and a public admin job.
    let admin_job = {
        let plan = admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id.clone()),
                    manifest: ImportManifest {
                        items: vec![ImportManifestItem {
                            source: SampleCode::D.relative_path().to_string(),
                            files: None,
                            metadata: Some(MetadataFields::default()),
                            frame_structure: Some(single_structure()),
                            placement: None,
                        }],
                    },
                    upload_id: None,
                    preview_options: None,
                },
                None,
            )
            .expect("plan");
        let commit = admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id,
                },
                None,
            )
            .expect("commit");
        wait_job(&mut admin, &commit.job_id);
        commit.job_id
    };
    let session_job = {
        let session_plan = session
            .client
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id.clone()),
                    manifest: ImportManifest {
                        items: vec![ImportManifestItem {
                            source: SampleCode::A.relative_path().to_string(),
                            files: None,
                            metadata: Some(MetadataFields::default()),
                            frame_structure: Some(single_structure()),
                            placement: None,
                        }],
                    },
                    upload_id: None,
                    preview_options: None,
                },
                None,
            )
            .expect("session plan");
        // A session-owned draft is not visible to admin; commit with the same session.
        let commit = session
            .client
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: session_plan.draft_id,
                },
                None,
            )
            .expect("session commit");
        wait_job(&mut admin, &commit.job_id);
        commit.job_id
    };
    let mut other = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-other",
        CapabilityTier::ReadOnly,
    );

    let all = admin
        .jobs_list(&JobsListParams::default())
        .expect("admin jobs list");
    assert_eq!(all.jobs.len(), 2);
    assert!(all.jobs.iter().any(|job| job.job_id == admin_job));
    assert!(all.jobs.iter().any(|job| job.job_id == session_job));
    let visible_to_other = other
        .client
        .jobs_list(&JobsListParams::default())
        .expect("other jobs list");
    assert_eq!(visible_to_other.jobs.len(), 1);
    assert_eq!(visible_to_other.jobs[0].job_id, admin_job);
    let visible_to_session = session
        .client
        .jobs_list(&JobsListParams::default())
        .expect("session jobs list");
    assert_eq!(visible_to_session.jobs.len(), 2);

    let paged = admin
        .jobs_list(&JobsListParams {
            status: None,
            kind: None,
            limit: Some(1),
            cursor: None,
        })
        .expect("jobs page1");
    assert_eq!(paged.jobs.len(), 1);
    assert!(paged.has_more);
    let cursor = paged.next_cursor.clone().expect("cursor");
    let page2 = admin
        .jobs_list(&JobsListParams {
            status: None,
            kind: None,
            limit: Some(1),
            cursor: Some(cursor.clone()),
        })
        .expect("jobs page2");
    assert_eq!(page2.jobs.len(), 1);
    assert_ne!(page2.jobs[0].job_id, paged.jobs[0].job_id);
    let filtered = admin
        .jobs_list(&JobsListParams {
            status: Some(JobStatus::Succeeded),
            kind: Some(JobKind::ImportCommit),
            limit: None,
            cursor: None,
        })
        .expect("jobs filtered");
    assert_eq!(filtered.jobs.len(), 2);
    let bad_cursor = expect_api_error(admin.jobs_list(&JobsListParams {
        status: Some(JobStatus::Succeeded),
        kind: None,
        limit: Some(1),
        cursor: Some(cursor.clone()),
    }));
    assert_eq!(bad_cursor.details["reason"], "invalid_cursor");
    let bad_limit = expect_api_error(admin.jobs_list(&JobsListParams {
        status: None,
        kind: None,
        limit: Some(0),
        cursor: None,
    }));
    assert_eq!(bad_limit.code, ErrorCode::InvalidRequest);

    // Perform a metadata write as the AI session, then read audit events.
    // Find one imported asset via search.
    let search = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search");
    let asset_id = search.items[0].asset_id.clone();
    let asset_rev = get_asset(&mut admin, &asset_id).metadata.revision;
    session
        .client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset_id,
                    asset_rev,
                    MetadataPatch {
                        summary: Some("审计摘要".to_string()),
                        ..MetadataPatch::default()
                    },
                )],
            },
            Some("audit-write"),
        )
        .expect("session write");

    let by_asset = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            ..AuditReadParams::default()
        })
        .expect("audit by asset");
    assert!(!by_asset.events.is_empty());
    assert!(
        by_asset
            .events
            .iter()
            .all(|event| event.resource.as_deref() == Some(&format!("asset:{asset_id}")))
    );
    assert!(by_asset.events.iter().any(|event| {
        event.command == "assets.update_metadata"
            && event.session_id.as_deref() == Some(session.session_id.as_str())
            && event
                .principal
                .as_ref()
                .is_some_and(|principal| principal.kind == ActorKind::Ai)
    }));
    let by_session = admin
        .admin_audit_read(&AuditReadParams {
            session_id: Some(session.session_id.clone()),
            command: Some("assets.update_metadata".to_string()),
            result: Some(AuditOutcome::Ok),
            ..AuditReadParams::default()
        })
        .expect("audit by session");
    assert_eq!(by_session.events.len(), 1);
    let event = &by_session.events[0];
    assert_eq!(event.command, "assets.update_metadata");
    assert_eq!(event.result, AuditOutcome::Ok);
    assert_eq!(event.detail["changed_fields"], json!(["summary"]));
    let detail_text = serde_json::to_string(&event.detail).unwrap();
    assert!(!detail_text.contains("审计摘要"));

    let paged_audit = admin
        .admin_audit_read(&AuditReadParams {
            limit: Some(1),
            ..AuditReadParams::default()
        })
        .expect("audit page");
    assert_eq!(paged_audit.events.len(), 1);
    assert!(paged_audit.has_more);
    let next = admin
        .admin_audit_read(&AuditReadParams {
            after_seq: Some(paged_audit.next_seq),
            limit: Some(1),
            ..AuditReadParams::default()
        })
        .expect("audit next");
    assert_eq!(next.events.len(), 1);
    assert!(next.events[0].seq > paged_audit.events[0].seq);

    let read_audits = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.audit.read".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit read audits");
    assert!(!read_audits.events.is_empty());
    assert!(read_audits.events.iter().all(|event| {
        event.principal.as_ref().is_some_and(|principal| {
            principal.kind == ActorKind::Human && principal.id == "local-admin"
        })
    }));
    assert!(read_audits.events[0].detail.get("returned").is_some());
    assert!(read_audits.events[0].detail.get("events").is_none());

    proc.stop();
}

// ---------------------------------------------------------------------------
// tag promotion, suggestions and version invalidation
// ---------------------------------------------------------------------------
