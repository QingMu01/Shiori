use super::support::*;
use super::*;

#[test]
fn jobs_get_hides_other_sessions_and_returns_job_view() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let _seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let (proc, mut admin) = start_core(&library, &runtime, &log);
    let session_a = issue_session(&mut admin, "job-a", CapabilityTier::ReadOnly);
    let session_b = issue_session(&mut admin, "job-b", CapabilityTier::ReadOnly);
    let mut a_client = ApiClient::connect_data(&runtime, &session_a.token).unwrap();
    let mut b_client = ApiClient::connect_data(&runtime, &session_b.token).unwrap();

    let admin_visible = uuid::Uuid::new_v4().to_string();
    let admin_hidden = uuid::Uuid::new_v4().to_string();
    let owned_a = uuid::Uuid::new_v4().to_string();
    let owned_b = uuid::Uuid::new_v4().to_string();
    {
        let db = open_db(&library);
        insert_job_row(&db, &admin_visible, "admin", None, true);
        insert_job_row(&db, &admin_hidden, "admin", None, false);
        insert_job_row(
            &db,
            &owned_a,
            "session",
            Some(&session_a.session.session_id),
            false,
        );
        insert_job_row(
            &db,
            &owned_b,
            "session",
            Some(&session_b.session.session_id),
            false,
        );
    }

    let admin_view = admin
        .jobs_get(&shiori_api::GetJobParams {
            job_id: admin_visible.clone(),
        })
        .expect("admin sees library job");
    assert_eq!(admin_view.job_id, admin_visible);
    assert_eq!(admin_view.kind, shiori_api::JobKind::ImportCommit);
    assert_eq!(admin_view.status, shiori_api::JobStatus::Succeeded);
    assert!(admin_view.library_visible);
    assert_eq!(admin_view.owner.kind, shiori_api::JobOwnerKind::Admin);
    assert!(admin_view.owner.session_id.is_none());
    assert_eq!(admin_view.progress.completed, 1);
    assert_eq!(admin_view.progress.total, 1);
    assert!(matches!(
        admin_view.result,
        Some(shiori_api::JobResult::ImportCommit(_))
    ));
    assert!(admin_view.error.is_none());

    assert!(
        admin
            .jobs_get(&shiori_api::GetJobParams {
                job_id: admin_hidden.clone(),
            })
            .is_ok()
    );

    let a_visible = a_client
        .jobs_get(&GetJobParams {
            job_id: admin_visible.clone(),
        })
        .expect("session sees library-visible job");
    assert_eq!(a_visible.job_id, admin_visible);
    let a_own = a_client
        .jobs_get(&GetJobParams {
            job_id: owned_a.clone(),
        })
        .expect("session sees own job");
    assert_eq!(a_own.owner.kind, shiori_api::JobOwnerKind::Session);
    assert_eq!(
        a_own.owner.session_id.as_deref(),
        Some(session_a.session.session_id.as_str())
    );
    for hidden in [&admin_hidden, &owned_b] {
        let error = expect_api_error(a_client.jobs_get(&GetJobParams {
            job_id: hidden.clone(),
        }));
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.details.is_empty());
    }
    let b_own = b_client
        .jobs_get(&GetJobParams {
            job_id: owned_b.clone(),
        })
        .expect("B sees own job");
    assert_eq!(b_own.job_id, owned_b);
    let error = expect_api_error(b_client.jobs_get(&GetJobParams {
        job_id: owned_a.clone(),
    }));
    assert_eq!(error.code, ErrorCode::NotFound);
    let missing = expect_api_error(admin.jobs_get(&GetJobParams {
        job_id: uuid::Uuid::new_v4().to_string(),
    }));
    assert_eq!(missing.code, ErrorCode::NotFound);

    stop_core(proc);
}

