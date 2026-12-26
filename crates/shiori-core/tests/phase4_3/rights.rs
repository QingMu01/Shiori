use super::support::*;
use super::*;

#[test]
fn schema_v16_to_v17_migration_seeds_rights_and_new_assets_are_seeded() {
    let mut ws = Workspace::start();
    let (asset_id, _version_id) = ws.import_named(
        SampleCode::A,
        None,
        "Migrated asset",
        &["tag-one"],
        Some("series-x"),
    );
    let rights = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: asset_id.clone(),
            include_history: Some(true),
        })
        .expect("rights get");
    assert_eq!(rights.revision, 1);
    assert_eq!(rights.status, RightsStatus::Unknown);
    assert_eq!(rights.fields.len(), 7);
    assert!(rights.fields.values().all(|field| !field.known));
    let history = rights.history.expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].revision, 1);
    assert_eq!(history[0].source.policy.as_deref(), Some("schema_v17_seed"));
    assert_eq!(history[0].changes.len(), 0);

    ws.stop();
    {
        let db = open_db(&ws.library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE asset_rights_history;
             DROP TABLE asset_rights;
             DROP TABLE access_rules;
             DELETE FROM settings WHERE key = 'access_generation';
             DROP TABLE IF EXISTS content_units;
             DROP TABLE IF EXISTS content_profiles;
             DROP TABLE IF EXISTS media_frames;
             DROP TABLE IF EXISTS timed_tracks;
             DROP TABLE IF EXISTS media_checkpoints;
             CREATE TABLE assets_downgraded AS SELECT * FROM assets;
             CREATE UNIQUE INDEX idx_assets_downgraded_pk ON assets_downgraded(asset_id);
             DROP TABLE assets;
             ALTER TABLE assets_downgraded RENAME TO assets;
             CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
             CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);
             DROP TABLE IF EXISTS asset_classes;
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade to v16");
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(16);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
    ws.restart();
    assert_eq!(ws.admin.server_info().unwrap().library_schema_version, 23);
    let migrated = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: asset_id.clone(),
            include_history: Some(true),
        })
        .expect("rights after migration");
    assert_eq!(migrated.revision, 1);
    assert_eq!(migrated.status, RightsStatus::Unknown);
    assert!(migrated.fields.values().all(|field| !field.known));
    let history = migrated.history.expect("migrated history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].source.policy.as_deref(), Some("schema_v17_seed"));
    assert_eq!(
        history[0].source.principal_id.as_deref(),
        Some("schema_v17_seed")
    );
    assert_eq!(history[0].source.kind, shiori_api::FieldSourceKind::System);
    let asset = ws.get_asset(&asset_id).asset.expect("asset preserved");
    assert_eq!(
        asset.metadata.fields.title.as_deref(),
        Some("Migrated asset")
    );
    assert_eq!(asset.metadata.fields.tags, vec!["tag-one".to_string()]);
    assert_eq!(asset.metadata.fields.series.as_deref(), Some("series-x"));
    {
        let db = open_db(&ws.library);
        let generation: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'access_generation'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(generation, "0");
        let asset_count: i64 = db
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(asset_count, 1);
        let rights_count: i64 = db
            .query_row("SELECT COUNT(*) FROM asset_rights", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rights_count, 1);
    }
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v16-to-v23-")),
        "{backups:?}"
    );

    // New assets (including save_as) get a revision-1 unknown seed with the
    // same source shape as the migration seed.
    let (second_id, _) = ws.import_sample(SampleCode::B);
    let second = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: second_id.clone(),
            include_history: Some(true),
        })
        .expect("second rights");
    assert_eq!(second.revision, 1);
    assert!(second.fields.values().all(|field| !field.known));
    let second_history = second.history.expect("second history");
    assert_eq!(second_history.len(), 1);
    assert_eq!(
        second_history[0].source.principal_id.as_deref(),
        Some("schema_v17_seed")
    );
    {
        let db = open_db(&ws.library);
        let source_json = |asset: &str| -> Value {
            let raw: String = db
                .query_row(
                    "SELECT source_json FROM asset_rights_history
                     WHERE asset_id = ?1 AND revision = 1",
                    rusqlite::params![asset],
                    |row| row.get(0),
                )
                .unwrap();
            let parsed: Value = serde_json::from_str(&raw).unwrap();
            parsed
        };
        let migrated_source = source_json(&asset_id);
        let runtime_source = source_json(&second_id);
        let keys = |value: &Value| -> Vec<String> {
            value
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect()
        };
        assert_eq!(keys(&migrated_source), keys(&runtime_source));
        assert_eq!(migrated_source["principal_id"], json!("schema_v17_seed"));
        assert_eq!(runtime_source["principal_id"], json!("schema_v17_seed"));
        assert_eq!(migrated_source["policy"], json!("schema_v17_seed"));
        assert_eq!(runtime_source["policy"], json!("schema_v17_seed"));
    }
}

