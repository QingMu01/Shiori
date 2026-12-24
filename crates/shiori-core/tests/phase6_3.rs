//! Phase 6.3 integration tests: schema v23 conflict decisions, events.watch
//! long polling with actor/diff visibility, metadata and playback-semantics
//! merges, and cross-client reconnection.

#[allow(dead_code)]
mod phase5_3_support;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;

use phase5_3_support::*;

fn grid_spec(fps: f64) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: 2,
            rows: 1,
            origin: [0, 0],
            cell: [8, 8],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: vec!["f00".to_string(), "f01".to_string()],
            fps: Some(fps),
            frame_durations_ms: None,
            loop_play: true,
            pivot: None,
        }]),
    }
}

fn metadata_item(source: &str, title: &str, tags: Vec<&str>) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            summary: Some(format!("{title} summary")),
            tags: tags.into_iter().map(str::to_string).collect(),
            ..MetadataFields::default()
        }),
        placement: None,
        frame_structure: None,
    }
}

fn frame_item(source: &str, title: &str, fps: f64) -> ImportManifestItem {
    let mut item = metadata_item(source, title, vec![]);
    item.frame_structure = Some(grid_spec(fps));
    item
}

fn issue_data(
    ws: &mut Workspace,
    kind: PrincipalKind,
    principal_id: &str,
    tier: CapabilityTier,
    adapter: &str,
) -> (String, String, ApiClient) {
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind,
                id: principal_id.to_string(),
                display_name: None,
            },
            adapter: adapter.to_string(),
            client_name: None,
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    let client = ApiClient::connect_data(&ws.runtime, issued.token.clone()).expect("data client");
    (issued.session.session_id, issued.token, client)
}

fn read_events(client: &mut ApiClient, after_seq: u64) -> (Vec<Event>, u64, u64) {
    let mut all = Vec::new();
    let mut cursor = after_seq;
    loop {
        let page = client
            .events_read(&EventsReadParams {
                after_seq: Some(cursor),
                limit: Some(500),
            })
            .expect("events.read");
        let latest = page.latest_seq;
        let last = page.next_seq;
        let has_more = page.has_more;
        all.extend(page.events);
        cursor = last;
        if !has_more {
            return (all, cursor, latest);
        }
    }
}

fn latest_event_seq(client: &mut ApiClient) -> u64 {
    client
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("events.read bounds")
        .latest_seq
}

fn relation_asset_ids(value: &Value) -> BTreeSet<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.get("asset_id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn marker_lines(path: &Path) -> usize {
    fs::read_to_string(path)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn reset_marker(path: &Path) {
    fs::write(path, b"").expect("reset watch marker");
}

fn wait_for_marker(path: &Path, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if marker_lines(path) >= expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "watch did not reach waiting state (marker lines: {})",
            marker_lines(path)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn merge_metadata_params(
    asset_id: &str,
    base: u64,
    expected: u64,
    patch: Value,
    choices: Option<Value>,
    dry_run: bool,
) -> MetadataMergeParams {
    MetadataMergeParams {
        asset_id: asset_id.to_string(),
        base_revision: base,
        expected_revision: expected,
        patch: serde_json::from_value(patch).expect("patch"),
        choices: choices.map(|value| serde_json::from_value(value).expect("choices")),
        approval_id: None,
        dry_run: dry_run.then_some(true),
    }
}

fn merge_frame_params(
    asset_id: &str,
    base_version: &str,
    expected_version: &str,
    structure: FrameStructureSpec,
    choices: Option<Vec<FrameStructureMergeChoice>>,
    dry_run: bool,
) -> FrameStructureMergeParams {
    FrameStructureMergeParams {
        asset_id: asset_id.to_string(),
        base_version_id: base_version.to_string(),
        expected_version_id: expected_version.to_string(),
        frame_structure: structure,
        choices,
        dry_run: dry_run.then_some(true),
    }
}

fn expect_api<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn detail_str<'a>(error: &'a ApiError, key: &str) -> Option<&'a str> {
    error.details.get(key).and_then(Value::as_str)
}

// ---------------------------------------------------------------------------
// Schema v23, migration and backup validation
// ---------------------------------------------------------------------------

#[test]
fn schema_v22_to_v23_migration_backup_and_conflict_decision_validation() {
    let mut ws = Workspace::start();
    ws.write("art.png", &texture_png(16, 8));
    let (asset_id, version_id) = import_one(&mut ws, metadata_item("art.png", "schema23", vec![]));
    // revision 2 by admin, then a merge conflict resolved local => decision row.
    ws.admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Human,
                id: "schema-writer".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue");
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("current title".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update metadata");
    let merged = ws
        .admin
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                1,
                2,
                json!({"title": "local title"}),
                Some(json!([{"field": "title", "decision": "local"}])),
                false,
            ),
            None,
        )
        .expect("merge metadata");
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    assert_eq!(merged.revision, Some(3));
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM conflict_decisions", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
        let epoch: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'event_stream_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(epoch, "0");
    }

    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).expect("backup parent");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("v23").to_string_lossy().into_owned(),
            },
            Some("backup-v23"),
        )
        .expect("create backup");
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("verify backup");
    assert!(verified.valid, "{verified:?}");

    // Missing conflict_decisions table is rejected.
    let bad_table = ws._tmp.path().join("bad-v23-table");
    copy_dir_recursive(Path::new(&backup.path), &bad_table);
    {
        let db = Connection::open(bad_table.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE conflict_decisions;").unwrap();
    }
    rehash_backup_manifest(&bad_table, |_| {});
    let verify_bad = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_table.to_string_lossy().into_owned(),
        })
        .expect("verify bad table");
    assert!(!verify_bad.valid);
    assert!(
        verify_bad.issues.iter().any(|issue| {
            issue.code == "catalog_integrity_failed"
                && issue.detail.as_deref().is_some_and(|detail| {
                    detail.contains("schema v23") && detail.contains("conflict_decisions")
                })
        }),
        "{verify_bad:?}"
    );

    // Missing required column is rejected before row validation.
    let bad_column = ws._tmp.path().join("bad-v23-column");
    copy_dir_recursive(Path::new(&backup.path), &bad_column);
    {
        let db = Connection::open(bad_column.join("catalog.db")).unwrap();
        db.execute_batch("ALTER TABLE conflict_decisions DROP COLUMN detail_json;")
            .unwrap();
    }
    rehash_backup_manifest(&bad_column, |_| {});
    let verify_column = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_column.to_string_lossy().into_owned(),
        })
        .expect("verify missing column");
    assert!(!verify_column.valid);
    assert!(
        verify_column.issues.iter().any(|issue| {
            issue.code == "catalog_integrity_failed"
                && issue.detail.as_deref().is_some_and(|detail| {
                    detail.contains("schema v23 tables/columns")
                        && detail.contains("conflict_decisions.detail_json")
                })
        }),
        "{verify_column:?}"
    );

    // Malformed decision rows (timestamp / kind / JSON / required fields) are rejected.
    for (name, sql, needle) in [
        (
            "timestamp",
            "UPDATE conflict_decisions SET created_at = 'not-a-time'",
            "invalid RFC3339 created_at",
        ),
        (
            "kind",
            "PRAGMA ignore_check_constraints = ON; UPDATE conflict_decisions SET kind = 'bogus';",
            "invalid kind",
        ),
        (
            "choices",
            "UPDATE conflict_decisions SET choices_json = '{\"bad\":1}'",
            "invalid choices_json",
        ),
        (
            "actor",
            "UPDATE conflict_decisions SET actor_json = '\"bad\"'",
            "invalid actor_json",
        ),
        (
            "detail",
            "UPDATE conflict_decisions SET detail_json = '[]'",
            "invalid detail_json",
        ),
        (
            "required",
            "UPDATE conflict_decisions SET asset_id = '', kind = 'metadata'",
            "empty asset_id",
        ),
    ] {
        let bad = ws._tmp.path().join(format!("bad-v23-{name}"));
        copy_dir_recursive(Path::new(&backup.path), &bad);
        {
            let db = Connection::open(bad.join("catalog.db")).unwrap();
            db.execute_batch(sql).unwrap();
        }
        rehash_backup_manifest(&bad, |_| {});
        let result = ws
            .admin
            .admin_backup_verify(&BackupVerifyParams {
                path: bad.to_string_lossy().into_owned(),
            })
            .expect("verify bad row");
        assert!(!result.valid, "{name}");
        assert!(
            result.issues.iter().any(|issue| {
                issue.detail.as_deref().is_some_and(|detail| {
                    detail.contains("conflict_decisions rows") && detail.contains(needle)
                })
            }),
            "{name}: {result:?}"
        );
    }
    let bad_restore = ws._tmp.path().join("bad-v23-restore");
    copy_dir_recursive(Path::new(&backup.path), &bad_restore);
    {
        let db = Connection::open(bad_restore.join("catalog.db")).unwrap();
        db.execute_batch("UPDATE conflict_decisions SET choices_json = '{\"bad\":1}'")
            .unwrap();
    }
    rehash_backup_manifest(&bad_restore, |_| {});
    let restore_error = expect_api(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: bad_restore.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-v23-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-v23"),
        ),
    );
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert!(
        serde_json::to_string(&restore_error.details)
            .unwrap_or_default()
            .contains("conflict_decisions rows"),
        "{restore_error:?}"
    );

    let restored_target = ws._tmp.path().join("restored-v23");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restored_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v23"),
        )
        .expect("restore v23");
    assert_eq!(restored.library_schema_version, 23);
    {
        let db = Connection::open(restored_target.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM conflict_decisions", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1, "restore preserves conflict decisions");
        let epoch: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'event_stream_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(epoch, "1", "restore bumps the event stream epoch");
    }

    // Simulate a v22 library: drop v23 artifacts and marker, then migrate.
    ws.stop();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute_batch(
            "DROP TABLE conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version = 23;",
        )
        .unwrap();
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(22);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
    ws.restart();
    let info = ws.admin.admin_server_info().expect("info");
    assert_eq!(info.server.library_schema_version, 23);
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v22-to-v23-")),
        "{backups:?}"
    );
    let asset = ws.get_asset(&asset_id);
    assert_eq!(asset.asset_id, asset_id);
    assert_eq!(asset.selected_version_id, version_id);
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='conflict_decisions'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    let epoch: String = db
        .query_row(
            "SELECT value FROM settings WHERE key = 'event_stream_epoch'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(epoch, "0");
}