#[test]
fn worker_recovers_jobs_retries_transient_failures_and_fixes_terminal_state() {
    use shiori_core::jobs::{self, JobItemInput, NewJob};
    use shiori_core::library::Library;
    use shiori_core::process::shutdown::Shutdown;
    use shiori_core::process::state::CoreState;

    let tmp = tempfile::tempdir().expect("tempdir");
    let library_dir = tmp.path().join("library");
    let (library, database) = Library::open_or_init(&library_dir).expect("open library");
    let state = Arc::new(CoreState {
        library,
        db: database,
        runtime_dir: tmp.path().join("runtime"),
        admin_token: "test-admin-token".to_string(),
        started_at: shiori_core::storage::time::now_rfc3339(),
        shutdown: Arc::new(Shutdown::default()),
        quota: Default::default(),
        data_listen: None,
        admin_listen: None,
    });
    let now = shiori_core::storage::time::now_rfc3339();
    let retry_job = uuid::Uuid::new_v4().to_string();
    let recovered_job = uuid::Uuid::new_v4().to_string();
    {
        let mut conn = state.db.lock();
        let tx = conn.transaction().expect("tx");
        jobs::insert_job(
            &tx,
            &NewJob {
                job_id: retry_job.clone(),
                kind: shiori_api::JobKind::ImportCommit,
                owner_kind: shiori_api::JobOwnerKind::Admin,
                owner_session_id: None,
                library_visible: true,
                total: 2,
                payload: json!({"fail_first": true}),
                created_at: now.clone(),
            },
            &[
                JobItemInput {
                    index: 0,
                    payload: json!({}),
                },
                JobItemInput {
                    index: 1,
                    payload: json!({}),
                },
            ],
        )
        .expect("insert retry job");
        jobs::insert_job(
            &tx,
            &NewJob {
                job_id: recovered_job.clone(),
                kind: shiori_api::JobKind::ImportCommit,
                owner_kind: shiori_api::JobOwnerKind::Admin,
                owner_session_id: None,
                library_visible: false,
                total: 2,
                payload: json!({}),
                created_at: now.clone(),
            },
            &[
                JobItemInput {
                    index: 0,
                    payload: json!({}),
                },
                JobItemInput {
                    index: 1,
                    payload: json!({}),
                },
            ],
        )
        .expect("insert recovered job");
        jobs::mark_item_succeeded(
            &tx,
            &recovered_job,
            0,
            None,
            &json!({"index": 0, "ok": true}),
            &now,
        )
        .expect("mark recovered item 0");
        tx.execute(
            "UPDATE jobs SET status = 'running', attempts = 1, started_at = ?1 WHERE job_id = ?2",
            rusqlite::params![now, recovered_job],
        )
        .expect("simulate interrupted job");
        tx.commit().expect("commit jobs");
    }

    jobs::register_runner(Arc::new(TestImportRunner));
    let handle = shiori_core::jobs::worker::spawn(state.clone()).expect("spawn worker");
    wait_until(Duration::from_secs(8), || {
        let conn = state.db.lock();
        let retry = jobs::load_job_view(&conn, &retry_job).unwrap().unwrap();
        let recovered = jobs::load_job_view(&conn, &recovered_job).unwrap().unwrap();
        retry.status == shiori_api::JobStatus::Succeeded
            && recovered.status == shiori_api::JobStatus::Succeeded
    });
    {
        let conn = state.db.lock();
        let retry = jobs::load_job_view(&conn, &retry_job).unwrap().unwrap();
        assert_eq!(retry.attempts, 2);
        assert_eq!(retry.progress.completed, 2);
        assert_eq!(retry.progress.total, 2);
        assert!(retry.started_at.is_some());
        assert!(retry.finished_at.is_some());
        assert!(retry.error.is_none());
        assert!(matches!(
            retry.result,
            Some(shiori_api::JobResult::ImportCommit(_))
        ));
        let recovered = jobs::load_job_view(&conn, &recovered_job).unwrap().unwrap();
        assert_eq!(recovered.attempts, 2);
        assert_eq!(recovered.progress.completed, 2);
        let succeeded_events: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events WHERE event_type = 'job.updated'
                 AND json_extract(data_json, '$.job_id') = ?1
                 AND json_extract(data_json, '$.status') = 'succeeded'",
                [&retry_job],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(succeeded_events, 1);
        let event_data: String = conn
            .query_row(
                "SELECT data_json FROM events WHERE event_type = 'job.updated'
                 AND json_extract(data_json, '$.job_id') = ?1 ORDER BY seq ASC LIMIT 1",
                [&retry_job],
                |row| row.get(0),
            )
            .unwrap();
        let parsed: Value = serde_json::from_str(&event_data).unwrap();
        let keys: Vec<&String> = parsed.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 3);
        assert!(parsed.get("job_id").is_some());
        assert!(parsed.get("status").is_some());
        assert!(parsed.get("progress").is_some());
    }
    // Terminal state is fixed: further finish attempts do nothing.
    {
        let mut conn = state.db.lock();
        let tx = conn.transaction().expect("tx");
        jobs::finish_job(
            &tx,
            &retry_job,
            Some(&json!({"import_commit": {"draft_id": "other", "items": [], "success_count": 0, "failure_count": 0}})),
            Some(&jobs::job_failed_error(&retry_job, "late_failure")),
            &shiori_core::storage::time::now_rfc3339(),
        )
        .expect("finish terminal noop");
        tx.commit().expect("commit");
        let view = jobs::load_job_view(&conn, &retry_job).unwrap().unwrap();
        assert_eq!(view.status, shiori_api::JobStatus::Succeeded);
        assert!(view.error.is_none());
    }

    let shutdown_started = Instant::now();
    state.shutdown.request();
    handle.join().expect("worker join");
    assert!(shutdown_started.elapsed() < Duration::from_secs(3));
}

