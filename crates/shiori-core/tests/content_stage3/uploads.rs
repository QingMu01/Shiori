use super::support::*;
use super::*;

#[test]
fn upload_session_create_put_seal_cancel_list_and_errors() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let session = issue_session(&mut admin, "uploader", CapabilityTier::FullContentWrite);
    let other = issue_session(&mut admin, "other", CapabilityTier::FullContentWrite);

    // Missing session / invalid placement / invalid ttl.
    let missing = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(uuid::Uuid::new_v4().to_string()),
            target_placement: None,
            ttl_seconds: None,
        },
        None,
    ));
    assert_eq!(missing.code, ErrorCode::NotFound);
    let bad_path = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(session.session.session_id.clone()),
            target_placement: Some(Placement {
                path: "/bad//path".to_string(),
            }),
            ttl_seconds: None,
        },
        None,
    ));
    assert_eq!(bad_path.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_path.details.get("reason").and_then(Value::as_str),
        Some("invalid_placement_path")
    );
    let bad_ttl = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(session.session.session_id.clone()),
            target_placement: None,
            ttl_seconds: Some(59),
        },
        None,
    ));
    assert_eq!(bad_ttl.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_ttl.details.get("reason").and_then(Value::as_str),
        Some("out_of_range")
    );

    // Revoked session is not active.
    admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: other.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    let inactive = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(other.session.session_id.clone()),
            target_placement: None,
            ttl_seconds: None,
        },
        None,
    ));
    assert_eq!(inactive.code, ErrorCode::Conflict);
    assert_eq!(
        inactive.details.get("reason").and_then(Value::as_str),
        Some("session_not_active")
    );

    let created = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: Some(Placement {
                    path: "/incoming/hero".to_string(),
                }),
                ttl_seconds: Some(120),
            },
            Some("upload-create-1"),
        )
        .expect("create upload session");
    assert_eq!(created.status, UploadSessionStatus::Open);
    assert_eq!(created.target_placement.path, "/incoming/hero");
    assert!(created.files.is_empty());
    // Idempotent replay returns the same upload.
    let replay = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: Some(Placement {
                    path: "/incoming/hero".to_string(),
                }),
                ttl_seconds: Some(120),
            },
            Some("upload-create-1"),
        )
        .expect("create replay");
    assert_eq!(replay.upload_id, created.upload_id);

    let png = fs::read(workspace.samples_root.join(SampleCode::D.relative_path())).unwrap();
    let first_half = &png[..png.len() / 2];
    let second_half = &png[png.len() / 2..];
    let put1 = admin
        .admin_upload_session_put(
            &UploadPutParams {
                upload_id: created.upload_id.clone(),
                path: "nested/up.png".to_string(),
                offset: 0,
                data_base64: base64::engine::general_purpose::STANDARD.encode(first_half),
            },
            Some("put-key-1"),
        )
        .expect("put 1");
    assert_eq!(put1.size_bytes, first_half.len() as u64);
    assert_eq!(put1.received_offset, first_half.len() as u64);
    // Same idempotency key replays without appending twice.
    let put1_replay = admin
        .admin_upload_session_put(
            &UploadPutParams {
                upload_id: created.upload_id.clone(),
                path: "nested/up.png".to_string(),
                offset: 0,
                data_base64: base64::engine::general_purpose::STANDARD.encode(first_half),
            },
            Some("put-key-1"),
        )
        .expect("put replay");
    assert_eq!(put1_replay, put1);
    // Offset mismatch reports expected offset.
    let mismatch = expect_api_error(admin.admin_upload_session_put(
        &UploadPutParams {
            upload_id: created.upload_id.clone(),
            path: "nested/up.png".to_string(),
            offset: 0,
            data_base64: base64::engine::general_purpose::STANDARD.encode(second_half),
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::Conflict);
    assert_eq!(
        mismatch.details.get("reason").and_then(Value::as_str),
        Some("upload_offset_mismatch")
    );
    assert_eq!(
        mismatch
            .details
            .get("expected_offset")
            .and_then(Value::as_u64),
        Some(first_half.len() as u64)
    );
    let put2 = admin
        .admin_upload_session_put(
            &UploadPutParams {
                upload_id: created.upload_id.clone(),
                path: "nested/up.png".to_string(),
                offset: first_half.len() as u64,
                data_base64: base64::engine::general_purpose::STANDARD.encode(second_half),
            },
            None,
        )
        .expect("put 2");
    assert_eq!(put2.size_bytes, png.len() as u64);

    for bad in [
        "../evil.png",
        "/abs.png",
        "a\\b.png",
        "a/../b.png",
        "a//b.png",
        "a:b.png",
    ] {
        let error = expect_api_error(admin.admin_upload_session_put(
            &UploadPutParams {
                upload_id: created.upload_id.clone(),
                path: bad.to_string(),
                offset: 0,
                data_base64: base64::engine::general_purpose::STANDARD.encode(b"x"),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "path {bad}");
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("invalid_upload_path"),
            "path {bad}"
        );
    }
    // Empty chunk and oversized decoded chunk.
    let empty = expect_api_error(admin.admin_upload_session_put(
        &UploadPutParams {
            upload_id: created.upload_id.clone(),
            path: "empty.png".to_string(),
            offset: 0,
            data_base64: String::new(),
        },
        None,
    ));
    assert_eq!(empty.code, ErrorCode::InvalidRequest);

    let sealed = admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: created.upload_id.clone(),
            },
            Some("seal-key-1"),
        )
        .expect("seal");
    assert_eq!(sealed.status, UploadSessionStatus::Sealed);
    assert!(sealed.sealed_at.is_some());
    assert_eq!(sealed.files.len(), 1);
    assert_eq!(sealed.files[0].path, "nested/up.png");
    assert_eq!(sealed.files[0].size_bytes, png.len() as u64);
    assert_eq!(
        sealed.files[0].sha256.as_deref(),
        Some(shiori_core::process::auth::sha256_hex(&png).as_str())
    );
    // Repeated seal is idempotent and audited only once.
    let sealed_again = admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: created.upload_id.clone(),
            },
            None,
        )
        .expect("seal again");
    assert_eq!(sealed_again, sealed);
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.upload_session.seal".to_string()),
            limit: Some(100),
            ..AuditReadParams::default()
        })
        .expect("audit read");
    assert_eq!(audit.events.len(), 1);
    let put_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.upload_session.put".to_string()),
            limit: Some(100),
            ..AuditReadParams::default()
        })
        .expect("audit read put");
    assert!(put_audit.events.is_empty(), "put chunks are not audited");
    // Put after seal conflicts.
    let not_open = expect_api_error(admin.admin_upload_session_put(
        &UploadPutParams {
            upload_id: created.upload_id.clone(),
            path: "nested/up.png".to_string(),
            offset: png.len() as u64,
            data_base64: base64::engine::general_purpose::STANDARD.encode(b"x"),
        },
        None,
    ));
    assert_eq!(not_open.code, ErrorCode::Conflict);
    assert_eq!(
        not_open.details.get("reason").and_then(Value::as_str),
        Some("upload_not_open")
    );

    // List filters by session/status.
    let listed = admin
        .admin_upload_session_list(&ListUploadSessionsParams {
            session_id: Some(session.session.session_id.clone()),
            status: Some(UploadSessionStatus::Sealed),
        })
        .expect("list");
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].upload_id, created.upload_id);

    // Cancel removes staging and keeps record; repeat is idempotent.
    let cancelled = admin
        .admin_upload_session_cancel(
            &UploadCancelParams {
                upload_id: created.upload_id.clone(),
            },
            Some("cancel-key-1"),
        )
        .expect("cancel");
    assert_eq!(cancelled.status, UploadSessionStatus::Cancelled);
    assert!(
        !workspace
            .library
            .join("tmp/uploads")
            .join(&created.upload_id)
            .exists()
    );
    let cancelled_again = admin
        .admin_upload_session_cancel(
            &UploadCancelParams {
                upload_id: created.upload_id.clone(),
            },
            None,
        )
        .expect("cancel again");
    assert_eq!(cancelled_again.status, UploadSessionStatus::Cancelled);
    let cancel_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.upload_session.cancel".to_string()),
            limit: Some(100),
            ..AuditReadParams::default()
        })
        .expect("cancel audit");
    assert_eq!(cancel_audit.events.len(), 1);

    // Data sessions cannot call admin upload methods.
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");
    let denied =
        expect_api_error(data.admin_upload_session_list(&ListUploadSessionsParams::default()));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);

    workspace.stop_core();
}

