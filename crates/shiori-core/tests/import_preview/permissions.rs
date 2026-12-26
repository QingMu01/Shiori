use super::support::*;
use super::*;

#[test]
fn import_permissions_draft_isolation_and_validation() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);

    // Session A with full content write can import; session B cannot see draft
    // or previews.
    let session_a = issue_session(&mut admin, "import-a", CapabilityTier::FullContentWrite);
    let session_b = issue_session(&mut admin, "import-b", CapabilityTier::FullContentWrite);
    let read_only = issue_session(&mut admin, "ro", CapabilityTier::ReadOnly);
    let mut a = ApiClient::connect_data(&runtime, &session_a.token).unwrap();
    let mut b = ApiClient::connect_data(&runtime, &session_b.token).unwrap();
    let mut ro = ApiClient::connect_data(&runtime, &read_only.token).unwrap();

    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::A)],
    };
    let denied = expect_api_error(ro.assets_import_plan(
        &ImportPlanParams {
            root_id: Some(root_id.clone()),
            manifest: manifest.clone(),
            upload_id: None,
            preview_options: None,
        },
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);

    let plan = a
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: manifest.clone(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("session plan");
    let dpv = plan.items[0].draft.as_ref().unwrap().draft_previews[0]
        .preview_id
        .clone();
    // Same session can read draft preview; other session and admin cannot.
    a.previews_read(&PreviewReadParams {
        preview_id: dpv.clone(),
        max_size: None,
    })
    .expect("creator reads draft preview");
    let other = expect_api_error(b.previews_read(&PreviewReadParams {
        preview_id: dpv.clone(),
        max_size: None,
    }));
    assert_eq!(other.code, ErrorCode::NotFound);
    let admin_read = expect_api_error(admin.previews_read(&PreviewReadParams {
        preview_id: dpv.clone(),
        max_size: None,
    }));
    assert_eq!(admin_read.code, ErrorCode::NotFound);
    let other_commit = expect_api_error(b.assets_import_commit(
        &ImportCommitParams {
            draft_id: plan.draft_id.clone(),
        },
        None,
    ));
    assert_eq!(other_commit.code, ErrorCode::NotFound);
    let commit = a
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            None,
        )
        .expect("session commit");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(job.owner.kind, shiori_api::JobOwnerKind::Session);
    assert_eq!(
        job.owner.session_id.as_deref(),
        Some(session_a.session.session_id.as_str())
    );
    assert!(!job.library_visible);
    // Owner sees job; other session does not; admin sees all.
    a.jobs_get(&GetJobParams {
        job_id: commit.job_id.clone(),
    })
    .expect("owner sees job");
    let hidden = expect_api_error(b.jobs_get(&GetJobParams {
        job_id: commit.job_id.clone(),
    }));
    assert_eq!(hidden.code, ErrorCode::NotFound);
    admin
        .jobs_get(&GetJobParams {
            job_id: commit.job_id.clone(),
        })
        .expect("admin sees job");

    // Empty draft (all failed) returns draft_empty on commit.
    let bad_manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::A)], // A grid on D-sized? use missing file instead
    };
    let mut missing_item = bad_manifest.clone();
    missing_item.items[0].source = "missing/nope.png".to_string();
    let failed_plan = a
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: missing_item,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan with failed item");
    assert_eq!(failed_plan.status, shiori_api::BatchStatus::Failed);
    assert_eq!(
        failed_plan.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let empty = expect_api_error(a.assets_import_commit(
        &ImportCommitParams {
            draft_id: failed_plan.draft_id.clone(),
        },
        None,
    ));
    assert_eq!(empty.code, ErrorCode::InvalidRequest);
    assert_eq!(
        empty.details.get("reason").and_then(Value::as_str),
        Some("draft_empty")
    );

    // Expired draft returns draft_expired for its owner.
    let exp_plan = a
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: manifest.clone(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan for expiry");
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE import_drafts SET expires_epoch = 1 WHERE draft_id = ?1",
            rusqlite::params![exp_plan.draft_id],
        )
        .unwrap();
    }
    let expired = expect_api_error(
        a.previews_read(&PreviewReadParams {
            preview_id: exp_plan.items[0].draft.as_ref().unwrap().draft_previews[0]
                .preview_id
                .clone(),
            max_size: None,
        }),
    );
    assert_eq!(expired.code, ErrorCode::NotFound);
    assert_eq!(
        expired.details.get("reason").and_then(Value::as_str),
        Some("draft_expired")
    );
    let expired_commit = expect_api_error(a.assets_import_commit(
        &ImportCommitParams {
            draft_id: exp_plan.draft_id,
        },
        None,
    ));
    assert_eq!(expired_commit.code, ErrorCode::NotFound);
    assert_eq!(
        expired_commit.details.get("reason").and_then(Value::as_str),
        Some("draft_expired")
    );

    // Request-level validation.
    let empty_items = expect_api_error(admin.call_value(
        "assets.import.plan",
        json!({"root_id": root_id, "manifest": {"items": []}}),
        None,
    ));
    assert_eq!(empty_items.code, ErrorCode::InvalidRequest);
    assert_eq!(
        empty_items.details.get("reason").and_then(Value::as_str),
        Some("empty_batch")
    );
    let unknown = expect_api_error(admin.call_value(
        "assets.import.plan",
        json!({"root_id": root_id, "manifest": {"items": [{"source": "a/upward_burst.png", "bogus": 1}]}}),
        None,
    ));
    assert_eq!(unknown.code, ErrorCode::InvalidRequest);
    assert_eq!(
        unknown.details.get("reason").and_then(Value::as_str),
        Some("unknown_field")
    );
    let unknown_root = expect_api_error(admin.assets_import_plan(
        &ImportPlanParams {
            root_id: Some(uuid::Uuid::new_v4().to_string()),
            manifest: manifest.clone(),
            upload_id: None,
            preview_options: None,
        },
        None,
    ));
    assert_eq!(unknown_root.code, ErrorCode::NotFound);

    // Per-item safety failures.
    let mut items = Vec::new();
    for source in ["../outside.png", "/etc/passwd", "a/missing.png"] {
        let mut item = samples::sample_manifest_item(SampleCode::A);
        item.source = source.to_string();
        items.push(item);
    }
    let plan_safety = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan safety");
    assert_eq!(
        plan_safety.items[0].error.as_ref().unwrap().code,
        ErrorCode::OutOfScope
    );
    assert_eq!(
        plan_safety.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("source_outside_root")
    );
    assert_eq!(
        plan_safety.items[1].error.as_ref().unwrap().code,
        ErrorCode::OutOfScope
    );
    assert_eq!(
        plan_safety.items[2].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    // Metadata validation is per-item.
    let mut meta_item = samples::sample_manifest_item(SampleCode::D);
    meta_item.metadata = Some(shiori_api::MetadataFields {
        title: Some("x".repeat(300)),
        ..Default::default()
    });
    let plan_meta = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![meta_item],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan metadata");
    assert_eq!(plan_meta.status, shiori_api::BatchStatus::Failed);
    assert_eq!(
        plan_meta.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );

    proc.stop();
}