// ---------------------------------------------------------------------------
// events.watch long polling, actor/diff and visibility
// ---------------------------------------------------------------------------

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

    // Session revocation interrupts a wait with a stable error.
    let cursor = latest_event_seq(&mut ws.admin);
    reset_marker(&marker_path);
    let handle = std::thread::spawn(move || {
        let started = Instant::now();
        let result = reader.events_watch(&EventsWatchParams {
            after_seq: Some(cursor),
            limit: Some(100),
            timeout_ms: Some(5000),
        });
        (result, started.elapsed())
    });
    wait_for_marker(&marker_path, 1);
    ws.admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: reader_id,
            },
            None,
        )
        .expect("revoke reader");
    let (revoked, revoked_elapsed) = handle.join().expect("join revoke");
    let revoked_error = expect_api(revoked);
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
        let error = expect_api(reader_call(&mut writer, "events.watch", params));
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
    reset_marker(&marker_path);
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
    wait_for_marker(&marker_path, 2);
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

fn reader_call(client: &mut ApiClient, method: &str, params: Value) -> Result<Value, ClientError> {
    client.call_value(method, params, None)
}

// ---------------------------------------------------------------------------
// assets.merge_metadata
// ---------------------------------------------------------------------------

#[test]
fn metadata_merge_conflicts_choices_history_policy_and_acl() {
    let mut ws = Workspace::start();
    ws.write("art.png", &texture_png(16, 8));
    ws.write("hidden.png", &texture_png(16, 8));
    let (asset_id, _) = import_one(
        &mut ws,
        metadata_item("art.png", "base title", vec!["orig"]),
    );
    let (hidden_asset, _) =
        import_one(&mut ws, metadata_item("hidden.png", "hidden asset", vec![]));
    let (_h1_id, _h1_token, mut h1) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "merge-human-one",
        CapabilityTier::MetadataWrite,
        "h1",
    );
    let (_h2_id, _h2_token, mut h2) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "merge-human-two",
        CapabilityTier::MetadataWrite,
        "h2",
    );
    let (ai_id, _ai_token, mut ai) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "merge-ai",
        CapabilityTier::MetadataWrite,
        "ai",
    );
    let _ = ai_id;

    // Rev 2 from H1.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 1,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    title: Some("A title".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("h1 title");

    // Unresolved conflict: no write, complete diff, no audit/event/decision.
    let decision_rows = |ws: &Workspace| -> i64 {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row("SELECT COUNT(*) FROM conflict_decisions", [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    let audit_count = |ws: &mut Workspace, command: &str| -> u64 {
        ws.admin
            .admin_audit_read(&AuditReadParams {
                after_seq: None,
                limit: Some(200),
                asset_id: Some(asset_id.clone()),
                session_id: None,
                command: Some(command.to_string()),
                result: None,
            })
            .expect("audit")
            .events
            .len() as u64
    };
    let unresolved = h2
        .assets_merge_metadata(
            &merge_metadata_params(&asset_id, 1, 2, json!({"title": "B title"}), None, false),
            None,
        )
        .expect("needs resolution");
    assert_eq!(unresolved.status, MetadataMergeStatus::NeedsResolution);
    assert_eq!(unresolved.conflicts.len(), 1);
    assert_eq!(unresolved.conflicts[0].field, "title");
    assert_eq!(unresolved.conflicts[0].base, json!("base title"));
    assert_eq!(unresolved.conflicts[0].local, json!("B title"));
    assert_eq!(unresolved.conflicts[0].current, json!("A title"));
    assert!(unresolved.applied_fields.is_empty());
    assert!(unresolved.metadata.as_ref().unwrap().revision == 2);
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 2);
    assert_eq!(decision_rows(&ws), 0);
    assert_eq!(audit_count(&mut ws, "assets.merge_metadata"), 0);

    // Resolve local => merged revision 3 with full decision record.
    let merged = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                1,
                2,
                json!({"title": "B title"}),
                Some(json!([{"field": "title", "decision": "local"}])),
                false,
            ),
            Some("merge-local"),
        )
        .expect("merge local");
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    assert_eq!(merged.revision, Some(3));
    assert_eq!(merged.applied_fields, vec!["title"]);
    assert_eq!(merged.decisions.len(), 1);
    assert_eq!(merged.decisions[0].field, "title");
    assert_eq!(merged.decisions[0].decision, MergeDecision::Local);
    assert_eq!(merged.decisions[0].chosen_value, Some(json!("B title")));
    let view = merged.metadata.as_ref().unwrap();
    assert_eq!(view.revision, 3);
    assert_eq!(view.fields.title.as_deref(), Some("B title"));
    assert_eq!(view.fields.tags, vec!["orig"]);
    let source = view.field_sources.get("title").expect("title source");
    assert_eq!(source.kind, FieldSourceKind::Human);
    assert_eq!(source.principal_id.as_deref(), Some("merge-human-two"));
    assert_eq!(view.history.len(), 3);
    assert_eq!(view.history[2].revision, 3);
    assert_eq!(decision_rows(&ws), 1);
    assert_eq!(audit_count(&mut ws, "assets.merge_metadata"), 1);
    let events = read_events(&mut ws.admin, 0).0;
    let merged_event = events
        .iter()
        .rev()
        .find(|event| event.event_type == "asset.metadata_merged")
        .expect("merged event");
    assert_eq!(merged_event.data["asset_id"], json!(asset_id));
    assert_eq!(merged_event.data["metadata_revision"], json!(3));
    assert_eq!(merged_event.data["previous_revision"], json!(2));
    assert_eq!(merged_event.data["changed_fields"], json!(["title"]));
    assert_eq!(merged_event.data["base_revision"], json!(1));
    assert_eq!(merged_event.data["expected_revision"], json!(2));
    assert_eq!(
        merged_event.data["actor"]["principal_id"],
        json!("merge-human-two")
    );
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    let (choices_json, actor_json, result_ref): (String, String, Option<String>) = db
        .query_row(
            "SELECT choices_json, actor_json, result_ref FROM conflict_decisions",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let choices: Value = serde_json::from_str(&choices_json).unwrap();
    assert_eq!(choices[0]["field"], json!("title"));
    assert_eq!(choices[0]["base"], json!("base title"));
    assert_eq!(choices[0]["local"], json!("B title"));
    assert_eq!(choices[0]["current"], json!("A title"));
    assert_eq!(choices[0]["final"], json!("B title"));
    assert_eq!(choices[0]["decision"], json!("local"));
    let actor: Value = serde_json::from_str(&actor_json).unwrap();
    assert_eq!(actor["principal_id"], json!("merge-human-two"));
    assert_eq!(result_ref.as_deref(), Some("3"));

    // Idempotent replay returns the original response and adds no rows.
    let replay = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                1,
                2,
                json!({"title": "B title"}),
                Some(json!([{"field": "title", "decision": "local"}])),
                false,
            ),
            Some("merge-local"),
        )
        .expect("merge replay");
    assert_eq!(replay, merged);
    assert_eq!(decision_rows(&ws), 1);
    assert_eq!(audit_count(&mut ws, "assets.merge_metadata"), 1);
    let reused = expect_api(h2.assets_merge_metadata(
        &merge_metadata_params(
            &asset_id,
            1,
            2,
            json!({"title": "different"}),
            Some(json!([{"field": "title", "decision": "local"}])),
            false,
        ),
        Some("merge-local"),
    ));
    assert_eq!(reused.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&reused, "reason"),
        Some("idempotency_key_reused_with_different_params")
    );

    // Auto merge keeps non-conflicting local fields and current conflicting choice.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 3,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    summary: Some("current summary".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("h1 summary");
    let auto = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                3,
                4,
                json!({"series": "local series", "summary": "other summary"}),
                Some(json!([{"field": "summary", "decision": "current"}])),
                false,
            ),
            None,
        )
        .expect("merge auto");
    assert_eq!(auto.status, MetadataMergeStatus::Merged);
    assert_eq!(auto.revision, Some(5));
    assert_eq!(auto.applied_fields, vec!["series"]);
    let fields = &auto.metadata.as_ref().unwrap().fields;
    assert_eq!(fields.title.as_deref(), Some("B title"));
    assert_eq!(fields.series.as_deref(), Some("local series"));
    assert_eq!(fields.summary.as_deref(), Some("current summary"));
    assert!(
        auto.decisions
            .iter()
            .any(|decision| decision.field == "summary"
                && decision.decision == MergeDecision::Current
                && decision.chosen_value == Some(json!("current summary")))
    );

    // Tags conflict resolved with manual value (controlled term normalization).
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 5,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    tags_add: Some(vec!["A".to_string()]),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("h1 tags");
    let manual = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                5,
                6,
                json!({"tags_add": ["B"]}),
                Some(json!([{"field": "tags", "decision": "manual", "value": ["gray", "A"]}])),
                false,
            ),
            None,
        )
        .expect("merge manual tags");
    assert_eq!(manual.status, MetadataMergeStatus::Merged);
    assert_eq!(manual.revision, Some(7));
    assert_eq!(manual.applied_fields, vec!["tags"]);
    assert_eq!(
        manual.metadata.as_ref().unwrap().fields.tags,
        vec!["灰白".to_string(), "A".to_string()]
    );
    assert_eq!(manual.decisions[0].decision, MergeDecision::Manual);
    assert_eq!(manual.decisions[0].chosen_value, Some(json!(["灰白", "A"])));

    // dry_run reports would_merge without writing anything.
    let before_audit = audit_count(&mut ws, "assets.merge_metadata");
    let before_rows = decision_rows(&ws);
    let dry = h2
        .assets_merge_metadata(
            &merge_metadata_params(&asset_id, 7, 7, json!({"notes": "dry note"}), None, true),
            None,
        )
        .expect("dry merge");
    assert_eq!(dry.status, MetadataMergeStatus::WouldMerge);
    assert_eq!(dry.applied_fields, vec!["notes"]);
    assert!(dry.revision == Some(7));
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 7);
    assert_eq!(audit_count(&mut ws, "assets.merge_metadata"), before_audit);
    assert_eq!(decision_rows(&ws), before_rows);

    // Stale revision includes current revision and metadata; invalid bases rejected.
    let stale = expect_api(h2.assets_merge_metadata(
        &merge_metadata_params(&asset_id, 7, 6, json!({"notes": "x"}), None, false),
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(stale.details["current"]["metadata_revision"], json!(7));
    assert_eq!(
        stale.details["current"]["metadata"]["fields"]["title"],
        json!("B title")
    );
    for base in [0u64, 8] {
        let error = expect_api(h2.assets_merge_metadata(
            &merge_metadata_params(&asset_id, base, 7, json!({"notes": "x"}), None, false),
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(detail_str(&error, "reason"), Some("invalid_base_revision"));
    }

    // Missing manual value / bad manual type / non-conflict / unknown / duplicate choices.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 7,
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
    .expect("h1 title 2");
    let base_params = json!({
        "asset_id": asset_id,
        "base_revision": 7,
        "expected_revision": 8,
        "patch": {"title": "H2 title"}
    });
    let with_choice = |choice: Value| -> Value {
        let mut params = base_params.clone();
        params["choices"] = json!([choice]);
        params
    };
    let missing_value = expect_api(h2.call_value(
        "assets.merge_metadata",
        with_choice(json!({"field": "title", "decision": "manual"})),
        None,
    ));
    assert_eq!(detail_str(&missing_value, "reason"), Some("missing_value"));
    let bad_type = expect_api(h2.call_value(
        "assets.merge_metadata",
        with_choice(json!({"field": "title", "decision": "manual", "value": 123})),
        None,
    ));
    assert_eq!(bad_type.code, ErrorCode::InvalidRequest);
    assert_eq!(detail_str(&bad_type, "field"), Some("title"));
    assert_eq!(detail_str(&bad_type, "reason"), Some("invalid_type"));
    let non_conflict = expect_api(h2.call_value(
        "assets.merge_metadata",
        with_choice(json!({"field": "summary", "decision": "local"})),
        None,
    ));
    assert_eq!(
        detail_str(&non_conflict, "reason"),
        Some("field_not_conflicting")
    );
    let unknown = expect_api(h2.call_value(
        "assets.merge_metadata",
        with_choice(json!({"field": "collections", "decision": "local"})),
        None,
    ));
    assert_eq!(detail_str(&unknown, "reason"), Some("unknown_field"));
    let duplicate = expect_api(h2.call_value(
        "assets.merge_metadata",
        {
            let mut params = base_params.clone();
            params["choices"] = json!([
                {"field": "title", "decision": "local"},
                {"field": "title", "decision": "current"}
            ]);
            params
        },
        None,
    ));
    assert_eq!(detail_str(&duplicate, "reason"), Some("duplicate_choice"));
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 8);

    // Manual title resolution succeeds.
    let manual_title = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                7,
                8,
                json!({"title": "H2 title"}),
                Some(json!([{"field": "title", "decision": "manual", "value": "manual title"}])),
                false,
            ),
            None,
        )
        .expect("manual title");
    assert_eq!(manual_title.status, MetadataMergeStatus::Merged);
    assert_eq!(manual_title.revision, Some(9));
    assert_eq!(
        manual_title
            .metadata
            .as_ref()
            .unwrap()
            .fields
            .title
            .as_deref(),
        Some("manual title")
    );

    // Field policy: AI cannot write restricted title; admin bypasses; human allowed.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "title".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict title");
    let policy_error = expect_api(ai.assets_merge_metadata(
        &merge_metadata_params(&asset_id, 9, 9, json!({"title": "AI title"}), None, false),
        None,
    ));
    assert_eq!(policy_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        detail_str(&policy_error, "reason"),
        Some("field_restricted")
    );
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 9);
    let admin_dry = ws
        .admin
        .assets_merge_metadata(
            &merge_metadata_params(&asset_id, 9, 9, json!({"title": "admin dry"}), None, true),
            None,
        )
        .expect("admin dry");
    assert_eq!(admin_dry.status, MetadataMergeStatus::WouldMerge);
    let human_title = h1
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                9,
                9,
                json!({"title": "human title"}),
                None,
                false,
            ),
            None,
        )
        .expect("human title");
    assert_eq!(human_title.status, MetadataMergeStatus::Merged);
    assert_eq!(human_title.revision, Some(10));

    // Human value protection: AI cannot overwrite a human-written notes value.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: asset_id.clone(),
                expected_metadata_revision: 10,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    notes: Some("human note".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("human notes");
    let protected = expect_api(ai.assets_merge_metadata(
        &merge_metadata_params(&asset_id, 11, 11, json!({"notes": "AI note"}), None, false),
        None,
    ));
    assert_eq!(protected.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&protected, "reason"),
        Some("human_value_protected")
    );
    assert_eq!(ws.get_asset(&asset_id).metadata_revision, 11);
    let human_note = h2
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                11,
                11,
                json!({"notes": "merged human note"}),
                None,
                false,
            ),
            None,
        )
        .expect("human merge notes");
    assert_eq!(human_note.revision, Some(12));

    // ACL: hidden asset not_found; hidden field field_out_of_scope; response filtered.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-ai".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow asset");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-ai".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["notes".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny notes");
    let hidden = expect_api(ai.assets_merge_metadata(
        &merge_metadata_params(&hidden_asset, 1, 1, json!({"summary": "x"}), None, false),
        None,
    ));
    assert_eq!(hidden.code, ErrorCode::NotFound);
    let hidden_field = expect_api(ai.assets_merge_metadata(
        &merge_metadata_params(&asset_id, 12, 12, json!({"notes": "x"}), None, false),
        None,
    ));
    assert_eq!(hidden_field.code, ErrorCode::OutOfScope);
    assert_eq!(
        detail_str(&hidden_field, "reason"),
        Some("field_out_of_scope")
    );
    let filtered = ai
        .assets_merge_metadata(
            &merge_metadata_params(
                &asset_id,
                12,
                12,
                json!({"category": "acl-cat"}),
                None,
                false,
            ),
            Some("acl-merge-key"),
        )
        .expect("acl merge");
    assert_eq!(filtered.status, MetadataMergeStatus::Merged);
    assert_eq!(filtered.revision, Some(13));
    let filtered_metadata = filtered.metadata.as_ref().unwrap();
    assert!(filtered_metadata.fields.notes.is_none());
    assert!(!filtered_metadata.field_sources.contains_key("notes"));
    assert!(
        !filtered_metadata
            .history
            .iter()
            .flat_map(|entry| entry.changes.iter())
            .any(|change| change.field == "notes")
    );
    // Idempotent replay under a now-hidden asset is trimmed by current access.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-ai".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny all");
    let replay_hidden = expect_api(ai.assets_merge_metadata(
        &merge_metadata_params(
            &asset_id,
            12,
            12,
            json!({"category": "acl-cat"}),
            None,
            false,
        ),
        Some("acl-merge-key"),
    ));
    assert_eq!(replay_hidden.code, ErrorCode::NotFound);

    // Admin can list persisted decisions with filters and pagination.
    let listed = ws
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(asset_id.clone()),
            kind: Some(ConflictDecisionKind::Metadata),
            limit: Some(2),
            cursor: None,
        })
        .expect("list decisions");
    assert!(!listed.decisions.is_empty());
    assert!(listed.decisions.len() <= 2);
    assert!(
        listed
            .decisions
            .iter()
            .all(|decision| decision.kind == ConflictDecisionKind::Metadata
                && decision.asset_id == asset_id)
    );
    if listed.has_more {
        let next = ws
            .admin
            .admin_conflict_decisions_list(&ConflictDecisionListParams {
                asset_id: Some(asset_id.clone()),
                kind: Some(ConflictDecisionKind::Metadata),
                limit: Some(2),
                cursor: listed.next_cursor.clone(),
            })
            .expect("list decisions next");
        assert!(
            next.decisions.iter().all(
                |decision| decision.decision_id != listed.decisions.last().unwrap().decision_id
            )
        );
    }
    assert_eq!(
        expect_api(
            ws.admin
                .admin_conflict_decisions_list(&ConflictDecisionListParams {
                    asset_id: None,
                    kind: None,
                    limit: None,
                    cursor: Some("missing".to_string()),
                })
        )
        .code,
        ErrorCode::InvalidRequest
    );
}