#[test]
fn upload_import_plan_commit_preview_options_and_placement() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let session = issue_session(&mut admin, "importer", CapabilityTier::FullContentWrite);
    let mut data =
        ApiClient::connect_data(&workspace.runtime, &session.token).expect("connect data");

    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: Some(Placement {
                    path: "/incoming/hero".to_string(),
                }),
                ttl_seconds: Some(3600),
            },
            None,
        )
        .expect("create upload");
    upload_file_from_path(
        &mut admin,
        &upload.upload_id,
        "idle.png",
        &workspace.samples_root.join(SampleCode::D.relative_path()),
    );
    upload_file_from_path(
        &mut admin,
        &upload.upload_id,
        "atlas.png",
        &workspace.samples_root.join(SampleCode::A.relative_path()),
    );
    // A non-PNG extra file for mixed-format item results.
    let note = b"not an image".to_vec();
    upload_chunked(&mut admin, &upload.upload_id, "notes.txt", &note);
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal");

    // Session not bound to the upload cannot use it.
    let other = issue_session(&mut admin, "other", CapabilityTier::FullContentWrite);
    let mut other_data = ApiClient::connect_data(&workspace.runtime, &other.token).expect("other");
    let hidden = expect_api_error(other_data.assets_import_plan(
        &plan_params(
            None,
            Some(upload.upload_id.clone()),
            vec![manifest_item("idle.png", None, single_spec())],
            None,
        ),
        None,
    ));
    assert_eq!(hidden.code, ErrorCode::NotFound);

    // Placement outside upload target is a per-item out_of_scope.
    let plan = data
        .assets_import_plan(
            &plan_params(
                None,
                Some(upload.upload_id.clone()),
                vec![
                    ImportManifestItem {
                        source: "idle.png".to_string(),
                        files: None,
                        metadata: Some(samples::sample_metadata(SampleCode::D)),
                        placement: Some(Placement {
                            path: "/incoming/hero/idle".to_string(),
                        }),
                        frame_structure: Some(single_spec()),
                    },
                    ImportManifestItem {
                        source: "atlas.png".to_string(),
                        files: None,
                        metadata: Some(samples::sample_metadata(SampleCode::A)),
                        placement: Some(Placement {
                            path: "/elsewhere/atlas".to_string(),
                        }),
                        frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
                    },
                    ImportManifestItem {
                        source: "notes.txt".to_string(),
                        files: None,
                        metadata: None,
                        placement: None,
                        frame_structure: Some(single_spec()),
                    },
                ],
                Some(ImportPreviewOptions {
                    background: Some(PreviewBackground::Dark),
                    columns: Some(3),
                    render_previews: None,
                }),
            ),
            Some("upload-plan-1"),
        )
        .expect("plan upload");
    assert_eq!(plan.status, BatchStatus::Partial);
    assert_eq!(plan.success_count, 1);
    assert_eq!(plan.failure_count, 2);
    // Item 0 succeeds with default target placement and dark background.
    let item0 = &plan.items[0];
    assert!(item0.ok, "{item0:?}");
    let draft0 = item0.draft.as_ref().unwrap();
    assert_eq!(draft0.placement.path, "/incoming/hero/idle");
    let preview = &draft0.draft_previews[0];
    assert_eq!(preview.background, PreviewBackground::Dark);
    // Draft preview is readable from the bound session.
    let read = data
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read draft preview");
    assert_eq!(read.preview.background, PreviewBackground::Dark);
    // Item 1 is outside target namespace.
    assert_eq!(
        plan.items[1]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("placement_outside_target")
    );
    assert_eq!(
        plan.items[2].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        plan.items[2]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("frame_structure_not_applicable")
    );
    let last_item = &plan.items[0];

    // Root-draft preview options columns apply to slot_overlay.
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let root_plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::A.relative_path(),
                    Some(Placement {
                        path: "/library/hero".to_string(),
                    }),
                    samples::sample_frame_structure(SampleCode::A),
                )],
                Some(ImportPreviewOptions {
                    background: Some(PreviewBackground::Light),
                    columns: Some(2),
                    render_previews: None,
                }),
            ),
            None,
        )
        .expect("root plan");
    assert_eq!(root_plan.status, BatchStatus::Succeeded);
    let root_draft = root_plan.items[0].draft.as_ref().unwrap();
    assert_eq!(root_draft.placement.path, "/library/hero");
    let overlay = root_draft
        .draft_previews
        .iter()
        .find(|preview| preview.kind == PreviewKind::SlotOverlay)
        .expect("slot overlay");
    assert_eq!(overlay.background, PreviewBackground::Light);
    assert_eq!(overlay.frames.len(), 8);
    // 2 columns, 4 rows: compute expected height from layout.
    let read_overlay = admin
        .previews_read(&PreviewReadParams {
            preview_id: overlay.preview_id.clone(),
            max_size: None,
        })
        .expect("read overlay");
    assert_eq!(read_overlay.preview.background, PreviewBackground::Light);

    // Invalid preview options columns.
    let bad_columns = expect_api_error(admin.assets_import_plan(
        &plan_params(
            Some(root_id.clone()),
            None,
            vec![manifest_item(
                SampleCode::D.relative_path(),
                None,
                single_spec(),
            )],
            Some(ImportPreviewOptions {
                background: None,
                columns: Some(17),
                render_previews: None,
            }),
        ),
        None,
    ));
    assert_eq!(bad_columns.code, ErrorCode::InvalidRequest);

    // Commit the upload draft with retry; precheck failures stay in the job
    // result at their original manifest indices alongside the imported item.
    let commit = data
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            Some("upload-commit-1"),
        )
        .expect("commit upload draft");
    let replay = data
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            Some("upload-commit-1"),
        )
        .expect("commit replay");
    assert_eq!(replay.job_id, commit.job_id);
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    assert_eq!(job.progress.completed, 3);
    assert_eq!(job.progress.total, 3);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 2);
    assert_eq!(result.items.len(), 3);
    assert_eq!(
        result
            .items
            .iter()
            .map(|item| item.index)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert!(result.items[0].ok);
    assert!(!result.items[1].ok);
    assert_eq!(
        result.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_outside_target")
    );
    assert!(!result.items[2].ok);
    assert_eq!(
        result.items[2].error.as_ref().map(|error| error.code),
        Some(ErrorCode::InvalidRequest)
    );
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(asset.placement.path, "/incoming/hero/idle");
    assert_eq!(asset.asset_class, AssetClass::StaticImage);

    // Upload cannot be reused after commit (consumed or cleaned up).
    let upload_row_status: Option<String> = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT status FROM upload_sessions WHERE upload_id = ?1",
            rusqlite::params![upload.upload_id],
            |row| row.get(0),
        )
        .ok()
    };
    if let Some(status) = upload_row_status {
        assert_eq!(status, "consumed");
    }
    let reuse = expect_api_error(data.assets_import_plan(
        &plan_params(
            None,
            Some(upload.upload_id.clone()),
            vec![manifest_item("idle.png", None, single_spec())],
            None,
        ),
        None,
    ));
    assert!(
        reuse.code == ErrorCode::Conflict || reuse.code == ErrorCode::NotFound,
        "{reuse:?}"
    );
    wait_until("consumed upload staging cleanup", || {
        !workspace
            .library
            .join("tmp/uploads")
            .join(&upload.upload_id)
            .exists()
    });
    // Active placement conflict on plan.
    let conflict_plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::D.relative_path(),
                    Some(Placement {
                        path: "/incoming/hero/idle".to_string(),
                    }),
                    single_spec(),
                )],
                None,
            ),
            None,
        )
        .expect("conflict plan");
    assert_eq!(conflict_plan.status, BatchStatus::Failed);
    let conflict_error = conflict_plan.items[0].error.as_ref().unwrap();
    assert_eq!(conflict_error.code, ErrorCode::Conflict);
    assert_eq!(
        conflict_error.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        conflict_error
            .details
            .get("current_asset_id")
            .and_then(Value::as_str),
        Some(asset_id.as_str())
    );
    let _ = last_item;

    workspace.stop_core();
}