#[test]
fn rights_revise_validation_status_idempotency_audit_and_metadata_isolation() {
    let mut ws = Workspace::start();
    let (asset_id, _) = ws.import_sample(SampleCode::A);
    let before_gen = ws.admin.server_info().unwrap().index_generation;

    let view = revise(
        &mut ws.admin,
        &asset_id,
        1,
        &[
            (
                "source_credential",
                rights_update(true, Some("license-cert-17")),
            ),
            ("license_scope", rights_update(true, Some("commercial"))),
            (
                "valid_from",
                rights_update(true, Some("2026-12-23T10:00:00+02:00")),
            ),
            (
                "valid_until",
                rights_update(true, Some("2026-12-23T13:00:00+00:00")),
            ),
            (
                "responsible_party",
                rights_update(true, Some("rights-team")),
            ),
            ("review_status", rights_update(true, Some("accepted"))),
            ("note", rights_update(true, Some("checked by legal"))),
        ],
        None,
    )
    .expect("revise");
    assert_eq!(view.revision, 2);
    assert_eq!(view.status, RightsStatus::Valid);
    assert_eq!(
        view.fields["valid_from"].value.as_deref(),
        Some("2026-12-23T08:00:00Z")
    );
    assert_eq!(
        view.fields["valid_until"].value.as_deref(),
        Some("2026-12-23T13:00:00Z")
    );
    assert_eq!(
        view.fields["review_status"].value.as_deref(),
        Some("accepted")
    );
    assert_eq!(
        view.field_sources["license_scope"].policy.as_deref(),
        Some("rights_revise")
    );
    assert_eq!(
        view.field_sources["license_scope"].reason.as_deref(),
        Some("test revise")
    );
    assert_eq!(
        view.field_sources["license_scope"].kind,
        FieldSourceKind::Admin
    );
    assert!(ws.admin.server_info().unwrap().index_generation > before_gen);
    {
        let db = open_db(&ws.library);
        let epochs: (Option<i64>, Option<i64>) = db
            .query_row(
                "SELECT valid_from_epoch, valid_until_epoch FROM asset_rights WHERE asset_id = ?1",
                rusqlite::params![asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(epochs.0, Some(1798012800));
        assert_eq!(epochs.1, Some(1798030800));
        let audit: (String, String) = db
            .query_row(
                "SELECT command, detail_json FROM audit_events
                 WHERE command IN ('admin.rights.revise', 'admin.rights.revise')
                 ORDER BY seq DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(audit.0, "admin.rights.revise");
        let detail: Value = serde_json::from_str(&audit.1).unwrap();
        assert_eq!(detail["revision"], json!(2));
        assert_eq!(detail["changed_fields"].as_array().unwrap().len(), 7);
    }
    let events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .expect("events");
    assert!(events.events.iter().any(|event| {
        event.event_type == "asset.rights_updated"
            && event.data["asset_id"] == json!(asset_id)
            && event.data["revision"] == json!(2)
    }));

    // Invalid inputs.
    let date_only = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("valid_until", rights_update(true, Some("2026-12-24")))],
        None,
    ));
    assert_eq!(date_only.code, ErrorCode::InvalidRequest);
    let missing_value = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(true, None))],
        None,
    ));
    assert_eq!(missing_value.code, ErrorCode::InvalidRequest);
    let value_not_allowed = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(false, Some("still here")))],
        None,
    ));
    assert_eq!(value_not_allowed.code, ErrorCode::InvalidRequest);
    let unknown_field = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("royalty_rate", rights_update(true, Some("5%")))],
        None,
    ));
    assert_eq!(unknown_field.code, ErrorCode::InvalidRequest);
    let bad_review = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("review_status", rights_update(true, Some("maybe")))],
        None,
    ));
    assert_eq!(bad_review.code, ErrorCode::InvalidRequest);

    // Unknown names in a `fields` array use the standard field-level error.
    let bad_get_fields = expect_api_error(ws.admin.call_value(
        "assets.rights.get",
        json!({"asset_id": asset_id, "fields": ["royalty_rate"]}),
        None,
    ));
    assert_eq!(bad_get_fields.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_get_fields.details["field"], json!("fields"));
    assert_eq!(bad_get_fields.details["reason"], json!("unknown_field"));
    assert_eq!(bad_get_fields.details["value"], json!("royalty_rate"));
    let bad_revert_fields = expect_api_error(ws.admin.call_value(
        "admin.rights.revert",
        json!({
            "asset_id": asset_id,
            "expected_revision": 2,
            "to_revision": 1,
            "fields": ["royalty_rate"]
        }),
        None,
    ));
    assert_eq!(bad_revert_fields.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_revert_fields.details["field"], json!("fields"));
    assert_eq!(bad_revert_fields.details["reason"], json!("unknown_field"));
    assert_eq!(bad_revert_fields.details["value"], json!("royalty_rate"));

    // assets.rights.get is an ordinary read-only method: admin reads are not
    // written as business audit records.
    ws.admin
        .assets_rights_get(&RightsGetParams {
            asset_id: asset_id.clone(),
            fields: None,
            include_history: None,
        })
        .expect("admin assets.rights.get");
    let read_audits = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.rights.get".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit read");
    assert!(read_audits.events.is_empty(), "{read_audits:?}");

    let stale = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        1,
        &[("note", rights_update(true, Some("stale")))],
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(stale.details["current"]["revision"], json!(2));

    // Idempotent replay and key reuse conflict.
    let replayed = revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(true, Some("idempotent")))],
        Some("rights-key-1"),
    )
    .expect("idempotent revise");
    assert_eq!(replayed.revision, 3);
    let again = revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(true, Some("idempotent")))],
        Some("rights-key-1"),
    )
    .expect("replay");
    assert_eq!(again.revision, 3);
    let conflict = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(true, Some("different")))],
        Some("rights-key-1"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);

    // Boundary: now >= valid_until is expired.
    let expired = revise(
        &mut ws.admin,
        &asset_id,
        3,
        &[(
            "valid_until",
            rights_update(true, Some("2026-12-23T12:00:00Z")),
        )],
        None,
    )
    .expect("boundary revise");
    assert_eq!(expired.status, RightsStatus::Expired);
    let unknown = revise(
        &mut ws.admin,
        &asset_id,
        4,
        &[("valid_until", rights_update(false, None))],
        None,
    )
    .expect("unknown until");
    assert_eq!(unknown.status, RightsStatus::Unknown);
    assert!(!unknown.fields["valid_until"].known);

    let full = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: asset_id.clone(),
            include_history: Some(true),
        })
        .expect("full history");
    let history = full.history.expect("history");
    assert_eq!(history.len(), 5);
    assert_eq!(
        history
            .last()
            .unwrap()
            .changes
            .iter()
            .map(|change| change.field.as_str())
            .collect::<Vec<_>>(),
        vec!["valid_until"]
    );

    // Data sessions can read rights (read_only) but cannot write them.
    let (_sid, mut data) = ws.issue_session("rights-reader", CapabilityTier::MetadataWrite);
    let data_view = data
        .assets_rights_get(&RightsGetParams {
            asset_id: asset_id.clone(),
            fields: None,
            include_history: None,
        })
        .expect("data rights get");
    assert_eq!(data_view.revision, 5);
    let denied_write = expect_api_error(data.admin_rights_revise(
        &AdminRightsReviseParams {
            asset_id: asset_id.clone(),
            expected_revision: 5,
            updates: BTreeMap::new(),
            reason: None,
        },
        None,
    ));
    assert_eq!(denied_write.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        data_view.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );

    // metadata_write cannot edit rights facts.
    let patch = data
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
                        unknown: BTreeMap::from([("license_scope".to_string(), json!("public"))]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("metadata patch response");
    assert_eq!(patch.failure_count, 1);
    let error = patch.items[0].error.as_ref().expect("error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("field_not_writable"));
    let after = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id,
            include_history: None,
        })
        .expect("rights unchanged");
    assert_eq!(
        after.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );
}

