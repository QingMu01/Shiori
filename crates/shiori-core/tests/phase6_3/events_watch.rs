use super::support::*;
use super::*;

#[test]
fn events_watch_long_poll_actor_and_visibility() {
    let marker = tempfile::NamedTempFile::new().expect("watch marker");
    let marker_path = marker.path().to_path_buf();
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_WATCH_MARKER",
        marker_path.to_str().expect("marker path"),
    )]);
    ws.write("a.png", &texture_png(16, 8));
    ws.write("b.png", &texture_png(16, 8));
    let (asset_a, _) = import_one(&mut ws, metadata_item("a.png", "watch-a", vec![]));
    let (asset_b, _) = import_one(&mut ws, metadata_item("b.png", "watch-b", vec![]));
    let (_writer_id, writer_token, mut writer) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "watch-writer",
        CapabilityTier::MetadataWrite,
        "writer-adapter",
    );
    let (reader_id, reader_token, mut reader) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "watch-reader",
        CapabilityTier::ReadOnly,
        "reader-adapter",
    );

    // Immediate page when events exist.
    let latest = latest_event_seq(&mut ws.admin);
    let immediate = reader
        .events_watch(&EventsWatchParams {
            after_seq: Some(0),
            limit: Some(100),
            timeout_ms: Some(0),
        })
        .expect("watch immediate");
    assert!(!immediate.timed_out);
    assert!(!immediate.events.is_empty());
    assert_eq!(immediate.latest_seq, latest);
    assert_eq!(immediate.stream_epoch, 0);

    // Zero timeout with no new events returns an empty timed_out page.
    let timeout = reader
        .events_watch(&EventsWatchParams {
            after_seq: Some(latest),
            limit: Some(100),
            timeout_ms: Some(0),
        })
        .expect("watch timeout 0");
    assert!(timeout.timed_out);
    assert!(timeout.events.is_empty());
    assert_eq!(timeout.next_seq, latest);
    assert_eq!(timeout.latest_seq, latest);
    assert!(!timeout.has_more);

    // Waiting times out after the configured delay.
    let started = Instant::now();
    let waited = reader
        .events_watch(&EventsWatchParams {
            after_seq: Some(latest),
            limit: Some(100),
            timeout_ms: Some(120),
        })
        .expect("watch timeout");
    let elapsed = started.elapsed();
    assert!(waited.timed_out);
    assert!(waited.events.is_empty());
    assert!(elapsed >= Duration::from_millis(90), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");

    // Another connection's write wakes the waiter and carries actor + diff.
    let mut watcher = ApiClient::connect_data(&ws.runtime, reader_token.clone()).expect("reader");
    reset_marker(&marker_path);
    let handle = std::thread::spawn(move || {
        let started = Instant::now();
        let result = watcher
            .events_watch(&EventsWatchParams {
                after_seq: Some(latest),
                limit: Some(100),
                timeout_ms: Some(5000),
            })
            .expect("watch wake");
        (result, started.elapsed())
    });
    wait_for_marker(&marker_path, 1);
    writer
        .assets_update_metadata(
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
                        title: Some("watch title".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("writer update");
    let (woke, wake_elapsed) = handle.join().expect("watch join");
    assert!(!woke.timed_out, "{woke:?}");
    assert!(wake_elapsed < Duration::from_secs(3), "{wake_elapsed:?}");
    let updated = woke
        .events
        .iter()
        .find(|event| event.event_type == "asset.metadata_updated")
        .expect("metadata event");
    assert_eq!(updated.data["asset_id"], json!(asset_a));
    assert_eq!(updated.data["changed_fields"], json!(["title"]));
    assert_eq!(updated.data["metadata_revision"], json!(2));
    assert_eq!(updated.data["previous_revision"], json!(1));
    assert_eq!(updated.data["actor"]["principal_kind"], json!("human"));
    assert_eq!(updated.data["actor"]["principal_id"], json!("watch-writer"));
    assert_eq!(updated.data["actor"]["adapter"], json!("writer-adapter"));
    assert!(updated.data["actor"]["session_id"].is_string());

    // Pagination / cursor consistency: limit 1 pages advance without duplicates.
    let mut cursor = woke.next_seq;
    let mut seen: Vec<u64> = woke.events.iter().map(|event| event.seq).collect();
    writer
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_a.clone(),
                    expected_metadata_revision: 2,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("second".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("writer update 2");
    writer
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
                        category: Some("third".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("writer update 3");
    loop {
        let page = reader
            .events_watch(&EventsWatchParams {
                after_seq: Some(cursor),
                limit: Some(1),
                timeout_ms: Some(0),
            })
            .expect("watch page");
        if page.events.is_empty() {
            assert!(page.timed_out);
            assert_eq!(page.next_seq, cursor.max(page.next_seq));
            break;
        }
        assert!(!page.timed_out);
        for event in page.events {
            assert!(event.seq > cursor || seen.is_empty());
            assert!(!seen.contains(&event.seq), "duplicate event {}", event.seq);
            seen.push(event.seq);
            cursor = event.seq;
        }
        if !page.has_more {
            let end = reader
                .events_read(&EventsReadParams {
                    after_seq: Some(cursor),
                    limit: Some(100),
                })
                .expect("events tail");
            assert!(end.events.is_empty());
            break;
        }
        assert_eq!(page.next_seq, cursor);
    }

    // ACL filtering: reader may see only asset A, without the hidden notes field.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "watch-reader".to_string(),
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
        .expect("allow rule");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "watch-reader".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_a.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["notes".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny notes rule");
    let before = latest_event_seq(&mut ws.admin);
    let asset_b = ws.get_asset(&asset_b);
    writer
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_b.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("hidden b".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update hidden b");
    writer
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_a.clone(),
                    expected_metadata_revision: 4,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("visible title".to_string()),
                        notes: Some("hidden note".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update visible");
    writer
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_a.clone(),
                    expected_metadata_revision: 5,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("only hidden field".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update notes only");
    let (visible, _cursor, _latest) = read_events(&mut reader, before);
    assert!(
        visible
            .iter()
            .all(|event| event.data.get("asset_id") != Some(&json!(asset_b))),
        "hidden asset events leaked: {visible:?}"
    );
    let filtered = visible
        .iter()
        .find(|event| {
            event.event_type == "asset.metadata_updated"
                && event.data.get("asset_id") == Some(&json!(asset_a))
                && event.data["metadata_revision"] == json!(5)
        })
        .expect("filtered metadata event");
    assert_eq!(filtered.data["changed_fields"], json!(["title"]));
    assert!(
        visible.iter().all(|event| {
            !(event.event_type == "asset.metadata_updated"
                && event.data.get("asset_id") == Some(&json!(asset_a))
                && event.data["changed_fields"] == json!([]))
        }),
        "event with only hidden fields must be dropped: {visible:?}"
    );
    assert!(
        visible
            .iter()
            .all(|event| !event.event_type.starts_with("access.")),
        "access events must stay hidden from data sessions"
    );

    // Access generation changes end a waiting call promptly.
    let cursor = latest_event_seq(&mut ws.admin);
    let mut watch_acl =
        ApiClient::connect_data(&ws.runtime, reader_token.clone()).expect("reader2");
    reset_marker(&marker_path);
    let handle = std::thread::spawn(move || {
        let started = Instant::now();
        let result = watch_acl.events_watch(&EventsWatchParams {
            after_seq: Some(cursor),
            limit: Some(100),
            timeout_ms: Some(5000),
        });
        (result, started.elapsed())
    });
    wait_for_marker(&marker_path, 1);
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "watch-reader".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_a.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["summary".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("add rule");
    let (acl_watch, acl_elapsed) = handle.join().expect("join");
    let acl_watch = acl_watch.expect("watch access change");
    assert!(acl_watch.timed_out);
    assert!(acl_watch.events.is_empty());
    assert!(acl_elapsed < Duration::from_secs(3), "{acl_elapsed:?}");

    events_watch_finish(
        &mut ws,
        reader,
        reader_id,
        writer,
        writer_token,
        &marker_path,
    );
}

fn events_watch_finish(
    ws: &mut Workspace,
    mut reader: ApiClient,
    reader_id: String,
    mut writer: ApiClient,
    writer_token: String,
    marker_path: &Path,
) {
    // Session revocation interrupts a wait with a stable error.
    let cursor = latest_event_seq(&mut ws.admin);
    reset_marker(marker_path);
    let handle = std::thread::spawn(move || {
        let started = Instant::now();
        let result = reader.events_watch(&EventsWatchParams {
            after_seq: Some(cursor),
            limit: Some(100),
            timeout_ms: Some(5000),
        });
        (result, started.elapsed())
    });
    wait_for_marker(marker_path, 1);
    ws.admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: reader_id,
            },
            None,
        )
        .expect("revoke reader");
    let (revoked, revoked_elapsed) = handle.join().expect("join revoke");
    let revoked_error = expect_api_error(revoked);
    assert_eq!(revoked_error.code, ErrorCode::Unauthenticated);
    assert_eq!(
        detail_str(&revoked_error, "reason"),
        Some("session_revoked")
    );
    assert!(
        revoked_elapsed < Duration::from_secs(3),
        "{revoked_elapsed:?}"
    );

    // Parameter validation.
    for params in [
        json!({"limit": 0}),
        json!({"limit": 501}),
        json!({"timeout_ms": 30001}),
        json!({"timeout_ms": -1}),
        json!({"after_seq": "x"}),
        json!({"unknown": true}),
    ] {
        let error = expect_api_error(reader_call(&mut writer, "events.watch", params));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
    }

    // Pruned event log produces a consistent gap for read and watch.
    let latest = latest_event_seq(&mut ws.admin);
    ws.stop();
    let oldest_kept = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let keep_from = latest.saturating_sub(2).max(1);
        db.execute("DELETE FROM events WHERE seq < ?1", [keep_from as i64])
            .unwrap();
        db.query_row("SELECT MIN(seq) FROM events", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap() as u64
    };
    assert!(oldest_kept > 1);
    ws.restart();
    let mut writer_after =
        ApiClient::connect_data(&ws.runtime, writer_token.clone()).expect("writer reconnect");
    let read_gap = writer_after
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(100),
        })
        .expect("read gap");
    assert!(read_gap.gap);
    assert_eq!(read_gap.oldest_available_seq, oldest_kept);
    assert_eq!(read_gap.events[0].seq, oldest_kept);
    let watch_gap = writer_after
        .events_watch(&EventsWatchParams {
            after_seq: Some(0),
            limit: Some(100),
            timeout_ms: Some(0),
        })
        .expect("watch gap");
    assert!(watch_gap.gap);
    assert!(!watch_gap.timed_out);
    assert_eq!(watch_gap.oldest_available_seq, oldest_kept);
    assert_eq!(watch_gap.events[0].seq, oldest_kept);
    assert_eq!(watch_gap.stream_epoch, 0);
    let no_gap = writer_after
        .events_watch(&EventsWatchParams {
            after_seq: Some(oldest_kept - 1),
            limit: Some(100),
            timeout_ms: Some(0),
        })
        .expect("watch no gap");
    assert!(!no_gap.gap);
    assert_eq!(no_gap.events[0].seq, oldest_kept);

    // Server shutdown returns every in-flight watch promptly.
    let cursor = latest_event_seq(&mut ws.admin);
    let mut second_watcher =
        ApiClient::connect_data(&ws.runtime, writer_token.clone()).expect("writer second watch");
    reset_marker(marker_path);
    let handle = std::thread::spawn(move || {
        let started = Instant::now();
        let result = writer_after.events_watch(&EventsWatchParams {
            after_seq: Some(cursor),
            limit: Some(100),
            timeout_ms: Some(5000),
        });
        (result, started.elapsed())
    });
    let handle2 = std::thread::spawn(move || {
        let started = Instant::now();
        let result = second_watcher.events_watch(&EventsWatchParams {
            after_seq: Some(cursor),
            limit: Some(100),
            timeout_ms: Some(5000),
        });
        (result, started.elapsed())
    });
    wait_for_marker(marker_path, 2);
    ws.admin.admin_shutdown().expect("shutdown");
    for handle in [handle, handle2] {
        let (stopped_watch, stopped_elapsed) = handle.join().expect("join shutdown watch");
        let stopped_watch = stopped_watch.expect("shutdown watch result");
        assert!(stopped_watch.timed_out);
        assert!(stopped_watch.events.is_empty());
        assert!(
            stopped_elapsed < Duration::from_secs(3),
            "{stopped_elapsed:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn events_watch_returns_when_client_disconnects() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;

    let marker = tempfile::NamedTempFile::new().expect("watch marker");
    let marker_path = marker.path().to_path_buf();
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_WATCH_MARKER",
        marker_path.to_str().expect("marker path"),
    )]);
    let (_session_id, token, client) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "disconnect-reader",
        CapabilityTier::ReadOnly,
        "reader",
    );
    drop(client);
    let latest = latest_event_seq(&mut ws.admin);
    let mut stream = UnixStream::connect(ws.runtime.join("data.sock")).expect("connect data");
    let request = json!({
        "protocol_version": "1",
        "id": "watch-close",
        "method": "events.watch",
        "token": token,
        "params": {
            "after_seq": latest,
            "limit": 100,
            "timeout_ms": 5000
        }
    });
    writeln!(stream, "{}", serde_json::to_string(&request).unwrap()).expect("write request");
    stream.flush().expect("flush request");
    let half = stream.try_clone().expect("clone stream");
    reset_marker(&marker_path);
    wait_for_marker(&marker_path, 1);
    half.shutdown(Shutdown::Write).expect("shutdown write");
    let started = Instant::now();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read watch response");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "disconnect must end watch promptly: {:?}",
        started.elapsed()
    );
    let response: Value = serde_json::from_str(&line).expect("response json");
    assert_eq!(response["ok"], json!(true), "{response}");
    assert_eq!(response["result"]["timed_out"], json!(true));
    assert_eq!(response["result"]["events"], json!([]));
}
