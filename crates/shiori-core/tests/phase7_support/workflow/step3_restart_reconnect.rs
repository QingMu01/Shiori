use super::*;

pub(crate) fn step3_restart_reconnect(st: &mut JointState) {
    let source = &mut st.source;
    let target = &mut st.target;
    let effect_asset = st.effect_asset.clone();
    let effect_v3 = st.effect_v3.clone();
    let ai_token = st.ai_token.clone();
    let observer_token = st.observer_token.clone();
    let observer_cursor = st.observer_cursor;
    let ai_cursor = st.ai_cursor;

    // Restart recovery: kill Core with one running and one queued export, then
    // restart and verify both finish with retry history and continuous audits.
    source.set_env("SHIORI_TEST_EXPORT_PROCESSOR_DELAY_MS", Some("3000"));
    source.restart();
    let (doomed_session_id, revoked_token, doomed) = source.issue_session(
        PrincipalKind::Ai,
        "doomed-session",
        CapabilityTier::ReadOnly,
        "mcp",
    );
    source
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: doomed_session_id,
            },
            None,
        )
        .expect("revoke doomed session");
    drop(doomed);
    let recovery_root = source.tmp_path("exports/recovery");
    let recovery_targets: Vec<PathBuf> = ["first", "second"]
        .iter()
        .map(|name| recovery_root.join(name))
        .collect();
    for target_dir in &recovery_targets {
        fs::create_dir_all(target_dir).expect("recovery target");
    }
    let submit_recovery = |admin: &mut ApiClient, target_dir: &Path| -> String {
        admin
            .assets_export(
                &ExportParams {
                    target_dir: target_dir.to_string_lossy().into_owned(),
                    relative_dir: Some("out".to_string()),
                    spec: Some(frames_spec()),
                    items: vec![ExportItemRequest {
                        asset_id: effect_asset.clone(),
                        version_id: Some(effect_v3.clone()),
                    }],
                },
                None,
            )
            .expect("submit recovery export")
            .job_id
    };
    let first_job = submit_recovery(&mut source.admin, &recovery_targets[0]);
    wait_until("first export running", Duration::from_secs(10), || {
        let job = source
            .admin
            .jobs_get(&GetJobParams {
                job_id: first_job.clone(),
            })
            .expect("first job status");
        (job.status == JobStatus::Running).then_some(())
    });
    let second_job = submit_recovery(&mut source.admin, &recovery_targets[1]);
    let second_status = source
        .admin
        .jobs_get(&GetJobParams {
            job_id: second_job.clone(),
        })
        .expect("second job status");
    assert_eq!(second_status.status, JobStatus::Queued);
    let audit_before_restart = read_all_audit(&mut source.admin, None);
    let events_before_restart = latest_event_seq(&mut source.admin);
    source.kill();
    source.set_env("SHIORI_TEST_EXPORT_PROCESSOR_DELAY_MS", None);
    source.restart();
    let first_done = wait_job(&mut source.admin, &first_job);
    let second_done = wait_job(&mut source.admin, &second_job);
    assert_eq!(first_done.status, JobStatus::Succeeded, "{first_done:?}");
    assert_eq!(second_done.status, JobStatus::Succeeded, "{second_done:?}");
    assert!(first_done.attempts >= 2, "{first_done:?}");
    assert!(
        first_done.history.iter().any(|entry| entry.kind == "retry"),
        "{first_done:?}"
    );
    let first_result = match first_done.result.expect("first export result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result: {other:?}"),
    };
    let second_result = match second_done.result.expect("second export result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result: {other:?}"),
    };
    verify_delivery(
        &mut source.admin,
        &recovery_targets[0],
        "out",
        &first_result.delivery_id,
        &first_result.manifest_sha256,
    );
    verify_delivery(
        &mut source.admin,
        &recovery_targets[1],
        "out",
        &second_result.delivery_id,
        &second_result.manifest_sha256,
    );
    let audit_after_restart = read_all_audit(&mut source.admin, None);
    assert!(audit_after_restart.len() > audit_before_restart.len());
    assert!(
        audit_after_restart
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<_>>()
            .windows(2)
            .all(|pair| pair[0] < pair[1])
    );
    let events_after_restart = latest_event_seq(&mut source.admin);
    assert!(events_after_restart >= events_before_restart);
    // Old AI session token still works after restart; the revoked one does not.
    let mut ai_after_restart =
        ApiClient::connect_data(&source.runtime, ai_token.clone()).expect("ai restart reconnect");
    assert!(
        ai_after_restart
            .assets_search(&SearchParams {
                query: Some("向上爆发".to_string()),
                ..SearchParams::default()
            })
            .is_ok()
    );
    let mut revoked_client =
        ApiClient::connect_data(&source.runtime, revoked_token.clone()).expect("revoked connect");
    let revoked_error = expect_api_error(revoked_client.session_info());
    assert_eq!(revoked_error.code, ErrorCode::Unauthenticated);
    assert_eq!(revoked_error.details["reason"], json!("session_revoked"));

    // Reconnect the observer from its cursor and reconcile with authority.
    let mut observer = ApiClient::connect_data(&source.runtime, observer_token.clone())
        .expect("observer reconnect");
    let mut watch_events = Vec::new();
    let mut watch_cursor = observer_cursor;
    loop {
        let page = observer
            .events_watch(&EventsWatchParams {
                after_seq: Some(watch_cursor),
                limit: Some(500),
                timeout_ms: Some(0),
            })
            .expect("observer events watch");
        assert_eq!(page.stream_epoch, 0);
        assert!(!page.gap);
        watch_events.extend(page.events);
        let has_more = page.has_more;
        watch_cursor = page.next_seq;
        if !has_more {
            break;
        }
    }
    assert!(watch_cursor > observer_cursor);
    let event_types: HashSet<String> = watch_events
        .iter()
        .map(|event| event.event_type.clone())
        .collect();
    for expected in [
        "asset.metadata_updated",
        "asset.version_created",
        "asset.frame_structure_merged",
        "asset.trashed",
        "asset.restored",
        "export.delivered",
        "transfer.exported",
    ] {
        assert!(
            event_types.contains(expected),
            "missing event {expected}: {event_types:?}"
        );
    }
    let admin_events = read_events(&mut source.admin, 0).0;
    assert!(
        admin_events
            .iter()
            .any(|event| event.event_type == "access.rules_changed")
    );
    let target_events = read_events(&mut target.admin, 0).0;
    assert!(
        target_events
            .iter()
            .any(|event| event.event_type == "transfer.imported")
    );
    let stable_watch = observer
        .events_watch(&EventsWatchParams {
            after_seq: Some(watch_cursor),
            limit: Some(100),
            timeout_ms: Some(0),
        })
        .expect("stable watch");
    assert!(stable_watch.events.is_empty());
    // Observer view matches Core authority for metadata, versions, search and
    // deliveries.
    let observer_effect = observer
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("observer get")
        .items[0]
        .asset
        .clone()
        .expect("observer effect");
    let admin_effect = source.get_asset(&effect_asset);
    assert_eq!(observer_effect, admin_effect);
    let observer_search = observer
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("observer search");
    let admin_search = source
        .admin
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("admin search");
    let observer_ids: HashSet<String> = observer_search
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    let admin_ids: HashSet<String> = admin_search
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert_eq!(observer_ids, admin_ids);
    assert_eq!(
        observer
            .deliveries_list(&DeliveriesListParams::default())
            .unwrap()
            .deliveries
            .len(),
        source
            .admin
            .deliveries_list(&DeliveriesListParams::default())
            .unwrap()
            .deliveries
            .len()
    );
    // AI event replay after reconnect also keeps epoch and advances.
    let mut ai_events = Vec::new();
    let mut ai_cursor_now = ai_cursor;
    loop {
        let page = ai_after_restart
            .events_watch(&EventsWatchParams {
                after_seq: Some(ai_cursor_now),
                limit: Some(500),
                timeout_ms: Some(0),
            })
            .expect("ai events watch");
        assert_eq!(page.stream_epoch, 0);
        assert!(!page.gap);
        let has_more = page.has_more;
        ai_cursor_now = page.next_seq;
        ai_events.extend(page.events);
        if !has_more {
            break;
        }
    }
    assert!(ai_cursor_now > ai_cursor);
    assert!(!ai_events.is_empty());
    assert!(
        ai_events
            .iter()
            .all(|event| !event.event_type.starts_with("access."))
    );
    st.first_job = first_job;
}