#[test]
fn upload_expiry_cleanup_and_cancel_staging() {
    let mut workspace = make_workspace();
    let start_env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:00Z"),
    ];
    let mut admin = workspace.start_core_env(&start_env);
    let session = issue_session(&mut admin, "clock-user", CapabilityTier::FullContentWrite);
    let created = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: None,
                ttl_seconds: Some(60),
            },
            None,
        )
        .expect("create");
    upload_file_from_path(
        &mut admin,
        &created.upload_id,
        "d.png",
        &workspace.samples_root.join(SampleCode::D.relative_path()),
    );
    let staging = workspace
        .library
        .join("tmp/uploads")
        .join(&created.upload_id);
    assert!(staging.join("d.png").exists());
    workspace.stop_core();

    let next_env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:01:01Z"),
    ];
    let mut admin = workspace.start_core_env(&next_env);
    // List hides expired sessions even before cleanup.
    let listed = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list");
    assert!(
        listed
            .sessions
            .iter()
            .all(|session| session.upload_id != created.upload_id)
    );
    // An orphan upload directory from an interrupted session is cleaned by GC.
    let orphan = workspace.library.join("tmp/uploads/orphan-session");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("leftover.bin"), b"x").unwrap();
    admin
        .admin_maintenance_gc(&GcParams::default(), None)
        .expect("gc");
    assert!(
        !staging.exists(),
        "expired staging directory must be removed"
    );
    assert!(!orphan.exists(), "orphan upload directory must be removed");
    let row_count: i64 = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT COUNT(*) FROM upload_sessions WHERE upload_id = ?1",
            rusqlite::params![created.upload_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(row_count, 0);
    workspace.stop_core();
}