#[test]
fn rights_backfill_revert_and_query_filters_and_facets() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_sample(SampleCode::A);
    let (b, _) = ws.import_sample(SampleCode::B);
    let (c, _) = ws.import_sample(SampleCode::C);
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![
                    UpdateMetadataItem {
                        asset_id: a.clone(),
                        expected_metadata_revision: 1,
                        expected_version: None,
                        mode: None,
                        patch: MetadataPatch {
                            tags_add: Some(vec!["alpha".to_string()]),
                            ..MetadataPatch::default()
                        },
                    },
                    UpdateMetadataItem {
                        asset_id: b.clone(),
                        expected_metadata_revision: 1,
                        expected_version: None,
                        mode: None,
                        patch: MetadataPatch {
                            tags_add: Some(vec!["beta".to_string()]),
                            ..MetadataPatch::default()
                        },
                    },
                ],
            },
            None,
        )
        .expect("tags");

    revise(
        &mut ws.admin,
        &a,
        1,
        &[
            ("license_scope", rights_update(true, Some("owned"))),
            (
                "valid_until",
                rights_update(true, Some("2026-12-24T00:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("alice"))),
            ("review_status", rights_update(true, Some("accepted"))),
            ("note", rights_update(true, Some("original note"))),
        ],
        None,
    )
    .expect("seed A rights");
    revise(
        &mut ws.admin,
        &b,
        1,
        &[
            (
                "valid_until",
                rights_update(true, Some("2026-12-23T11:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("bob"))),
            ("review_status", rights_update(true, Some("rejected"))),
        ],
        None,
    )
    .expect("seed B rights");
    revise(
        &mut ws.admin,
        &c,
        1,
        &[("review_status", rights_update(true, Some("unknown")))],
        None,
    )
    .expect("seed C review");

    // Dry-run backfill reports would-update/would-unchanged and writes nothing.
    let items = vec![
        AdminRightsBackfillItem {
            asset_id: a.clone(),
            expected_revision: None,
            updates: BTreeMap::from([
                (
                    "license_scope".to_string(),
                    rights_update(true, Some("free")),
                ),
                (
                    "note".to_string(),
                    rights_update(true, Some("backfilled note")),
                ),
            ]),
        },
        AdminRightsBackfillItem {
            asset_id: b.clone(),
            expected_revision: None,
            updates: BTreeMap::from([
                (
                    "license_scope".to_string(),
                    rights_update(true, Some("free")),
                ),
                ("note".to_string(), rights_update(true, Some("b note"))),
            ]),
        },
    ];
    let dry = ws
        .admin
        .admin_rights_backfill(
            &AdminRightsBackfillParams {
                dry_run: Some(true),
                atomic: Some(false),
                batch_id: Some("batch-dry".to_string()),
                items: items.clone(),
            },
            None,
        )
        .expect("dry backfill");
    assert!(dry.dry_run);
    assert_eq!(dry.success_count, 2);
    assert_eq!(dry.failure_count, 0);
    assert_eq!(
        dry.items[0].status,
        RightsBackfillItemStatus::WouldUnchanged
    );
    assert_eq!(
        dry.items[0].skipped_fields,
        vec!["license_scope".to_string(), "note".to_string()]
    );
    assert_eq!(dry.items[1].status, RightsBackfillItemStatus::WouldUpdate);
    assert_eq!(
        dry.items[1].changed_fields,
        vec!["license_scope".to_string(), "note".to_string()]
    );
    assert_eq!(
        ws.admin
            .admin_rights_get(&AdminRightsGetParams {
                asset_id: a.clone(),
                include_history: None,
            })
            .unwrap()
            .fields["license_scope"]
            .value
            .as_deref(),
        Some("owned")
    );

    // Non-dry: known fields are skipped, unknown fields filled; source records batch id.
    let applied = ws
        .admin
        .admin_rights_backfill(
            &AdminRightsBackfillParams {
                dry_run: None,
                atomic: None,
                batch_id: Some("batch-42".to_string()),
                items: items.clone(),
            },
            Some("backfill-key-1"),
        )
        .expect("backfill");
    assert_eq!(applied.batch_id, "batch-42");
    assert_eq!(applied.items[0].status, RightsBackfillItemStatus::Unchanged);
    assert_eq!(
        applied.items[0].skipped_fields,
        vec!["license_scope".to_string(), "note".to_string()]
    );
    assert!(applied.items[0].changed_fields.is_empty());
    assert_eq!(applied.items[1].status, RightsBackfillItemStatus::Updated);
    let a_view = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: a.clone(),
            include_history: Some(true),
        })
        .unwrap();
    assert_eq!(
        a_view.fields["license_scope"].value.as_deref(),
        Some("owned")
    );
    assert_eq!(
        a_view.fields["note"].value.as_deref(),
        Some("original note")
    );
    let b_view = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: b.clone(),
            include_history: Some(true),
        })
        .unwrap();
    assert_eq!(
        b_view.fields["license_scope"].value.as_deref(),
        Some("free")
    );
    assert_eq!(b_view.fields["note"].value.as_deref(), Some("b note"));
    let last_history = b_view.history.as_ref().unwrap().last().unwrap();
    assert_eq!(
        last_history.source.policy.as_deref(),
        Some("rights_backfill")
    );
    assert_eq!(last_history.source.batch_id.as_deref(), Some("batch-42"));
    // Replay same key returns same result.
    let replay = ws
        .admin
        .admin_rights_backfill(
            &AdminRightsBackfillParams {
                dry_run: None,
                atomic: None,
                batch_id: Some("batch-42".to_string()),
                items: items.clone(),
            },
            Some("backfill-key-1"),
        )
        .expect("backfill replay");
    assert_eq!(replay.batch_id, "batch-42");
    let events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .unwrap();
    assert!(events.events.iter().any(|event| {
        event.event_type == "asset.rights_backfilled"
            && event.data["asset_id"] == json!(b)
            && event.data["batch_id"] == json!("batch-42")
    }));

    // Atomic backfill rolls everything back when one item fails.
    let before_notes = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: c.clone(),
            include_history: None,
        })
        .unwrap()
        .revision;
    let atomic = expect_api_error(ws.admin.admin_rights_backfill(
        &AdminRightsBackfillParams {
            dry_run: None,
            atomic: Some(true),
            batch_id: Some("batch-atomic".to_string()),
            items: vec![
                AdminRightsBackfillItem {
                    asset_id: c.clone(),
                    expected_revision: None,
                    updates: BTreeMap::from([(
                        "responsible_party".to_string(),
                        rights_update(true, Some("carol")),
                    )]),
                },
                AdminRightsBackfillItem {
                    asset_id: "missing-asset".to_string(),
                    expected_revision: None,
                    updates: BTreeMap::from([(
                        "note".to_string(),
                        rights_update(true, Some("nope")),
                    )]),
                },
            ],
        },
        None,
    ));
    assert_eq!(atomic.code, ErrorCode::Conflict);
    assert_eq!(atomic.details["reason"], json!("atomic_batch_aborted"));
    let c_view = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: c.clone(),
            include_history: None,
        })
        .unwrap();
    assert_eq!(c_view.revision, before_notes);
    assert!(!c_view.fields["responsible_party"].known);

    // Revise A twice so a revert to revision 3 restores an explicit unknown.
    revise(
        &mut ws.admin,
        &a,
        2,
        &[("note", rights_update(false, None))],
        None,
    )
    .expect("note unknown");
    revise(
        &mut ws.admin,
        &a,
        3,
        &[("note", rights_update(true, Some("changed note")))],
        None,
    )
    .expect("note changed");
    // Revert A to revision 3 only for selected fields; history is retained.
    let target_revision = 3;
    let reverted = ws
        .admin
        .admin_rights_revert(
            &AdminRightsRevertParams {
                asset_id: a.clone(),
                expected_revision: 4,
                to_revision: target_revision,
                fields: Some(vec![RightsField::Note]),
                reason: Some("rollback note".to_string()),
            },
            None,
        )
        .expect("revert");
    assert_eq!(reverted.revision, 5);
    assert!(!reverted.fields["note"].known);
    assert_eq!(
        reverted.fields["license_scope"].value.as_deref(),
        Some("owned")
    );
    let history = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: a.clone(),
            include_history: Some(true),
        })
        .unwrap()
        .history
        .unwrap();
    assert_eq!(history.len(), 5);
    assert_eq!(history[4].source.policy.as_deref(), Some("rights_revert"));
    assert_eq!(history[4].changes[0].field, "note");

    assert_rights_query_filters_and_facets(&mut ws.admin, &a, &b, &c);
}

