use super::support::*;
use super::*;

#[test]
fn worker_retention_purge_auto_gc_and_open_draft_cleanup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let purged_asset = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let kept_asset = seed_sample_asset(&library, &samples_root, SampleCode::A, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = start_core(&library, &runtime, &log);

    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) == 0
    });

    // Create an expired open draft with a rendered preview file.
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::D)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan open draft");
    let draft_id = plan.draft_id.clone();
    let draft_preview = plan.items[0].draft.as_ref().unwrap().draft_previews[0]
        .preview_id
        .clone();
    let draft_preview_path: PathBuf = {
        let db = open_db(&library);
        let relative: String = db
            .query_row(
                "SELECT relative_path FROM draft_previews WHERE preview_id = ?1",
                [&draft_preview],
                |row| row.get(0),
            )
            .unwrap();
        library.join(relative)
    };
    assert!(draft_preview_path.exists());
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE import_drafts SET expires_epoch = 1, expires_at = '2000-01-01T00:00:00Z'
             WHERE draft_id = ?1",
            [&draft_id],
        )
        .unwrap();
    }

    let tmp_residue = library.join("tmp").join("expired-retention.tmp");
    fs::write(&tmp_residue, b"expired").unwrap();

    // Trash both assets; only one has an elapsed retention window.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    shiori_api::LifecycleItemRequest {
                        asset_id: purged_asset.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    shiori_api::LifecycleItemRequest {
                        asset_id: kept_asset.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash assets");
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z'
             WHERE asset_id = ?1",
            [&purged_asset.asset_id],
        )
        .unwrap();
    }

    wait_until(Duration::from_secs(10), || {
        let db = open_db(&library);
        !blob_path(&library, &purged_asset.blob_sha256).exists()
            && !tmp_residue.exists()
            && !draft_preview_path.exists()
            && count(&db, "SELECT COUNT(*) FROM import_drafts") == 0
            && count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM blobs WHERE sha256 = '{}'",
                    purged_asset.blob_sha256
                ),
            ) == 0
    });

    let purged_get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: purged_asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        purged_get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    {
        let db = open_db(&library);
        let data_json: String = db
            .query_row(
                "SELECT data_json FROM events WHERE event_type = 'asset.purged'
                 ORDER BY seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let data: Value = serde_json::from_str(&data_json).unwrap();
        assert_eq!(data["asset_id"], json!(purged_asset.asset_id));
        assert_eq!(data["actor"]["principal_kind"], json!("system"));
        assert!(data["actor"]["principal_id"].is_string());
        assert!(data.get("token").is_none());
    }
    assert!(!blob_path(&library, &purged_asset.blob_sha256).exists());
    assert!(!tmp_residue.exists());
    assert!(!draft_preview_path.exists());
    let kept_get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: kept_asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(kept_get.items[0].ok);
    assert!(
        blob_path(&library, &kept_asset.blob_sha256).exists(),
        "retained trashed asset blob must not be collected"
    );
    {
        let db = open_db(&library);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM import_drafts"), 0);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM draft_previews"), 0);
    }
    stop_core(proc);
}