// ---------------------------------------------------------------------------
// assets.merge_frame_structure
// ---------------------------------------------------------------------------

#[test]
fn frame_structure_merge_versions_diff_audit_and_acl() {
    let mut ws = Workspace::start();
    ws.write("frames.png", &texture_png(16, 8));
    ws.write("other.png", &texture_png(16, 8));
    let (asset_id, v1) = import_one(&mut ws, frame_item("frames.png", "mergeframealpha", 12.0));
    let (other_asset, _) = import_one(&mut ws, frame_item("other.png", "other-frame", 12.0));
    let (h1_id, _h1_token, mut h1) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "frame-human-one",
        CapabilityTier::FullContentWrite,
        "h1",
    );
    let (_h2_id, _h2_token, mut h2) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "frame-human-two",
        CapabilityTier::FullContentWrite,
        "h2",
    );
    let (ai_id, _ai_token, mut ai) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "frame-ai",
        CapabilityTier::FullContentWrite,
        "ai",
    );
    let _ = ai_id;

    // A (H1) based on v1 creates v2 with fps 24.
    let set = h1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                frame_structure: grid_spec(24.0),
                dry_run: None,
            },
            None,
        )
        .expect("set fps 24");
    let v2 = set.current_version_id.clone();
    assert_eq!(set.version.as_ref().unwrap().version_number, 2);

    // B (H2) still expects v1 => stale_version with current summary.
    let stale = expect_api(h2.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v1, grid_spec(30.0), None, false),
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);
    assert_eq!(stale.details["current"]["current_version_id"], json!(v2));
    assert_eq!(stale.details["current"]["version_number"], json!(2));
    assert_eq!(
        stale.details["current"]["frame_structure_summary"]["fps"],
        json!(24.0)
    );
    assert_eq!(stale.details["base_version_id"], json!(v1));
    assert!(
        stale.details["current"].get("version").is_none(),
        "stale_version details.current must only carry contracted fields: {stale:?}"
    );

    // B dry_run merge based on v1 expected v2.
    let dry = h2
        .assets_merge_frame_structure(
            &merge_frame_params(
                &asset_id,
                &v1,
                &v2,
                grid_spec(30.0),
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
                true,
            ),
            None,
        )
        .expect("dry frame merge");
    assert_eq!(dry.status, FrameStructureMergeStatus::WouldMerge);
    assert!(dry.version_id.is_none());
    assert!(dry.version_number.is_none());
    assert_eq!(dry.summary.as_ref().unwrap().fps, Some(30.0));
    assert_eq!(
        dry.diff.as_ref().unwrap().sequences_changed[0].fields,
        vec!["fps"]
    );
    assert_eq!(dry.decisions.len(), 1);
    assert_eq!(ws.get_asset(&asset_id).current_version_id, v2);

    // Formal merge creates v3, records decision/audit/events, preserves history.
    let merged = h2
        .assets_merge_frame_structure(
            &merge_frame_params(
                &asset_id,
                &v1,
                &v2,
                grid_spec(30.0),
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
                false,
            ),
            Some("frame-merge-key"),
        )
        .expect("merge frame");
    assert_eq!(merged.status, FrameStructureMergeStatus::Merged);
    let v3 = merged.version_id.clone().expect("v3");
    assert_eq!(merged.version_number, Some(3));
    assert_eq!(merged.summary.as_ref().unwrap().fps, Some(30.0));
    assert_eq!(merged.asset_id, asset_id);
    assert_eq!(merged.base_version_id, v1);
    assert_eq!(merged.expected_version_id, v2);
    let replay = h2
        .assets_merge_frame_structure(
            &merge_frame_params(
                &asset_id,
                &v1,
                &v2,
                grid_spec(30.0),
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
                false,
            ),
            Some("frame-merge-key"),
        )
        .expect("replay merge frame");
    assert_eq!(replay, merged);
    let reused = expect_api(h2.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v2, grid_spec(45.0), None, false),
        Some("frame-merge-key"),
    ));
    assert_eq!(reused.code, ErrorCode::Conflict);

    // History v1/v2/v3 remains readable and current version is v3.
    let current = ws.get_asset(&asset_id);
    assert_eq!(current.current_version_id, v3);
    assert_eq!(current.selected_version_id, v3);
    assert_eq!(current.version.sequences[0].fps, Some(30.0));
    for (version_id, expected_number, expected_fps, expected_origin) in [
        (v1.as_str(), 1u32, 12.0f64, VersionOrigin::Import),
        (v2.as_str(), 2, 24.0, VersionOrigin::StructureUpdate),
        (v3.as_str(), 3, 30.0, VersionOrigin::StructureUpdate),
    ] {
        let result = ws
            .admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.to_string()),
                }],
                include_suggestions: None,
            })
            .expect("get version");
        let asset = result.items[0].asset.as_ref().expect("asset");
        assert_eq!(asset.selected_version_id, version_id);
        assert_eq!(asset.version.version_number, expected_number);
        assert_eq!(asset.version.sequences[0].fps, Some(expected_fps));
        assert_eq!(asset.version.origin, expected_origin);
        assert_eq!(asset.version.file_refs, current.version.file_refs);
    }
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    let (kind, base_ref, expected_ref, result_ref, choices_json, actor_json): (
        String,
        String,
        String,
        Option<String>,
        String,
        String,
    ) = db
        .query_row(
            "SELECT kind, base_ref, expected_ref, result_ref, choices_json, actor_json
             FROM conflict_decisions WHERE kind = 'frame_structure'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(kind, "frame_structure");
    assert_eq!(base_ref, v1);
    assert_eq!(expected_ref, v2);
    assert_eq!(result_ref.as_deref(), Some(v3.as_str()));
    let choices: Value = serde_json::from_str(&choices_json).unwrap();
    assert_eq!(choices["summary"]["fps"], json!(30.0));
    assert_eq!(choices["choices"][0]["field"], json!("fps"));
    assert_eq!(choices["choices"][0]["decision"], json!("manual"));
    let actor: Value = serde_json::from_str(&actor_json).unwrap();
    assert_eq!(actor["principal_id"], json!("frame-human-two"));

    let events = read_events(&mut ws.admin, 0).0;
    let merged_event = events
        .iter()
        .rev()
        .find(|event| event.event_type == "asset.frame_structure_merged")
        .expect("frame merge event");
    assert_eq!(merged_event.data["asset_id"], json!(asset_id));
    assert_eq!(merged_event.data["base_version_id"], json!(v1));
    assert_eq!(merged_event.data["expected_version_id"], json!(v2));
    assert_eq!(merged_event.data["version_id"], json!(v3));
    assert_eq!(merged_event.data["previous_version_id"], json!(v2));
    assert_eq!(
        merged_event.data["actor"]["principal_id"],
        json!("frame-human-two")
    );
    let version_event = events
        .iter()
        .rev()
        .find(|event| {
            event.event_type == "asset.version_created" && event.data["version_id"] == json!(v3)
        })
        .expect("version event");
    assert_eq!(version_event.data["origin"], json!("structure_update"));
    assert_eq!(
        version_event.data["actor"]["principal_id"],
        json!("frame-human-two")
    );
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(100),
            asset_id: Some(asset_id.clone()),
            session_id: None,
            command: Some("assets.merge_frame_structure".to_string()),
            result: None,
        })
        .expect("audit");
    assert_eq!(audit.events.len(), 1);
    assert_eq!(audit.events[0].detail["base_version_id"], json!(v1));
    assert_eq!(audit.events[0].detail["version_id"], json!(v3));

    // Search only points at the current version (poll until reconcile completes).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let search = ws
            .admin
            .assets_search(&SearchParams {
                query: Some("mergeframealpha".to_string()),
                filters: SearchFilters::default(),
                limit: Some(10),
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("search");
        if let Some(card) = search.items.iter().find(|card| card.asset_id == asset_id)
            && card.version_id == v3
        {
            break;
        }
        assert!(Instant::now() < deadline, "search did not refresh to {v3}");
        std::thread::sleep(Duration::from_millis(50));
    }

    // No-changes and invalid structure / base validation.
    let unchanged = h2
        .assets_merge_frame_structure(
            &merge_frame_params(&asset_id, &v1, &v3, grid_spec(30.0), None, false),
            None,
        )
        .expect("unchanged merge");
    assert_eq!(unchanged.status, FrameStructureMergeStatus::NoChanges);
    assert!(unchanged.version_id.is_none());
    assert!(!unchanged.diff.as_ref().unwrap().changed);
    let mut bad = grid_spec(30.0);
    bad.grid.as_mut().unwrap().cell = [100, 100];
    let invalid = expect_api(h2.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v3, bad, None, false),
        None,
    ));
    assert_eq!(invalid.code, ErrorCode::InvalidRequest);
    assert_eq!(detail_str(&invalid, "reason"), Some("grid_out_of_bounds"));
    for base in ["missing-base-version", other_asset.as_str()] {
        let error = expect_api(h2.assets_merge_frame_structure(
            &merge_frame_params(&asset_id, base, &v3, grid_spec(30.0), None, false),
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(detail_str(&error, "reason"), Some("invalid_base_version"));
    }

    // Read-only session lacks capability; ACL-hidden asset is not_found.
    let (_ro_id, _ro_token, mut ro) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "frame-reader",
        CapabilityTier::ReadOnly,
        "ro",
    );
    let denied = expect_api(ro.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v3, grid_spec(30.0), None, false),
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "frame-ai".to_string(),
                effect: AccessEffect::Deny,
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
        .expect("deny ai");
    let hidden = expect_api(ai.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v1, &v3, grid_spec(30.0), None, false),
        None,
    ));
    assert_eq!(hidden.code, ErrorCode::NotFound);

    // Concurrent merges: H1 and H2 both target v3; first wins, second gets stale.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "frame-ai".to_string(),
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
        .expect("allow ai");
    let first = h1
        .assets_merge_frame_structure(
            &merge_frame_params(&asset_id, &v3, &v3, grid_spec(36.0), None, false),
            None,
        )
        .expect("first concurrent merge");
    let v4 = first.version_id.clone().expect("v4");
    assert_eq!(first.version_number, Some(4));
    let second = expect_api(h2.assets_merge_frame_structure(
        &merge_frame_params(&asset_id, &v3, &v3, grid_spec(48.0), None, false),
        None,
    ));
    assert_eq!(second.code, ErrorCode::StaleVersion);
    assert_eq!(second.details["current"]["current_version_id"], json!(v4));
    let retried = h2
        .assets_merge_frame_structure(
            &merge_frame_params(&asset_id, &v3, &v4, grid_spec(48.0), None, false),
            None,
        )
        .expect("retry merge");
    let v5 = retried.version_id.clone().expect("v5");
    assert_eq!(retried.version_number, Some(5));
    // Revoking H1 leaves H2 able to continue editing.
    ws.admin
        .admin_session_revoke(&RevokeSessionParams { session_id: h1_id }, None)
        .expect("revoke h1");
    let revoked = expect_api(h1.assets_get(&AssetsGetParams {
        items: vec![AssetGetRequest {
            asset_id: asset_id.clone(),
            version_id: None,
        }],
        include_suggestions: None,
    }));
    assert_eq!(revoked.code, ErrorCode::Unauthenticated);
    let continued = h2
        .assets_merge_frame_structure(
            &merge_frame_params(&asset_id, &v4, &v5, grid_spec(60.0), None, false),
            None,
        )
        .expect("continue after revoke");
    assert_eq!(continued.version_number, Some(6));
    assert_eq!(ws.get_asset(&asset_id).version.sequences[0].fps, Some(60.0));
}