// ---------------------------------------------------------------------------
// GC protects blobs referenced by other assets/versions
// ---------------------------------------------------------------------------

#[test]
fn gc_keeps_blobs_referenced_by_active_assets_and_collects_after_purge() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let first = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let second = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    assert_eq!(first.blob_sha256, second.blob_sha256);
    let third = seed_sample_asset(&library, &samples_root, SampleCode::A, &single_spec());
    let (proc, mut admin) = start_core(&library, &runtime, &log);

    // Trash and expire only the first asset; the second still references the
    // shared blob, so GC must keep it.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z' WHERE asset_id = ?1",
            [&first.asset_id],
        )
        .unwrap();
    }
    let gc_one = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc one");
    assert_eq!(gc_one.removed_blobs, 0);
    assert!(gc_one.removed_blob_hashes.is_empty());
    assert!(blob_path(&library, &first.blob_sha256).exists());
    let first_get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: first.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        first_get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let second_get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: second.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(second_get.items[0].ok);

    // Trash, expire and purge the second asset; now the shared blob is free.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z' WHERE asset_id = ?1",
            [&second.asset_id],
        )
        .unwrap();
    }
    // Also give the third asset two versions sharing one blob, then trash and
    // purge it: the blob must be removed once its last reference is gone.
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let v2 = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: third.asset_id.clone(),
                expected_version: third.version_id.clone(),
                root_id: Some(root_id),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("same blob version");
    assert_eq!(v2.version.as_ref().unwrap().version_number, 2);
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: third.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z' WHERE asset_id = ?1",
            [&third.asset_id],
        )
        .unwrap();
    }
    let gc_all = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc all");
    assert_eq!(gc_all.removed_blobs, 2);
    assert!(!blob_path(&library, &first.blob_sha256).exists());
    assert!(!blob_path(&library, &third.blob_sha256).exists());
    let mut hashes = gc_all.removed_blob_hashes.clone();
    hashes.sort();
    let mut expected = vec![first.blob_sha256.clone(), third.blob_sha256.clone()];
    expected.sort();
    assert_eq!(hashes, expected);
    stop_core(proc);
}

// ---------------------------------------------------------------------------
// v1 library migrates forward to schema v2 preserving existing data
// ---------------------------------------------------------------------------