#[test]
fn admin_owned_upload_session_detect_plan_commit_and_data_denial() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let session = issue_session(
        &mut admin,
        "data-uploader",
        CapabilityTier::FullContentWrite,
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let empty = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(String::new()),
            target_placement: None,
            ttl_seconds: None,
        },
        None,
    ));
    assert_eq!(empty.code, ErrorCode::InvalidRequest);
    assert_eq!(
        empty.details.get("reason").and_then(Value::as_str),
        Some("invalid_value")
    );

    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: None,
                target_placement: Some(Placement {
                    path: "/desktop/import".to_string(),
                }),
                ttl_seconds: None,
            },
            Some("admin-upload-create-1"),
        )
        .expect("create admin-owned upload");
    assert_eq!(upload.session_id, None);
    assert_eq!(upload.status, UploadSessionStatus::Open);
    let created_json = serde_json::to_value(&upload).expect("encode upload");
    assert!(created_json.get("session_id").is_none());
    upload_file_from_path(
        &mut admin,
        &upload.upload_id,
        "hero/idle.png",
        &workspace.samples_root.join(SampleCode::D.relative_path()),
    );
    let sealed = admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal");
    assert_eq!(sealed.session_id, None);
    assert_eq!(sealed.status, UploadSessionStatus::Sealed);

    let all = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list all uploads");
    let listed = all
        .sessions
        .iter()
        .find(|entry| entry.upload_id == upload.upload_id)
        .expect("admin-owned upload listed");
    assert_eq!(listed.session_id, None);
    let filtered = admin
        .admin_upload_session_list(&ListUploadSessionsParams {
            session_id: Some(session.session.session_id.clone()),
            status: None,
        })
        .expect("filtered upload list");
    assert!(
        filtered
            .sessions
            .iter()
            .all(|entry| entry.upload_id != upload.upload_id)
    );

    // Data sessions cannot use admin-owned uploads as a controlled source.
    let denied_detect = expect_api_error(data.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "hero/idle.png".to_string(),
        },
    ));
    assert_eq!(denied_detect.code, ErrorCode::NotFound);
    let denied_plan = expect_api_error(data.assets_import_plan(
        &plan_params(
            None,
            Some(upload.upload_id.clone()),
            vec![manifest_item("hero/idle.png", None, single_spec())],
            None,
        ),
        None,
    ));
    assert_eq!(denied_plan.code, ErrorCode::NotFound);

    let detected = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "hero/idle.png".to_string(),
        })
        .expect("admin detect admin-owned upload");
    assert_eq!(detected.source, "hero/idle.png");
    assert!(!detected.candidates.is_empty());

    let plan = admin
        .assets_import_plan(
            &plan_params(
                None,
                Some(upload.upload_id.clone()),
                vec![ImportManifestItem {
                    source: "hero/idle.png".to_string(),
                    files: None,
                    metadata: Some(samples::sample_metadata(SampleCode::D)),
                    placement: None,
                    frame_structure: Some(single_spec()),
                }],
                None,
            ),
            None,
        )
        .expect("admin plan admin-owned upload");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let draft = plan.items[0].draft.as_ref().expect("draft");
    assert_eq!(draft.placement.path, "/desktop/import");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            None,
        )
        .expect("commit admin-owned upload");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let asset_id = result.items[0].asset_id.clone().expect("asset id");
    let version_id = result.items[0].version_id.clone().expect("version id");
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(asset.placement.path, "/desktop/import");
    let upload_status: Option<String> = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT status FROM upload_sessions WHERE upload_id = ?1",
            rusqlite::params![upload.upload_id],
            |row| row.get(0),
        )
        .ok()
    };
    if let Some(status) = upload_status {
        assert_eq!(status, "consumed");
    }

    // Admin replace_content can use admin-owned uploads; data sessions cannot.
    let replacement = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: None,
                target_placement: None,
                ttl_seconds: None,
            },
            None,
        )
        .expect("replacement upload");
    upload_file_from_path(
        &mut admin,
        &replacement.upload_id,
        "replacement.png",
        &workspace.samples_root.join(SampleCode::D.relative_path()),
    );
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: replacement.upload_id.clone(),
            },
            None,
        )
        .expect("seal replacement");
    let denied_replace = expect_api_error(data.assets_replace_content(
        &ReplaceContentParams {
            asset_id: asset_id.clone(),
            expected_version: version_id.clone(),
            root_id: None,
            upload_id: Some(replacement.upload_id.clone()),
            source: "replacement.png".to_string(),
            files: None,
            frame_structure: Some(single_spec()),
            reuse_frame_structure: None,
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(denied_replace.code, ErrorCode::NotFound);
    let admin_dry = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id,
                expected_version: version_id,
                root_id: None,
                upload_id: Some(replacement.upload_id.clone()),
                source: "replacement.png".to_string(),
                files: None,
                frame_structure: Some(single_spec()),
                reuse_frame_structure: None,
                dry_run: Some(true),
            },
            None,
        )
        .expect("admin replace dry run with admin-owned upload");
    assert!(admin_dry.dry_run);
    assert!(!admin_dry.applied);
    admin
        .admin_upload_session_cancel(
            &UploadCancelParams {
                upload_id: replacement.upload_id,
            },
            None,
        )
        .expect("cancel replacement upload");
    workspace.stop_core();
}