// ---------------------------------------------------------------------------
// Reconnection, Collaboration End-to-End
// ---------------------------------------------------------------------------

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
    let ai1_denied = expect_api(ai1.assets_get(&AssetsGetParams {
        items: vec![AssetGetRequest {
            asset_id: asset_a.clone(),
            version_id: None,
        }],
        include_suggestions: None,
    }));
    assert_eq!(ai1_denied.code, ErrorCode::Unauthenticated);
    assert_eq!(detail_str(&ai1_denied, "reason"), Some("session_revoked"));
    let _ = ai1_token;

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
    assert_eq!(view_a.current_version_id, v3);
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
            .any(|delivery| delivery.delivery_id == export.delivery_id)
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
    let (restored_proc, mut restored_admin) =
        CoreProc::start(&restored_target, &restored_runtime, &restored_log, &envs);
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
    let old_error = expect_api(old_client.session_info());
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
    assert_eq!(view_a.current_version_id, v3);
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
            .any(|delivery| delivery.delivery_id == export.delivery_id)
    );
    restored_proc.stop();
    let _ = h2_id;
    let _ = ai2_id;
}

// ---------------------------------------------------------------------------
// Phase 6.3 review regressions: ACL decisions, restricted merge approvals,
// validation order and frame event visibility
// ---------------------------------------------------------------------------