fn assert_rights_query_filters_and_facets(admin: &mut ApiClient, a: &str, b: &str, c: &str) {
    let (a, b, c) = (a.to_string(), b.to_string(), c.to_string());
    // Search filters: unknown facts never match explicit filters.
    let search_ids = |admin: &mut ApiClient, filters: Value| -> Vec<String> {
        let params: SearchParams = serde_json::from_value(json!({ "filters": filters })).unwrap();
        let result = admin.assets_search(&params).expect("search");
        result.items.into_iter().map(|card| card.asset_id).collect()
    };
    let valid = search_ids(admin, json!({"rights_status": "valid"}));
    assert_eq!(valid, vec![a.clone()]);
    let expired = search_ids(admin, json!({"rights_status": "expired"}));
    assert_eq!(expired, vec![b.clone()]);
    let unknown_status = search_ids(admin, json!({"rights_status": "unknown"}));
    assert_eq!(unknown_status, vec![c.clone()]);
    let accepted = search_ids(admin, json!({"rights_review_status": "accepted"}));
    assert_eq!(accepted, vec![a.clone()]);
    let rejected = search_ids(admin, json!({"rights_review_status": "rejected"}));
    assert_eq!(rejected, vec![b.clone()]);
    let review_unknown = search_ids(admin, json!({"rights_review_status": "unknown"}));
    assert_eq!(review_unknown, vec![c.clone()]);
    let owned = search_ids(admin, json!({"rights_license_scope": "owned"}));
    assert_eq!(owned, vec![a.clone()]);
    let licensed = search_ids(admin, json!({"rights_license_scope": "free"}));
    assert_eq!(licensed, vec![b.clone()]);
    let licensed_none = search_ids(admin, json!({"rights_license_scope": "unknown"}));
    assert!(licensed_none.is_empty());
    let bob_party = search_ids(admin, json!({"rights_responsible_party": "bob"}));
    assert_eq!(bob_party, vec![b.clone()]);
    let missing_note = search_ids(admin, json!({"rights_missing_fields": ["note"]}));
    assert_eq!(missing_note.len(), 2);
    assert!(missing_note.contains(&a));
    assert!(missing_note.contains(&c));
    assert!(!missing_note.contains(&b));

    // Default facets stay at 12 and never include rights fields.
    let default_facets = admin
        .facets_list(&FacetsListParams::default())
        .expect("default facets");
    let names: Vec<&str> = default_facets
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "asset_class",
            "mime",
            "frame_structure_mode",
            "transparent",
            "has_alpha_channel",
            "slot_count",
            "playback_frame_count",
            "fps",
            "loop",
            "tags",
            "series",
            "collection"
        ]
    );
    let rights_facets = admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "rights_status".to_string(),
                "rights_review_status".to_string(),
                "rights_license_scope".to_string(),
                "rights_responsible_party".to_string(),
            ]),
        })
        .expect("rights facets");
    let by_name = |name: &str| {
        rights_facets
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("missing facet {name}"))
    };
    let status_facet = by_name("rights_status");
    assert_eq!(
        status_facet
            .values
            .iter()
            .map(|value| (value.value.as_str(), value.count))
            .collect::<Vec<_>>(),
        vec![("expired", 1), ("valid", 1)]
    );
    assert_eq!(status_facet.unknown_count, 1);
    let review_facet = by_name("rights_review_status");
    assert_eq!(review_facet.values.iter().map(|v| v.count).sum::<u64>(), 3);
    let license_facet = by_name("rights_license_scope");
    assert_eq!(license_facet.values.len(), 2);
    assert_eq!(license_facet.unknown_count, 1);
    let party_facet = by_name("rights_responsible_party");
    assert_eq!(party_facet.values.len(), 2);
    assert_eq!(party_facet.unknown_count, 1);
}