#[test]
fn session_quota_rate_batch_and_content_limits() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let (proc, mut admin) = start_core(&library, &runtime, &log);

    let issue_with_quota = |admin: &mut ApiClient,
                            subject: &str,
                            tier: CapabilityTier,
                            quota: SessionQuota|
     -> IssueSessionResult {
        let params = shiori_api::IssueSessionParams {
            principal: shiori_api::PrincipalRef {
                kind: PrincipalKind::Ai,
                id: subject.to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: Some(quota),
        };
        admin
            .admin_session_issue(&params)
            .expect("issue quota session")
    };

    // Per-minute request quota, retryable details, admin bypass and isolation.
    let minute = issue_with_quota(
        &mut admin,
        "quota-minute",
        CapabilityTier::ReadOnly,
        SessionQuota {
            max_requests_per_minute: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut minute_client = ApiClient::connect_data(&runtime, &minute.token).unwrap();
    minute_client.server_info().expect("first request allowed");
    let limited = expect_api_error(minute_client.server_info());
    assert_eq!(limited.code, ErrorCode::RateLimited);
    assert!(limited.retryable);
    assert_eq!(
        limited.details.get("limit").and_then(Value::as_str),
        Some("max_requests_per_minute")
    );
    let retry_after = limited
        .details
        .get("retry_after_ms")
        .and_then(Value::as_u64)
        .expect("retry_after_ms");
    assert!(retry_after > 0 && retry_after <= 60_000);
    // Admin channel is not subject to session quotas.
    admin.server_info().expect("admin unaffected 1");
    admin.server_info().expect("admin unaffected 2");
    // Another session has independent counters.
    let other = issue_with_quota(
        &mut admin,
        "quota-other",
        CapabilityTier::ReadOnly,
        SessionQuota::default(),
    );
    let mut other_client = ApiClient::connect_data(&runtime, &other.token).unwrap();
    other_client.server_info().expect("other session allowed");
    other_client.server_info().expect("other session unlimited");

    // Requests rejected by capability checks do not consume quota.
    let denied_session = issue_with_quota(
        &mut admin,
        "quota-denied",
        CapabilityTier::ReadOnly,
        SessionQuota {
            max_requests_per_minute: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut denied_client = ApiClient::connect_data(&runtime, &denied_session.token).unwrap();
    let denied = expect_api_error(denied_client.call_value(
        "assets.trash",
        json!({"items":[{"asset_id": seeded.asset_id}]}),
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    denied_client
        .server_info()
        .expect("denied request must not count");
    let limited_after_denied = expect_api_error(denied_client.server_info());
    assert_eq!(limited_after_denied.code, ErrorCode::RateLimited);

    // Per-day request quota.
    let daily = issue_with_quota(
        &mut admin,
        "quota-day",
        CapabilityTier::ReadOnly,
        SessionQuota {
            max_requests_per_day: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut daily_client = ApiClient::connect_data(&runtime, &daily.token).unwrap();
    daily_client.server_info().expect("first daily request");
    let daily_limited = expect_api_error(daily_client.server_info());
    assert_eq!(daily_limited.code, ErrorCode::RateLimited);
    assert_eq!(
        daily_limited.details.get("limit").and_then(Value::as_str),
        Some("max_requests_per_day")
    );
    assert!(
        daily_limited
            .details
            .get("retry_after_ms")
            .and_then(Value::as_u64)
            .is_some_and(|value| value > 0)
    );

    // Batch size quota covers all batch entry points.
    let batch = issue_with_quota(
        &mut admin,
        "quota-batch",
        CapabilityTier::FullContentWrite,
        SessionQuota {
            max_batch_size: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut batch_client = ApiClient::connect_data(&runtime, &batch.token).unwrap();
    let two_asset_get = expect_api_error(batch_client.assets_get(&AssetsGetParams {
        items: vec![
            AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            },
            AssetGetRequest {
                asset_id: uuid::Uuid::new_v4().to_string(),
                version_id: None,
            },
        ],
        include_suggestions: None,
    }));
    assert_eq!(two_asset_get.code, ErrorCode::RateLimited);
    assert_eq!(
        two_asset_get.details.get("limit").and_then(Value::as_str),
        Some("max_batch_size")
    );
    assert_eq!(
        two_asset_get
            .details
            .get("retry_after_ms")
            .and_then(Value::as_u64),
        Some(0)
    );
    batch_client
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("single-item batch allowed");
    let two_metadata = expect_api_error(batch_client.call_value(
        "assets.update_metadata",
        json!({"items":[
            {"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "a"}},
            {"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "b"}}
        ]}),
        None,
    ));
    assert_eq!(two_metadata.code, ErrorCode::RateLimited);
    let two_trash = expect_api_error(batch_client.call_value(
        "assets.trash",
        json!({"items":[{"asset_id": "a"},{"asset_id": "b"}]}),
        None,
    ));
    assert_eq!(two_trash.code, ErrorCode::RateLimited);
    let two_restore = expect_api_error(batch_client.call_value(
        "assets.restore",
        json!({"items":[{"asset_id": "a"},{"asset_id": "b"}]}),
        None,
    ));
    assert_eq!(two_restore.code, ErrorCode::RateLimited);
    let two_plan = expect_api_error(batch_client.call_value(
        "assets.import.plan",
        json!({"root_id":"missing","manifest":{"items":[{"source":"a"},{"source":"b"}]}}),
        None,
    ));
    assert_eq!(two_plan.code, ErrorCode::RateLimited);

    // Content read byte quota rejects default/large requests but permits an
    // explicit read within the quota.
    let content = issue_with_quota(
        &mut admin,
        "quota-content",
        CapabilityTier::ReadOnly,
        SessionQuota {
            max_content_bytes: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut content_client = ApiClient::connect_data(&runtime, &content.token).unwrap();
    let default_read = expect_api_error(content_client.call_value(
        "content.read",
        json!({"asset_id": seeded.asset_id}),
        None,
    ));
    assert_eq!(default_read.code, ErrorCode::RateLimited);
    assert_eq!(
        default_read.details.get("limit").and_then(Value::as_str),
        Some("max_content_bytes")
    );
    let large_read = expect_api_error(content_client.call_value(
        "content.read",
        json!({"asset_id": seeded.asset_id, "max_bytes": 10}),
        None,
    ));
    assert_eq!(large_read.code, ErrorCode::RateLimited);
    let one_byte = content_client
        .content_read(&ContentReadParams {
            ordinal: None,
            asset_id: seeded.asset_id.clone(),
            version_id: None,
            file_role: None,
            offset: None,
            max_bytes: Some(1),
        })
        .expect("max_bytes within quota");
    assert_eq!(one_byte.bytes_returned, 1);
    assert!(one_byte.truncated);
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(one_byte.data_base64)
        .unwrap();
    assert_eq!(decoded.len(), 1);

    // Non-rate errors stay non-retryable.
    let not_found = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        asset_id: uuid::Uuid::new_v4().to_string(),
        version_id: None,
        file_role: None,
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(not_found.code, ErrorCode::NotFound);
    assert!(!not_found.retryable);

    stop_core(proc);
}

#[test]
fn quota_rejections_do_not_consume_request_rate_counters() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let (proc, mut admin) = start_core(&library, &runtime, &log);

    let issue_with_quota = |admin: &mut ApiClient, subject: &str, quota: SessionQuota| {
        admin
            .admin_session_issue(&shiori_api::IssueSessionParams {
                principal: PrincipalRef {
                    kind: PrincipalKind::Ai,
                    id: subject.to_string(),
                    display_name: None,
                },
                adapter: "mcp".to_string(),
                client_name: None,
                tier: Some(CapabilityTier::ReadOnly),
                scope: None,
                ttl_seconds: Some(3600),
                quota: Some(quota),
            })
            .expect("issue quota session")
    };

    // A batch rejected by max_batch_size must not consume the request rate.
    let batch = issue_with_quota(
        &mut admin,
        "quota-batch-rate",
        SessionQuota {
            max_requests_per_minute: Some(1),
            max_batch_size: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut batch_client = ApiClient::connect_data(&runtime, &batch.token).unwrap();
    let batch_rejected = expect_api_error(batch_client.assets_get(&AssetsGetParams {
        items: vec![
            AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            },
            AssetGetRequest {
                asset_id: uuid::Uuid::new_v4().to_string(),
                version_id: None,
            },
        ],
        include_suggestions: None,
    }));
    assert_eq!(batch_rejected.code, ErrorCode::RateLimited);
    assert_eq!(
        batch_rejected.details.get("limit").and_then(Value::as_str),
        Some("max_batch_size")
    );
    batch_client
        .server_info()
        .expect("batch rejection must not consume request quota");
    let limited_after_batch = expect_api_error(batch_client.server_info());
    assert_eq!(limited_after_batch.code, ErrorCode::RateLimited);
    assert_eq!(
        limited_after_batch
            .details
            .get("limit")
            .and_then(Value::as_str),
        Some("max_requests_per_minute")
    );

    // A content read rejected by max_content_bytes must not consume the rate.
    let content = issue_with_quota(
        &mut admin,
        "quota-content-rate",
        SessionQuota {
            max_requests_per_minute: Some(1),
            max_content_bytes: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut content_client = ApiClient::connect_data(&runtime, &content.token).unwrap();
    let content_rejected = expect_api_error(content_client.call_value(
        "content.read",
        json!({"asset_id": seeded.asset_id}),
        None,
    ));
    assert_eq!(content_rejected.code, ErrorCode::RateLimited);
    assert_eq!(
        content_rejected
            .details
            .get("limit")
            .and_then(Value::as_str),
        Some("max_content_bytes")
    );
    content_client
        .server_info()
        .expect("content rejection must not consume request quota");
    let limited_after_content = expect_api_error(content_client.server_info());
    assert_eq!(limited_after_content.code, ErrorCode::RateLimited);
    assert_eq!(
        limited_after_content
            .details
            .get("limit")
            .and_then(Value::as_str),
        Some("max_requests_per_minute")
    );

    // Admin stays exempt from session quotas.
    admin.server_info().expect("admin unaffected");
    stop_core(proc);
}

#[test]
fn committed_draft_survives_expiry_cleanup_and_job_recovers() {
    use shiori_api::Channel;
    use shiori_core::library::Library;
    use shiori_core::process::dispatch;
    use shiori_core::process::shutdown::Shutdown;
    use shiori_core::process::state::CoreState;

    let tmp = tempfile::tempdir().expect("tempdir");
    let library_dir = tmp.path().join("library");
    let runtime_dir = tmp.path().join("runtime");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    let root_id = test_support::seed_import_root(&library_dir, &samples_root, Some("samples"))
        .expect("seed root");
    let (library, database) = Library::open_or_init(&library_dir).expect("open library");
    let state = Arc::new(CoreState {
        library,
        db: database,
        runtime_dir,
        admin_token: "a".repeat(64),
        started_at: shiori_core::storage::time::now_rfc3339(),
        shutdown: Arc::new(Shutdown::default()),
        quota: Default::default(),
        data_listen: None,
        admin_listen: None,
    });
    let admin_call = |method: &str, params: Value| -> Value {
        let line = serde_json::to_vec(&json!({
            "protocol_version": "1",
            "id": "req",
            "method": method,
            "params": params,
            "token": state.admin_token,
        }))
        .unwrap();
        let response = dispatch::handle_line(&state, Channel::Admin, &line).response;
        assert!(
            response.ok,
            "admin call {method} failed: {:?}",
            response.error
        );
        response.result.unwrap_or(Value::Null)
    };

    let plan = admin_call(
        "assets.import.plan",
        json!({
            "root_id": root_id,
            "manifest": {"items": [samples::sample_manifest_item(SampleCode::D)]}
        }),
    );
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = admin_call("assets.import.commit", json!({"draft_id": draft_id}));
    let job_id = commit["job_id"].as_str().unwrap().to_string();
    assert_eq!(commit["status"], json!("queued"));

    // Seed a committed-draft preview row/file to verify maintenance removes
    // draft previews along with the committed draft after the job finishes.
    let draft_probe_relative = "derived/previews/committed-draft-probe.png";
    let draft_probe_path = library_dir.join(draft_probe_relative);
    fs::create_dir_all(draft_probe_path.parent().unwrap()).unwrap();
    fs::write(&draft_probe_path, b"draft preview probe").unwrap();
    {
        let db = open_db(&library_dir);
        db.execute(
            "INSERT INTO draft_previews(
                preview_id, draft_id, item_index, manifest_json, relative_path,
                content_sha256, generated_at
             ) VALUES (?1, ?2, 99, '{}', ?3, ?4, ?5)",
            rusqlite::params![
                "dpv_committed_cleanup_probe",
                draft_id,
                draft_probe_relative,
                "0".repeat(64),
                shiori_core::storage::time::now_rfc3339(),
            ],
        )
        .unwrap();
    }

    // Expire the committed draft, then run maintenance cleanup and GC.
    {
        let db = open_db(&library_dir);
        db.execute(
            "UPDATE import_drafts SET expires_epoch = 1, expires_at = '2000-01-01T00:00:00Z'
             WHERE draft_id = ?1",
            [&draft_id],
        )
        .unwrap();
    }
    admin_call("admin.maintenance.gc", json!({}));
    {
        let db = open_db(&library_dir);
        let status: String = db
            .query_row(
                "SELECT status FROM import_drafts WHERE draft_id = ?1",
                [&draft_id],
                |row| row.get(0),
            )
            .expect("committed draft must survive cleanup");
        assert_eq!(status, "committed");
        let job_status: String = db
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                [&job_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(job_status, "queued");
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM draft_previews WHERE draft_id = '{}'",
                    draft_id
                )
            ),
            1,
            "committed draft previews must survive while its job is pending"
        );
    }
    assert!(
        draft_probe_path.exists(),
        "committed draft preview file must survive while its job is pending"
    );

    // Start the worker; the recovered job completes from the retained plan.
    shiori_core::import::register_default_runner();
    let handle = shiori_core::jobs::worker::spawn(state.clone()).expect("spawn worker");
    wait_until(Duration::from_secs(10), || {
        let db = open_db(&library_dir);
        let job_status: String = db
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                [&job_id],
                |row| row.get(0),
            )
            .unwrap();
        matches!(job_status.as_str(), "succeeded" | "partial" | "failed")
    });
    {
        let db = open_db(&library_dir);
        let job_status: String = db
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                [&job_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(job_status, "succeeded");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM assets"), 1);
    }
    let status_after_terminal = admin_call("admin.maintenance.gc", json!({}));
    assert!(status_after_terminal.is_object());
    {
        let db = open_db(&library_dir);
        let asset_id: String = db
            .query_row("SELECT asset_id FROM assets LIMIT 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count(&db, "SELECT COUNT(*) FROM assets"), 1);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM import_drafts WHERE draft_id = '{}'",
                    draft_id
                )
            ),
            0,
            "committed draft must be cleaned after its job reaches terminal state"
        );
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM draft_previews WHERE draft_id = '{}'",
                    draft_id
                )
            ),
            0,
            "draft preview rows must be cleaned with the committed draft"
        );
        assert!(
            count(
                &db,
                "SELECT COUNT(*) FROM audit_events WHERE command = 'assets.import.commit'"
            ) >= 1
        );
        assert!(
            count(
                &db,
                "SELECT COUNT(*) FROM events WHERE event_type = 'asset.created'"
            ) >= 1
        );
        let fetched = admin_call("assets.get", json!({"items": [{"asset_id": asset_id}]}));
        assert_eq!(fetched["items"][0]["ok"], json!(true));
    }
    assert!(
        !draft_probe_path.exists(),
        "committed draft preview file must be deleted after job completion cleanup"
    );
    state.shutdown.request();
    let _ = handle.join();
}