#[test]
fn metadata_merge_acl_full_decisions_events_and_relaxed_replay() {
    let mut ws = Workspace::start();
    ws.write("a.png", &texture_png(16, 8));
    ws.write("b.png", &texture_png(16, 8));
    ws.write("h.png", &texture_png(16, 8));
    let (asset_a, _) = import_one(&mut ws, metadata_item("a.png", "acl-merge-a", vec![]));
    let (asset_b, _) = import_one(&mut ws, metadata_item("b.png", "acl-merge-b", vec![]));
    let (asset_h, _) = import_one(&mut ws, metadata_item("h.png", "acl-merge-h", vec![]));
    ws.admin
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
                        relations_add: Some(vec![RelationRef {
                            kind: RelationKind::References,
                            asset_id: asset_h.clone(),
                        }]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("seed hidden relation");
    let (_session_id, _token, mut principal) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "merge-acl-relations",
        CapabilityTier::MetadataWrite,
        "rel-adapter",
    );
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Human,
                principal_id: "merge-acl-relations".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_a.clone(), asset_b.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow visible assets");
    let patch = json!({
        "relations_add": [
            {"kind": "references", "asset_id": asset_h},
            {"kind": "references", "asset_id": asset_b}
        ]
    });
    let choices = Some(json!([{"field": "relations", "decision": "local"}]));
    let before = latest_event_seq(&mut ws.admin);
    let merged = principal
        .assets_merge_metadata(
            &merge_metadata_params(&asset_a, 1, 2, patch.clone(), choices.clone(), false),
            Some("acl-rel-merge"),
        )
        .expect("restricted relations merge");
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    assert_eq!(merged.revision, Some(3));
    assert_eq!(merged.applied_fields, vec!["relations"]);
    let visible_relations: BTreeSet<String> = merged
        .metadata
        .as_ref()
        .unwrap()
        .fields
        .relations
        .iter()
        .map(|relation| relation.asset_id.clone())
        .collect();
    assert_eq!(visible_relations, BTreeSet::from([asset_b.clone()]));
    let chosen = merged.decisions[0]
        .chosen_value
        .clone()
        .expect("chosen value");
    assert_eq!(
        relation_asset_ids(&chosen),
        BTreeSet::from([asset_b.clone()])
    );
    assert!(!serde_json::to_string(&merged).unwrap().contains(&asset_h));

    // Data event is trimmed for the restricted caller while the stored event
    // and decision records keep the complete relation target list.
    let (data_events, _, _) = read_events(&mut principal, before);
    let data_event = data_events
        .iter()
        .rev()
        .find(|event| {
            event.event_type == "asset.metadata_merged" && event.data["asset_id"] == json!(asset_a)
        })
        .expect("data metadata_merged event");
    let data_event_ids = relation_asset_ids(&data_event.data["decisions"][0]["chosen_value"]);
    assert_eq!(data_event_ids, BTreeSet::from([asset_b.clone()]));
    assert!(
        !serde_json::to_string(data_event)
            .unwrap()
            .contains(&asset_h)
    );

    let (admin_events, _, _) = read_events(&mut ws.admin, before);
    let admin_event = admin_events
        .iter()
        .rev()
        .find(|event| {
            event.event_type == "asset.metadata_merged" && event.data["asset_id"] == json!(asset_a)
        })
        .expect("admin metadata_merged event");
    assert_eq!(
        relation_asset_ids(&admin_event.data["decisions"][0]["chosen_value"]),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
    let audits = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(100),
            asset_id: Some(asset_a.clone()),
            session_id: None,
            command: Some("assets.merge_metadata".to_string()),
            result: None,
        })
        .expect("merge audit");
    let audit = audits.events.last().expect("latest merge audit");
    assert_eq!(
        relation_asset_ids(&audit.detail["decisions"][0]["chosen_value"]),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
    let decisions = ws
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(asset_a.clone()),
            kind: Some(ConflictDecisionKind::Metadata),
            limit: Some(10),
            cursor: None,
        })
        .expect("decisions");
    let decision = decisions.decisions.first().expect("decision");
    assert_eq!(
        relation_asset_ids(&decision.choices[0]["final"]),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
    assert_eq!(
        relation_asset_ids(&decision.detail["decisions"][0]["chosen_value"]),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );

    // Replay while still restricted stays filtered.
    let restricted_replay = principal
        .assets_merge_metadata(
            &merge_metadata_params(&asset_a, 1, 2, patch.clone(), choices.clone(), false),
            Some("acl-rel-merge"),
        )
        .expect("restricted replay");
    assert_eq!(
        relation_asset_ids(&restricted_replay.decisions[0].chosen_value.clone().unwrap()),
        BTreeSet::from([asset_b.clone()])
    );
    assert!(
        !serde_json::to_string(&restricted_replay)
            .unwrap()
            .contains(&asset_h)
    );

    // Once the hidden target becomes readable, the same idempotent replay
    // returns the complete stored result.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Human,
                principal_id: "merge-acl-relations".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_h.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow hidden target");
    let relaxed_replay = principal
        .assets_merge_metadata(
            &merge_metadata_params(&asset_a, 1, 2, patch, choices, false),
            Some("acl-rel-merge"),
        )
        .expect("relaxed replay");
    assert_eq!(
        relation_asset_ids(&relaxed_replay.decisions[0].chosen_value.clone().unwrap()),
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
    let relaxed_relations: BTreeSet<String> = relaxed_replay
        .metadata
        .as_ref()
        .unwrap()
        .fields
        .relations
        .iter()
        .map(|relation| relation.asset_id.clone())
        .collect();
    assert_eq!(
        relaxed_relations,
        BTreeSet::from([asset_b.clone(), asset_h.clone()])
    );
}

#[test]
fn metadata_merge_restricted_field_approval_and_no_changes_policy() {
    let mut ws = Workspace::start();
    ws.write("art.png", &texture_png(16, 8));
    let (asset_id, _) = import_one(&mut ws, metadata_item("art.png", "policy title", vec!["t"]));
    let (_ai_id, _ai_token, mut ai) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "merge-policy-ai",
        CapabilityTier::MetadataWrite,
        "ai-merge",
    );
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "title".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict title");
    let base_params = json!({
        "asset_id": asset_id,
        "base_revision": 1,
        "expected_revision": 1,
        "patch": {"title": "AI title"}
    });
    let denied = expect_api(ai.call_value("assets.merge_metadata", base_params.clone(), None));
    assert_eq!(denied.code, ErrorCode::OutOfScope);
    assert_eq!(detail_str(&denied, "reason"), Some("field_restricted"));
    assert_eq!(denied.details["approval_required"], json!(true));
    assert_eq!(
        detail_str(&denied, "approval_action"),
        Some("assets.merge_metadata")
    );
    let approval_id = denied.details["approval_id"]
        .as_str()
        .expect("merge approval id")
        .to_string();
    assert!(denied.details["expires_at"].is_string());
    // Repeating the same request reuses the pending approval.
    let denied_again =
        expect_api(ai.call_value("assets.merge_metadata", base_params.clone(), None));
    assert_eq!(denied_again.details["approval_id"], json!(approval_id));
    // dry_run neither attaches nor creates an approval.
    let mut dry = base_params.clone();
    dry["dry_run"] = json!(true);
    let dry_error = expect_api(ai.call_value("assets.merge_metadata", dry, None));
    assert_eq!(detail_str(&dry_error, "reason"), Some("field_restricted"));
    assert!(!dry_error.details.contains_key("approval_required"));

    // A no-change merge that still touches a restricted field is guarded and
    // can execute through the same approval flow.
    let no_change_params = json!({
        "asset_id": asset_id,
        "base_revision": 1,
        "expected_revision": 1,
        "patch": {"title": "policy title"}
    });
    let no_change_denied =
        expect_api(ai.call_value("assets.merge_metadata", no_change_params.clone(), None));
    assert_eq!(
        detail_str(&no_change_denied, "reason"),
        Some("field_restricted")
    );
    let no_change_approval = no_change_denied.details["approval_id"]
        .as_str()
        .expect("no-change approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: no_change_approval.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve no-change merge");
    let mut no_change_retry = no_change_params;
    no_change_retry["approval_id"] = json!(no_change_approval);
    let no_change_value = ai
        .call_value(
            "assets.merge_metadata",
            no_change_retry,
            Some("merge-no-change"),
        )
        .expect("approved no-change merge");
    let no_change: MetadataMergeResult =
        serde_json::from_value(no_change_value).expect("no-change result");
    assert_eq!(no_change.status, MetadataMergeStatus::NoChanges);
    assert_eq!(no_change.revision, Some(1));
    let consumed_no_change = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: no_change_approval,
        })
        .expect("get no-change approval");
    assert_eq!(consumed_no_change.status, ApprovalStatus::Consumed);

    // Denied approvals never execute.
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Deny,
                reason: Some("no".to_string()),
            },
            None,
        )
        .expect("deny merge approval");
    let mut denied_retry = base_params.clone();
    denied_retry["approval_id"] = json!(approval_id);
    let denied_error = expect_api(ai.call_value("assets.merge_metadata", denied_retry, None));
    assert_eq!(denied_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&denied_error, "reason"),
        Some("approval_not_approved")
    );
    assert_eq!(detail_str(&denied_error, "status"), Some("denied"));

    // Fresh approval: payload changes and revision changes are rejected.
    let fresh = expect_api(ai.call_value("assets.merge_metadata", base_params.clone(), None));
    let second_id = fresh.details["approval_id"]
        .as_str()
        .expect("second approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: second_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve second");
    let mut changed = base_params.clone();
    changed["approval_id"] = json!(second_id);
    changed["patch"] = json!({"title": "different AI title"});
    let payload_error = expect_api(ai.call_value("assets.merge_metadata", changed, None));
    assert_eq!(payload_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&payload_error, "reason"),
        Some("approval_payload_mismatch")
    );
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("revision two".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("bump revision");
    let mut stale_retry = base_params.clone();
    stale_retry["approval_id"] = json!(second_id);
    let preview_error = expect_api(ai.call_value("assets.merge_metadata", stale_retry, None));
    assert_eq!(preview_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&preview_error, "reason"),
        Some("approval_preview_mismatch")
    );
    let still_approved = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: second_id,
        })
        .expect("still approved");
    assert_eq!(still_approved.status, ApprovalStatus::Approved);

    let rev2_params = json!({
        "asset_id": asset_id,
        "base_revision": 1,
        "expected_revision": 2,
        "patch": {"title": "AI title"}
    });
    let third_denied =
        expect_api(ai.call_value("assets.merge_metadata", rev2_params.clone(), None));
    let third_id = third_denied.details["approval_id"]
        .as_str()
        .expect("third approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: third_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve third");
    let mut third_retry = rev2_params.clone();
    third_retry["approval_id"] = json!(third_id);
    let merged_value = ai
        .call_value(
            "assets.merge_metadata",
            third_retry.clone(),
            Some("merge-approved-key"),
        )
        .expect("approved merge");
    let merged: MetadataMergeResult =
        serde_json::from_value(merged_value.clone()).expect("merged result");
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    assert_eq!(merged.revision, Some(3));
    assert_eq!(
        merged.metadata.as_ref().unwrap().fields.title.as_deref(),
        Some("AI title")
    );
    let consumed = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: third_id.clone(),
        })
        .expect("consumed merge approval");
    assert_eq!(consumed.status, ApprovalStatus::Consumed);
    assert_eq!(
        consumed.execution_result.as_ref().unwrap()["status"],
        json!("merged")
    );
    assert_eq!(
        consumed.execution_result.as_ref().unwrap()["success_count"],
        json!(1)
    );
    assert_eq!(
        consumed.execution_result.as_ref().unwrap()["failure_count"],
        json!(0)
    );
    let audits = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(200),
            asset_id: Some(asset_id.clone()),
            session_id: None,
            command: Some("assets.merge_metadata".to_string()),
            result: None,
        })
        .expect("merge audits");
    assert!(
        audits
            .events
            .iter()
            .any(|entry| { entry.detail.get("approval_id") == Some(&json!(third_id.clone())) })
    );
    let admin_events = read_events(&mut ws.admin, 0).0;
    assert!(admin_events.iter().any(|event| {
        event.event_type == "approval.executed"
            && event.data["approval_id"] == json!(third_id.clone())
    }));

    // Same-key replay works after consumption; a new retry is rejected.
    let replayed = ai
        .call_value(
            "assets.merge_metadata",
            third_retry.clone(),
            Some("merge-approved-key"),
        )
        .expect("approved merge replay");
    assert_eq!(replayed, merged_value);
    let consumed_retry = expect_api(ai.call_value("assets.merge_metadata", third_retry, None));
    assert_eq!(consumed_retry.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&consumed_retry, "reason"),
        Some("approval_not_approved")
    );
    assert_eq!(detail_str(&consumed_retry, "status"), Some("consumed"));

    // Revoked and expired approvals do not execute.
    let rev3_params = json!({
        "asset_id": asset_id,
        "base_revision": 3,
        "expected_revision": 3,
        "patch": {"title": "AI title two"}
    });
    let revoke_denied =
        expect_api(ai.call_value("assets.merge_metadata", rev3_params.clone(), None));
    let revoke_id = revoke_denied.details["approval_id"]
        .as_str()
        .expect("revoke approval id")
        .to_string();
    ws.admin
        .admin_approval_revoke(
            &ApprovalRevokeParams {
                approval_id: revoke_id.clone(),
                reason: Some("revoked".to_string()),
            },
            None,
        )
        .expect("revoke approval");
    let mut revoke_retry = rev3_params.clone();
    revoke_retry["approval_id"] = json!(revoke_id);
    let revoked_error = expect_api(ai.call_value("assets.merge_metadata", revoke_retry, None));
    assert_eq!(revoked_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&revoked_error, "reason"),
        Some("approval_not_approved")
    );
    assert_eq!(detail_str(&revoked_error, "status"), Some("revoked"));

    let expire_denied =
        expect_api(ai.call_value("assets.merge_metadata", rev3_params.clone(), None));
    let expire_id = expire_denied.details["approval_id"]
        .as_str()
        .expect("expire approval id")
        .to_string();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db.execute(
            "UPDATE approvals SET expires_epoch = 1, expires_at = '2000-01-01T00:00:00Z'
             WHERE approval_id = ?1",
            [&expire_id],
        )
        .unwrap();
    }
    let mut expire_retry = rev3_params;
    expire_retry["approval_id"] = json!(expire_id);
    let expired_error = expect_api(ai.call_value("assets.merge_metadata", expire_retry, None));
    assert_eq!(expired_error.code, ErrorCode::Conflict);
    assert_eq!(
        detail_str(&expired_error, "reason"),
        Some("approval_expired")
    );

    // Explicit approval.request for assets.merge_metadata binds the payload.
    let request_action_params = json!({
        "asset_id": asset_id,
        "base_revision": 3,
        "expected_revision": 3,
        "patch": {"title": "explicit request title"}
    });
    let requested = ai
        .call_value(
            "approval.request",
            json!({
                "action": "assets.merge_metadata",
                "params": request_action_params
            }),
            None,
        )
        .expect("request merge approval");
    let requested: ApprovalView = serde_json::from_value(requested).expect("approval view");
    assert_eq!(requested.action, "assets.merge_metadata");
    assert_eq!(requested.status, ApprovalStatus::Pending);
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: requested.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve explicit merge request");
    let mut explicit_merge = request_action_params;
    explicit_merge["approval_id"] = json!(requested.approval_id);
    let explicit_result: MetadataMergeResult = serde_json::from_value(
        ai.call_value("assets.merge_metadata", explicit_merge, None)
            .expect("explicit approved merge"),
    )
    .expect("explicit result");
    assert_eq!(explicit_result.status, MetadataMergeStatus::Merged);
    assert_eq!(explicit_result.revision, Some(4));
    assert_eq!(
        explicit_result
            .metadata
            .as_ref()
            .unwrap()
            .fields
            .title
            .as_deref(),
        Some("explicit request title")
    );
}