#[test]
fn backup_v17_preserves_rights_and_rules_and_rejects_missing_objects() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_sample(SampleCode::A);
    revise(
        &mut ws.admin,
        &a,
        1,
        &[
            ("license_scope", rights_update(true, Some("owned"))),
            ("review_status", rights_update(true, Some("accepted"))),
        ],
        None,
    )
    .expect("rights");
    let rule = allow_assets(&mut ws.admin, "agent-backup", &[&a]);
    let source = ws.tmp_path("backup-v17").join("source");
    fs::create_dir_all(source.parent().unwrap()).expect("backup parent");
    let info = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: source.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup");
    assert_eq!(info.library_schema_version, 23);
    let backup_path = PathBuf::from(&info.path);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup_path.to_string_lossy().into_owned(),
        })
        .expect("verify");
    assert!(verified.valid, "{verified:?}");

    // Restore preserves authoritative rights, history and rules in the new library.
    let target = ws.tmp_path("restored-v17");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_path.to_string_lossy().into_owned(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("restore");
    assert_eq!(restored.library_schema_version, 23);
    {
        let db = open_db(&target);
        let (license, known, revision): (Option<String>, i64, i64) = db
            .query_row(
                "SELECT license_scope, license_scope_known, revision
                 FROM asset_rights WHERE asset_id = ?1",
                rusqlite::params![a],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(license.as_deref(), Some("owned"));
        assert_eq!(known, 1);
        assert_eq!(revision, 2);
        let history_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM asset_rights_history WHERE asset_id = ?1",
                rusqlite::params![a],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(history_count, 2);
        let rules: i64 = db
            .query_row("SELECT COUNT(*) FROM access_rules", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rules, 1);
        let generation: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'access_generation'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(generation.parse::<u64>().unwrap() >= 1);
    }
    let _ = rule;

    // Negative: missing v17 tables/columns invalidate verify and restore.
    let cases = [
        (
            "missing-asset-rights",
            "DROP TABLE asset_rights;",
            "asset_rights",
        ),
        (
            "missing-asset-rights-history",
            "DROP TABLE asset_rights_history;",
            "asset_rights_history",
        ),
        (
            "missing-access-rules",
            "DROP TABLE access_rules;",
            "access_rules",
        ),
        (
            "missing-rights-column",
            "ALTER TABLE asset_rights DROP COLUMN note;",
            "asset_rights.note",
        ),
        (
            "missing-history-batch-column",
            "ALTER TABLE asset_rights_history DROP COLUMN batch_id;",
            "asset_rights_history.batch_id",
        ),
        (
            "missing-access-rule-principal-column",
            "DROP INDEX IF EXISTS idx_access_rules_principal;
             ALTER TABLE access_rules DROP COLUMN principal_id;",
            "access_rules.principal_id",
        ),
    ];
    for (label, sql, expected_part) in cases {
        let copy = ws.tmp_path("backup-missing-v17").join(label);
        copy_dir_recursive(&backup_path, &copy);
        {
            let db = Connection::open(copy.join("catalog.db")).unwrap();
            db.execute_batch(&format!("PRAGMA foreign_keys = OFF; {sql}"))
                .unwrap_or_else(|error| panic!("{label}: {error}"));
        }
        rehash_manifest(&copy, |_| {});
        let verified = ws
            .admin
            .admin_backup_verify(&BackupVerifyParams {
                path: copy.to_string_lossy().into_owned(),
            })
            .expect("verify missing v17 object");
        assert!(!verified.valid, "{label}: {verified:?}");
        assert!(
            verified.issues.iter().any(|issue| {
                issue.code == "catalog_integrity_failed"
                    && issue
                        .detail
                        .as_deref()
                        .is_some_and(|detail| detail.contains(expected_part))
            }),
            "{label}: {verified:?}"
        );
        let restore_target = ws
            .tmp_path("backup-missing-v17")
            .join(format!("restore-{label}"));
        let error = expect_api_error(ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: copy.to_string_lossy().into_owned(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{label}: {error:?}");
        assert_eq!(error.details["reason"], json!("backup_invalid"), "{label}");
        assert!(!restore_target.exists(), "{label}: target must not exist");
    }
}
