use super::support::*;
use super::*;

#[test]
fn search_service_review_drops_out_of_scope_and_rejects_invalid_responses() {
    let mut ws = Workspace::start();
    let (a, a_v) = ws.import_sample(SampleCode::A, "Zephyr Alpha", "zephyr alpha", &["group-a"]);
    let (b, b_v) = ws.import_sample(SampleCode::B, "Zephyr Beta", "zephyr beta", &["group-b"]);
    let (c, c_v) = ws.import_sample(SampleCode::C, "Zephyr Gamma", "zephyr gamma", &["group-c"]);
    ws.wait_index_settled();
    ws.admin
        .assets_trash(
            &TrashParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: b.clone(),
                    expected_version: Some(b_v.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash b");
    let (_sid, mut session) = ws.issue_session("security-agent", CapabilityTier::ReadOnly);
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "security-agent".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow all");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "security-agent".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![c.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny c");
    ws.wait_index_settled();
    let baseline = search_full(&mut session, "zephyr");
    assert_eq!(search_ids(&baseline), vec![a.clone()]);
    assert_eq!(baseline.retrieval.search_service, None);

    // Malicious rows: visible A plus hidden C, trashed B, stale version,
    // nonexistent asset. Only the verified current visible A may survive.
    let malicious = FakeService::start(FakeBehavior::MaliciousRows {
        a_id: a.clone(),
        a_version: a_v.clone(),
        c_id: c.clone(),
        c_version: c_v.clone(),
        b_id: b.clone(),
        b_version: b_v.clone(),
    });
    ws.set_service(true, Some(&malicious.endpoint));
    let filtered = search_full(&mut session, "zephyr");
    assert_eq!(search_ids(&filtered), vec![a.clone()]);
    assert_eq!(filtered.items[0].version_id, a_v);
    // Any returned row rejected by local review falls back to the in-process
    // lexical path so the candidate set stays exact.
    assert_service_fallback(&filtered, Some("review_mismatch"));
    assert!(!search_ids(&filtered).contains(&c));
    assert!(!search_ids(&filtered).contains(&b));
    assert_eq!(malicious.requests().len(), 1);
    assert_eq!(
        malicious.requests()[0]["library_id"],
        json!(ws.admin.admin_server_info().unwrap().server.library_id)
    );
    assert!(
        malicious.requests()[0]["candidate_ids"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["asset_id"] != json!(c) && item["asset_id"] != json!(b)),
        "hidden/trashed assets must never be sent as candidates"
    );
    drop(malicious);

    let assert_query_still_safe = |session: &mut ApiClient| {
        let result = search_full(session, "zephyr");
        assert_eq!(search_ids(&result), vec![a.clone()]);
        assert!(!search_ids(&result).contains(&c));
        assert!(!search_ids(&result).contains(&b));
        result
    };

    // Wrong library_id: rejected without retry, in-process fallback.
    let wrong_lib = FakeService::start(FakeBehavior::WrongLibrary);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(wrong_lib.endpoint.clone()),
            },
            None,
        )
        .expect("set wrong lib endpoint");
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, Some("invalid_response"));
    assert_eq!(wrong_lib.requests().len(), 1);
    drop(wrong_lib);

    // Wrong generation: treated as stale, Core resyncs and retries once,
    // then degrades with a stable reason.
    let wrong_gen = FakeService::start(FakeBehavior::WrongGeneration);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(wrong_gen.endpoint.clone()),
            },
            None,
        )
        .expect("set wrong gen endpoint");
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, Some("snapshot_stale"));
    assert!(wrong_gen.requests().len() >= 2);
    drop(wrong_gen);

    // Bad JSON response: protocol error fallback.
    let bad_json = FakeService::start(FakeBehavior::BadJson);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(bad_json.endpoint.clone()),
            },
            None,
        )
        .expect("set bad json endpoint");
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, Some("protocol_error"));
    drop(bad_json);

    // Oversized response: response_too_large fallback.
    let huge = FakeService::start(FakeBehavior::Huge);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(huge.endpoint.clone()),
            },
            None,
        )
        .expect("set huge endpoint");
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, Some("response_too_large"));
    drop(huge);

    // Timeout: fallback within the configured read timeout.
    let hang = FakeService::start(FakeBehavior::Hang);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(hang.endpoint.clone()),
            },
            None,
        )
        .expect("set hang endpoint");
    let started = Instant::now();
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, Some("timeout"));
    assert!(
        started.elapsed() < shiori_testkit::wait::scaled(Duration::from_secs(5)),
        "timeout fallback took {:?}",
        started.elapsed()
    );
    drop(hang);

    // Slow-drip response: total deadline bounds the whole read loop and maps
    // to timeout (never response_too_large).
    let slow_drip = FakeService::start(FakeBehavior::SlowDrip);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(slow_drip.endpoint.clone()),
            },
            None,
        )
        .expect("set slow drip endpoint");
    let started = Instant::now();
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, Some("timeout"));
    assert!(
        started.elapsed() < shiori_testkit::wait::scaled(Duration::from_secs(4)),
        "slow-drip timeout took {:?}",
        started.elapsed()
    );
    drop(slow_drip);

    // Service-reported timeout maps to the stable timeout reason.
    let timeout_error = FakeService::start(FakeBehavior::TimeoutError);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(timeout_error.endpoint.clone()),
            },
            None,
        )
        .expect("set timeout-error endpoint");
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, Some("timeout"));
    drop(timeout_error);

    // total_matched inconsistent with returned results is rejected.
    let mismatch = FakeService::start(FakeBehavior::TotalMismatch {
        a_id: a.clone(),
        a_version: a_v.clone(),
    });
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(mismatch.endpoint.clone()),
            },
            None,
        )
        .expect("set mismatch endpoint");
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, Some("invalid_response"));
    drop(mismatch);

    // Offline endpoint: connection failure fallback, query succeeds.
    let offline = free_loopback_endpoint();
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(offline),
            },
            None,
        )
        .expect("set offline endpoint");
    let result = assert_query_still_safe(&mut session);
    assert_service_fallback(&result, None);
    assert!(search_ids(&result) == vec![a.clone()]);

    // Service returns snapshot_stale once; Core resyncs, retries once and
    // accepts the verified second response.
    let calls = Arc::new(AtomicUsize::new(0));
    let stale = FakeService::start(FakeBehavior::StaleThenValid {
        a_id: a.clone(),
        a_version: a_v.clone(),
        calls: Arc::clone(&calls),
    });
    ws.admin
        .admin_search_service_sync(None)
        .expect("sync before stale");
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(stale.endpoint.clone()),
            },
            None,
        )
        .expect("set stale endpoint");
    let recovered = search_full(&mut session, "zephyr");
    assert_eq!(search_ids(&recovered), vec![a.clone()]);
    assert_service_used(&recovered);
    assert_eq!(stale.requests().len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    drop(stale);

    // Other sessions/platforms still cannot observe hidden assets via stale
    // snapshot contents: admin sees C, session still does not.
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: false,
                endpoint: None,
            },
            None,
        )
        .expect("disable");
    let admin_all = search_full(&mut ws.admin, "zephyr");
    assert!(search_ids(&admin_all).contains(&a));
    assert!(search_ids(&admin_all).contains(&c));
    assert!(!search_ids(&admin_all).contains(&b));
}

// ---------------------------------------------------------------------------
// 4. Real service: auto sync, stale/corrupt snapshot, rebuild, concurrency
// ---------------------------------------------------------------------------