#[test]
fn metadata_merge_validation_order_and_frame_event_field_visibility() {
    let mut ws = Workspace::start();
    ws.write("art.png", &texture_png(16, 8));
    let (asset_id, _) = import_one(&mut ws, metadata_item("art.png", "order asset", vec![]));
    let (_ai_id, _ai_token, mut ai) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "merge-order-ai",
        CapabilityTier::MetadataWrite,
        "order-ai",
    );
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-order-ai".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow asset");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-order-ai".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["notes".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny notes");
    // stale_revision precedes invalid_base_revision and field_out_of_scope.
    let stale = expect_api(ai.call_value(
        "assets.merge_metadata",
        json!({
            "asset_id": asset_id,
            "base_revision": 0,
            "expected_revision": 0,
            "patch": {"notes": "x"}
        }),
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    // invalid_base_revision precedes field_out_of_scope even when the patch
    // touches an unreadable field.
    let invalid_base = expect_api(ai.call_value(
        "assets.merge_metadata",
        json!({
            "asset_id": asset_id,
            "base_revision": 0,
            "expected_revision": 1,
            "patch": {"notes": "x"}
        }),
        None,
    ));
    assert_eq!(invalid_base.code, ErrorCode::InvalidRequest);
    assert_eq!(
        detail_str(&invalid_base, "reason"),
        Some("invalid_base_revision")
    );
    let hidden_field = expect_api(ai.call_value(
        "assets.merge_metadata",
        json!({
            "asset_id": asset_id,
            "base_revision": 1,
            "expected_revision": 1,
            "patch": {"notes": "x"}
        }),
        None,
    ));
    assert_eq!(hidden_field.code, ErrorCode::OutOfScope);
    assert_eq!(
        detail_str(&hidden_field, "reason"),
        Some("field_out_of_scope")
    );

    // Frame-structure merge events stay visible under metadata field ACLs and
    // their decision values are not treated as metadata relation fields.
    ws.write("frames.png", &texture_png(16, 8));
    ws.write("linked.png", &texture_png(16, 8));
    let (_frame_asset, v1) =
        import_one(&mut ws, frame_item("frames.png", "frame event asset", 12.0));
    let (linked_asset, _) =
        import_one(&mut ws, metadata_item("linked.png", "linked asset", vec![]));
    let (_writer_id, _writer_token, mut writer) = issue_data(
        &mut ws,
        PrincipalKind::Human,
        "frame-event-writer",
        CapabilityTier::FullContentWrite,
        "frame-writer",
    );
    let (_reader_id, _reader_token, mut reader) = issue_data(
        &mut ws,
        PrincipalKind::Ai,
        "frame-event-reader",
        CapabilityTier::ReadOnly,
        "frame-reader",
    );
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "frame-event-reader".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![_frame_asset.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["title".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow frame asset title only");
    let before = latest_event_seq(&mut ws.admin);
    let merged = writer
        .assets_merge_frame_structure(
            &merge_frame_params(
                &_frame_asset,
                &v1,
                &v1,
                grid_spec(24.0),
                Some(vec![
                    FrameStructureMergeChoice {
                        field: Some("fps".to_string()),
                        decision: Some(MergeDecision::Manual),
                        value: Some(json!(24.0)),
                    },
                    FrameStructureMergeChoice {
                        field: Some("relations".to_string()),
                        decision: Some(MergeDecision::Manual),
                        value: Some(json!([
                            {"kind": "references", "asset_id": linked_asset}
                        ])),
                    },
                ]),
                false,
            ),
            None,
        )
        .expect("frame merge with field ACL");
    assert_eq!(merged.status, FrameStructureMergeStatus::Merged);
    let (events, _, _) = read_events(&mut reader, before);
    let frame_event = events
        .iter()
        .find(|event| {
            event.event_type == "asset.frame_structure_merged"
                && event.data["asset_id"] == json!(_frame_asset)
        })
        .expect("frame_structure_merged must stay visible under field ACL");
    let decisions = frame_event.data["decisions"]
        .as_array()
        .expect("frame decisions");
    assert_eq!(decisions.len(), 2);
    assert!(
        decisions
            .iter()
            .any(|choice| choice["field"] == json!("fps"))
    );
    let relations_choice = decisions
        .iter()
        .find(|choice| choice["field"] == json!("relations"))
        .expect("relations frame choice");
    assert_eq!(
        relation_asset_ids(&relations_choice["value"]),
        BTreeSet::from([linked_asset.clone()])
    );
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
