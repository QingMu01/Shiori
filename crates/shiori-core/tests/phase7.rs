//! Phase 7 joint acceptance tests: historical library upgrades and the full
//! edition workflow across two libraries, tenants, model switches, restarts
//! and backup restore.

mod phase7_support;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use shiori_core::test_support::{
    HISTORICAL_MVP_SCHEMA_VERSION, HISTORICAL_V1_SCHEMA_VERSION, HistoricalLibrary,
    HistoricalSeedAsset, create_historical_library,
};
use shiori_hub::{
    Hub, HubSearchParams, LibraryFailoverParams, TransferCommitParams, TransferPlanParams,
};

use phase7_support::*;

fn asset_by_code<'a>(seed: &'a HistoricalLibrary, code: &str) -> &'a HistoricalSeedAsset {
    seed.assets
        .iter()
        .find(|asset| asset.code == code)
        .unwrap_or_else(|| panic!("historical asset {code} missing"))
}

fn migration_backups(library: &Path, prefix: &str) -> Vec<PathBuf> {
    let root = library.join("backups");
    if !root.is_dir() {
        return Vec::new();
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
        .expect("read backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix))
        })
        .collect();
    dirs.sort();
    dirs
}

fn table_exists(db: &Connection, name: &str) -> bool {
    db.query_row(
        "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |row| row.get::<_, i64>(0).map(|value| value > 0),
    )
    .unwrap_or(false)
}

fn schema_migration_version(db: &Connection) -> i64 {
    db.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
        row.get(0)
    })
    .expect("schema version")
}

fn assert_manifest_hashes(target_dir: &Path, manifest_json: &str) {
    let manifest: Value = serde_json::from_str(manifest_json).expect("manifest json");
    let items = manifest["items"].as_array().expect("manifest items");
    assert!(!items.is_empty(), "manifest must contain items");
    for item in items {
        for output in item["outputs"].as_array().expect("outputs") {
            let relative = output["path"].as_str().expect("output path");
            let path = target_dir.join(relative);
            let bytes = fs::read(&path).unwrap_or_else(|error| {
                panic!("manifest output {} unreadable: {error}", path.display())
            });
            assert_eq!(
                bytes.len() as u64,
                output["size_bytes"].as_u64().expect("output size"),
                "size mismatch for {}",
                path.display()
            );
            assert_eq!(
                shiori_core::process::auth::sha256_hex(&bytes),
                output["sha256"].as_str().expect("output sha"),
                "hash mismatch for {}",
                path.display()
            );
        }
    }
}

fn verify_delivery(
    admin: &mut ApiClient,
    target_root: &Path,
    target_relative: &str,
    delivery_id: &str,
    expected_manifest_sha: &str,
) -> DeliveryView {
    let target = target_root.join(target_relative);
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: delivery_id.to_string(),
            include_manifest: Some(true),
        })
        .expect("delivery get");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(
        delivery.delivery.manifest_sha256.as_deref(),
        Some(expected_manifest_sha)
    );
    let manifest_json = delivery.manifest_json.clone().expect("manifest json");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(manifest_json.as_bytes()),
        expected_manifest_sha
    );
    assert_manifest_hashes(&target, &manifest_json);
    let manifest_file = fs::read(target.join("manifest.json")).expect("manifest file");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&manifest_file),
        expected_manifest_sha
    );
    delivery
}

fn read_all_audit(admin: &mut ApiClient, command: Option<&str>) -> Vec<AuditEventView> {
    let mut events = Vec::new();
    let mut after_seq = None;
    loop {
        let page = admin
            .admin_audit_read(&AuditReadParams {
                after_seq,
                limit: Some(500),
                asset_id: None,
                session_id: None,
                command: command.map(str::to_string),
                result: None,
            })
            .expect("audit read");
        let next = page.next_seq;
        let has_more = page.has_more;
        events.extend(page.events);
        if !has_more {
            return events;
        }
        after_seq = Some(next);
    }
}

fn export_and_verify(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: Option<&str>,
    spec: ExportSpec,
    dir_name: &str,
) -> ExportJobResult {
    let target_dir = ws.tmp_path(&format!("exports/{dir_name}"));
    fs::create_dir_all(&target_dir).expect("export target");
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(spec),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.to_string(),
                    version_id: version_id.map(str::to_string),
                }],
            },
            None,
        )
        .expect("submit export");
    let job = wait_job(&mut ws.admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "export job: {job:?}");
    let JobResult::ExportAssets(result) = job.result.expect("export result") else {
        panic!("expected export_assets result");
    };
    assert_eq!(result.failure_count, 0);
    verify_delivery(
        &mut ws.admin,
        &target_dir,
        "out",
        &result.delivery_id,
        &result.manifest_sha256,
    );
    result
}

fn timed_export_spec(start_ms: u64, end_ms: u64, rate: Rational) -> ExportSpec {
    ExportSpec {
        mode: Some(ExportMode::TimedFrames),
        format: Some(ExportFormat::Png),
        selection: None,
        timed: Some(TimedSamplingSpec {
            track_id: None,
            start_ms,
            end_ms,
            sample_rate_hz: rate,
            playback_fps: None,
        }),
    }
}

fn frames_spec() -> ExportSpec {
    ExportSpec {
        mode: Some(ExportMode::Frames),
        format: Some(ExportFormat::Png),
        selection: Some(ExportSelection {
            scope: Some(SelectionScope::All),
            sequence: None,
            frame_keys: None,
        }),
        timed: None,
    }
}

fn source_files_spec() -> ExportSpec {
    ExportSpec {
        mode: Some(ExportMode::SourceFiles),
        format: None,
        selection: None,
        timed: None,
    }
}

fn frame_merge_structure(fps: f64) -> FrameStructureSpec {
    grid_frame_structure(
        4,
        2,
        [64, 64],
        vec!["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
        fps,
        false,
        Some(vec!["f07"]),
    )
}

fn merge_frame_params(
    asset_id: &str,
    base_version: &str,
    expected_version: &str,
    fps: f64,
    choices: Option<Vec<FrameStructureMergeChoice>>,
) -> FrameStructureMergeParams {
    FrameStructureMergeParams {
        asset_id: asset_id.to_string(),
        base_version_id: base_version.to_string(),
        expected_version_id: expected_version.to_string(),
        frame_structure: frame_merge_structure(fps),
        choices,
        dry_run: None,
    }
}

/// Exercises the capabilities introduced after an old schema was created:
/// seeded rights, independent access rules, candidate sets, similarity,
/// frame-structure conflict merging, library transfer and backup restore.
fn verify_upgraded_capabilities(ws: &mut Workspace, seed: &HistoricalLibrary) {
    let effect = asset_by_code(seed, "A");
    let hidden = asset_by_code(seed, "D");

    // v17 rights seed for existing assets.
    let seeded_rights = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: effect.asset_id.clone(),
            include_history: Some(true),
        })
        .expect("seeded rights");
    assert_eq!(seeded_rights.revision, 1);
    assert_eq!(seeded_rights.status, RightsStatus::Unknown);
    assert!(!seeded_rights.fields["license_scope"].known);
    let history = seeded_rights.history.expect("rights history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].source.policy.as_deref(), Some("schema_v17_seed"));

    // Rights revision and access rule filtering on the upgraded library.
    let revised = revise_rights(
        &mut ws.admin,
        &effect.asset_id,
        1,
        &[
            ("license_scope", rights_update(true, Some("commercial"))),
            (
                "valid_from",
                rights_update(true, Some("2026-01-01T00:00:00Z")),
            ),
            (
                "valid_until",
                rights_update(true, Some("2027-12-31T00:00:00Z")),
            ),
            ("review_status", rights_update(true, Some("accepted"))),
            (
                "source_credential",
                rights_update(true, Some("contract-legacy-1")),
            ),
            ("note", rights_update(true, Some("private legal note"))),
        ],
    );
    assert_eq!(revised.revision, 2);
    assert_eq!(revised.status, RightsStatus::Valid);

    let allowed_ids = vec![effect.asset_id.clone()];
    let rule = allow_assets_with_fields(
        &mut ws.admin,
        "legacy-ai",
        &allowed_ids,
        &[
            "title",
            "summary",
            "license_scope",
            "valid_from",
            "valid_until",
            "review_status",
        ],
    );
    assert_eq!(rule.access_generation, 1);
    let (_session_id, _token, mut ai) = ws.issue_session(
        PrincipalKind::Ai,
        "legacy-ai",
        CapabilityTier::ReadOnly,
        "phase7",
    );
    let search = ai
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            ..SearchParams::default()
        })
        .expect("ai search");
    assert_eq!(search.items.len(), 1);
    assert_eq!(search.items[0].asset_id, effect.asset_id);
    let hidden_get = ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: hidden.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("hidden get result");
    assert_eq!(hidden_get.failure_count, 1);
    assert_eq!(
        hidden_get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let rights = ai
        .assets_rights_get(&RightsGetParams {
            asset_id: effect.asset_id.clone(),
            fields: None,
            include_history: None,
        })
        .expect("filtered rights");
    assert_eq!(rights.fields.len(), 4);
    assert!(!rights.fields.contains_key("note"));
    assert!(!rights.fields.contains_key("source_credential"));
    let hidden_field = expect_api_error(ai.assets_rights_get(&RightsGetParams {
        asset_id: effect.asset_id.clone(),
        fields: Some(vec![RightsField::Note]),
        include_history: None,
    }));
    assert_eq!(hidden_field.code, ErrorCode::OutOfScope);
    assert_eq!(hidden_field.details["reason"], json!("field_out_of_scope"));

    // Candidate set references survive migration and render captured previews.
    let candidates = ai
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("legacy candidates".to_string()),
                items: Some(vec![CandidateRefInput {
                    asset_id: effect.asset_id.clone(),
                    version_id: None,
                    sequence_name: Some("default".to_string()),
                    frame_key: Some("f01".to_string()),
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("legacy candidates");
    assert_eq!(candidates.items[0].state, CandidateItemState::Valid);
    let preview = ai
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: candidates.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("candidate preview");
    assert_eq!(preview.preview.frames[0].frame_key, "f01");

    // Reference-frame similarity on upgraded indexes with hidden assets
    // filtered for the AI principal.
    let stub = ProviderStub::start();
    configure_provider(
        &mut ws.admin,
        "legacy-visual",
        &stub.endpoint,
        "legacy-model",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        AnalysisProviderDeployment::External,
    );
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("analysis settings");
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "legacy-visual",
        true,
    );
    let no_index = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(effect.asset_id.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: Some("f01".to_string()),
            time_ms: None,
            track_id: None,
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: Some(10),
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(no_index.code, ErrorCode::Conflict);
    assert_eq!(no_index.details["reason"], json!("visual_index_missing"));
    let visual_job_id = submit_batch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        vec![effect.asset_id.clone(), hidden.asset_id.clone()],
    );
    let job = wait_job(&mut ws.admin, &visual_job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let similar_admin = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect.asset_id.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(10),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("admin find similar");
    assert_eq!(similar_admin.reference.frames, vec!["f01".to_string()]);
    assert!(
        similar_admin
            .items
            .iter()
            .any(|card| card.asset_id == hidden.asset_id)
    );
    assert!(
        similar_admin
            .items
            .iter()
            .all(|card| card.asset_id != effect.asset_id)
    );
    let similar_ai = ai
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect.asset_id.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(10),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("ai find similar");
    assert!(
        similar_ai
            .items
            .iter()
            .all(|card| card.asset_id != hidden.asset_id)
    );

    // Content profile derived from the migrated legacy version.
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: effect.asset_id.clone(),
            version_id: Some(effect.version_id.clone()),
            include_units: Some(true),
            units_limit: Some(50),
            units_cursor: None,
        })
        .expect("content inspect legacy");
    assert_eq!(inspect.capability.asset_class, AssetClass::FrameSequence);
    assert_eq!(inspect.capability.format_id, "png");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);

    // Frame-structure conflict merge records a decision and events.
    let (_, _, mut human_one) = ws.issue_session(
        PrincipalKind::Human,
        "legacy-editor",
        CapabilityTier::FullContentWrite,
        "ui",
    );
    let (_, _, mut human_two) = ws.issue_session(
        PrincipalKind::Human,
        "legacy-reviewer",
        CapabilityTier::FullContentWrite,
        "ui",
    );
    let set = human_one
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: effect.asset_id.clone(),
                expected_version: effect.version_id.clone(),
                frame_structure: frame_merge_structure(24.0),
                dry_run: None,
            },
            None,
        )
        .expect("set frame structure fps 24");
    let v2 = set.current_version_id.clone();
    let stale = expect_api_error(human_two.assets_merge_frame_structure(
        &merge_frame_params(
            &effect.asset_id,
            &effect.version_id,
            &effect.version_id,
            30.0,
            None,
        ),
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);
    let merged = human_two
        .assets_merge_frame_structure(
            &merge_frame_params(
                &effect.asset_id,
                &effect.version_id,
                &v2,
                30.0,
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
            ),
            None,
        )
        .expect("merge frame structure");
    let v3 = merged.version_id.clone().expect("v3");
    assert_eq!(merged.summary.as_ref().unwrap().fps, Some(30.0));
    let decisions = ws
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(effect.asset_id.clone()),
            kind: Some(ConflictDecisionKind::FrameStructure),
            limit: Some(10),
            cursor: None,
        })
        .expect("conflict decisions");
    assert_eq!(decisions.decisions.len(), 1);
    assert_eq!(
        decisions.decisions[0].result_ref.as_deref(),
        Some(v3.as_str())
    );
    let events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("events after merge");
    assert!(
        events
            .events
            .iter()
            .any(|event| event.event_type == "asset.frame_structure_merged")
    );

    // Transfer receipts work on the upgraded library.
    let mut target = Workspace::start();
    let target_info = target.admin.admin_server_info().expect("target info");
    let package_dir = ws.tmp_path("legacy-transfer-package");
    let export = ws
        .admin
        .admin_transfer_export(
            &TransferExportParams {
                transfer_id: "legacy-transfer-1".to_string(),
                asset_id: hidden.asset_id.clone(),
                target_library_id: target_info.server.library_id.clone(),
                package_dir: package_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("transfer export");
    let import = target
        .admin
        .admin_transfer_import(
            &TransferImportParams {
                transfer_id: "legacy-transfer-1".to_string(),
                source_library_id: ws.admin.admin_server_info().unwrap().server.library_id,
                package_dir: package_dir.to_string_lossy().into_owned(),
                placement_override: None,
            },
            None,
        )
        .expect("transfer import");
    assert_eq!(import.asset_id, hidden.asset_id);
    let finalized = ws
        .admin
        .admin_transfer_finalize(
            &TransferFinalizeParams {
                transfer_id: "legacy-transfer-1".to_string(),
                target_library_id: target_info.server.library_id.clone(),
                package_digest: export.package_digest.clone(),
            },
            None,
        )
        .expect("transfer finalize");
    assert_eq!(finalized.lifecycle.status, LifecycleState::Trashed);
    let status = ws
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: "legacy-transfer-1".to_string(),
        })
        .expect("transfer status");
    assert_eq!(status.receipts.len(), 1);
    assert_eq!(status.export.unwrap().state, "finalized");
    target.stop();

    // Backup restore keeps old versions, metadata, rights and access rules.
    let backup_dir = ws.tmp_path("legacy-backup");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    assert_eq!(backup.library_id, seed.library_id);
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("backup verify");
    assert!(verified.valid, "{verified:?}");
    let restore_path = ws.tmp_path("legacy-restored");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_path.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("backup restore");
    assert_eq!(restored.library_id, seed.library_id);
    assert_eq!(restored.library_schema_version, 23);
    assert!(restored.sessions_revoked >= 1);
    assert!(restored.derived_cleared);
    assert!(restored.requires_session_reissue);
    let runtime = ws.tmp_path("legacy-restored-runtime");
    let log = ws.tmp_path("legacy-restored-core.log");
    let mut restored_ws = Workspace::attach(
        &ws.base_dir.clone(),
        &restore_path,
        &runtime,
        &log,
        &base_envs(),
    );
    let restored_asset = restored_ws.get_asset(&effect.asset_id);
    assert_eq!(restored_asset.current_version_id, v3);
    assert_eq!(restored_asset.version.version_number, 3);
    let old_version = restored_ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect.asset_id.clone(),
                version_id: Some(effect.version_id.clone()),
            }],
            include_suggestions: None,
        })
        .expect("old version after restore")
        .items[0]
        .asset
        .clone()
        .expect("old version asset");
    assert_eq!(old_version.version.version_number, 1);
    let restored_rights = restored_ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: effect.asset_id.clone(),
            include_history: Some(true),
        })
        .expect("rights after restore");
    assert_eq!(restored_rights.revision, 2);
    assert_eq!(
        restored_rights.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );
    let rules = restored_ws
        .admin
        .admin_access_rule_list(&AccessRuleListParams::default())
        .expect("rules after restore");
    assert!(
        rules
            .rules
            .iter()
            .any(|rule| rule.principal_id == "legacy-ai")
    );
    let restored_preview = restored_ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: effect.asset_id.clone(),
            version_id: Some(effect.version_id.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview after restore");
    assert_eq!(restored_preview.frames[0].frame_key, "f01");
    let audit = restored_ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(500),
            asset_id: None,
            session_id: None,
            command: Some("admin.backup.restore".to_string()),
            result: None,
        })
        .expect("restore audit");
    assert!(!audit.events.is_empty());
    restored_ws.stop();
}

#[test]
fn historical_mvp_v4_library_upgrades_to_v23_with_backup_and_new_capabilities() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (mut ws, seed) = Workspace::start_historical(tmp, HISTORICAL_MVP_SCHEMA_VERSION);
    let info = ws.admin.admin_server_info().expect("server info");
    assert_eq!(info.server.library_schema_version, 23);
    assert_eq!(info.server.library_id, seed.library_id);

    // Pre-migration backup exists and contains the untouched v4 catalog.
    let backups = migration_backups(&ws.library, "migration-v4-to-v23-");
    assert_eq!(
        backups.len(),
        1,
        "expected one migration backup: {backups:?}"
    );
    let backup_dir = &backups[0];
    assert!(backup_dir.join("catalog.db").is_file());
    assert!(backup_dir.join("library.json").is_file());
    {
        let backup_db = Connection::open(backup_dir.join("catalog.db")).expect("backup db");
        assert_eq!(schema_migration_version(&backup_db), 4);
        let count: i64 = backup_db
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
        assert!(!table_exists(&backup_db, "asset_rights"));
    }
    let backup_meta: Value =
        serde_json::from_slice(&fs::read(backup_dir.join("library.json")).unwrap()).unwrap();
    assert_eq!(backup_meta["schema_version"], json!(4));
    assert_eq!(backup_meta["library_id"], json!(seed.library_id));
    let meta: Value =
        serde_json::from_slice(&fs::read(ws.library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));

    // All later schema objects exist and rights were seeded for old assets.
    let db = open_db(&ws.library);
    for table in [
        "asset_rights",
        "asset_rights_history",
        "access_rules",
        "content_profiles",
        "content_units",
        "timed_tracks",
        "media_frames",
        "media_index_state",
        "candidate_sets",
        "transfer_receipts",
        "conflict_decisions",
        "asset_classes",
    ] {
        assert!(table_exists(&db, table), "missing table {table}");
    }
    let rights_rows: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM asset_rights WHERE revision = 1 AND updated_by_json LIKE '%schema_v17_seed%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rights_rows, 2);

    // Old assets remain fully readable with preserved technical facts.
    let effect = asset_by_code(&seed, "A");
    let hidden = asset_by_code(&seed, "D");
    let effect_view = ws.get_asset(&effect.asset_id);
    assert_eq!(effect_view.version.frame_map.frames.len(), 8);
    assert!(effect_view.version.frame_map.frames[7].empty);
    assert_eq!(effect_view.version.sequences[0].fps, Some(12.0));
    assert_eq!(
        effect_view.version.file_refs[0].blob_sha256,
        effect.blob_sha256
    );
    assert_eq!(effect_view.metadata.fields.series.as_deref(), Some(SERIES));
    let hidden_view = ws.get_asset(&hidden.asset_id);
    assert_eq!(hidden_view.asset_class, AssetClass::StaticImage);
    let search = wait_search_ids(
        &mut ws.admin,
        Some("向上爆发"),
        SearchFilters::default(),
        &[effect.asset_id.as_str(), hidden.asset_id.as_str()],
    );
    assert_eq!(search.items.len(), 2);
    let frame_filter = ws
        .admin
        .assets_search(&SearchParams {
            filters: SearchFilters {
                asset_class: Some(AssetClass::FrameSequence),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("frame filter search");
    assert_eq!(frame_filter.items.len(), 1);
    assert_eq!(frame_filter.items[0].asset_id, effect.asset_id);
    let facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["series".to_string(), "asset_class".to_string()]),
        })
        .expect("facets");
    let series_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "series")
        .expect("series facet");
    assert_eq!(series_facet.values[0].value, SERIES);
    assert_eq!(series_facet.values[0].count, 2);

    // Preview rendering and manifest export still work on migrated blobs.
    let preview = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: effect.asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("preview legacy asset");
    assert_eq!(preview.frames.len(), 1);
    assert_eq!(preview.frames[0].frame_key, "f01");
    let preview_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read preview");
    let image_bytes = base64::engine::general_purpose::STANDARD
        .decode(&preview_read.data_base64)
        .expect("decode preview");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&image_bytes),
        preview_read.image_sha256
    );
    let export = export_and_verify(
        &mut ws,
        &effect.asset_id,
        Some(&effect.version_id),
        frames_spec(),
        "legacy-v4-frames",
    );
    assert_eq!(export.success_count, 1);
    assert!(export.items[0].output_count >= 7);
    let list = ws
        .admin
        .deliveries_list(&DeliveriesListParams::default())
        .expect("deliveries list");
    assert_eq!(list.deliveries.len(), 1);

    let old_job = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: seed.old_job_id.clone(),
        })
        .expect("old job readable");
    assert_eq!(old_job.status, JobStatus::Succeeded);
    assert_eq!(old_job.kind, JobKind::ImportCommit);

    // Rerun the MVP import task against the upgraded library.
    ws.write("rerun/mvp_rerun.png", &seeded_png(64, 64, 77));
    let (rerun_asset, _) = ws.import_one(item_with(
        "rerun/mvp_rerun.png",
        Some("/rerun/mvp"),
        Some(metadata_fields(
            "MVP 复跑",
            "升级后复跑 MVP 导入",
            "复跑导入测试。",
            "series-mvp",
            &["复跑"],
        )),
        Some(single_structure()),
        None,
    ));
    wait_search_ids(
        &mut ws.admin,
        Some("MVP 复跑"),
        SearchFilters::default(),
        &[rerun_asset.as_str()],
    );

    verify_upgraded_capabilities(&mut ws, &seed);
}

#[test]
fn historical_v1_v14_library_upgrades_and_reruns_old_tasks() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (mut ws, seed) = Workspace::start_historical(tmp, HISTORICAL_V1_SCHEMA_VERSION);
    let info = ws.admin.admin_server_info().expect("server info");
    assert_eq!(info.server.library_schema_version, 23);
    let backups = migration_backups(&ws.library, "migration-v14-to-v23-");
    assert_eq!(
        backups.len(),
        1,
        "expected one migration backup: {backups:?}"
    );
    {
        let backup_db = Connection::open(backups[0].join("catalog.db")).expect("backup db");
        assert_eq!(schema_migration_version(&backup_db), 14);
        assert!(table_exists(&backup_db, "output_roots"));
        assert!(!table_exists(&backup_db, "asset_rights"));
        assert!(!table_exists(&backup_db, "conflict_decisions"));
    }
    let backup_meta: Value =
        serde_json::from_slice(&fs::read(backups[0].join("library.json")).unwrap()).unwrap();
    assert_eq!(backup_meta["schema_version"], json!(14));
    assert_eq!(backup_meta["library_id"], json!(seed.library_id));

    let effect = asset_by_code(&seed, "A");
    let hidden = asset_by_code(&seed, "D");
    let old_job = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: seed.old_job_id.clone(),
        })
        .expect("old analysis job");
    assert_eq!(old_job.status, JobStatus::Succeeded);
    assert_eq!(old_job.kind, JobKind::AnalysisBatch);
    let JobResult::AnalysisBatch(batch) = old_job.result.expect("old batch result") else {
        panic!("expected analysis_batch result");
    };
    assert_eq!(batch.task_kind, TaskKind::SemanticAnalysis);
    assert_eq!(batch.items[0].asset_id, effect.asset_id);

    // Old asset search/preview/export and a rerun of the v1 analysis task.
    let search = wait_search_ids(
        &mut ws.admin,
        Some("向上爆发"),
        SearchFilters::default(),
        &[effect.asset_id.as_str(), hidden.asset_id.as_str()],
    );
    assert_eq!(search.items.len(), 2);
    let preview = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: hidden.asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("legacy preview");
    assert_eq!(preview.frames.len(), 1);
    export_and_verify(
        &mut ws,
        &effect.asset_id,
        Some(&effect.version_id),
        frames_spec(),
        "legacy-v14-frames",
    );
    export_and_verify(
        &mut ws,
        &effect.asset_id,
        Some(&effect.version_id),
        source_files_spec(),
        "legacy-v14-source",
    );

    let stub = ProviderStub::start();
    configure_provider(
        &mut ws.admin,
        "v1-semantic",
        &stub.endpoint,
        "v1-model",
        "1",
        vec![TaskKind::SemanticAnalysis],
        1,
        AnalysisProviderDeployment::External,
    );
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut ws.admin,
        TaskKind::SemanticAnalysis,
        "v1-semantic",
        true,
    );
    let semantic_job_id = submit_batch(
        &mut ws.admin,
        TaskKind::SemanticAnalysis,
        vec![effect.asset_id.clone()],
    );
    let job = wait_job(&mut ws.admin, &semantic_job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(
        stub.calls_with_task_model("semantic_analysis", "v1-model"),
        1
    );
    let JobResult::AnalysisBatch(rerun) = job.result.expect("rerun result") else {
        panic!("expected batch result");
    };
    assert_eq!(rerun.counts.succeeded, 1);

    verify_upgraded_capabilities(&mut ws, &seed);
}

fn import_plan_map(
    ws: &mut Workspace,
    items: Vec<ImportManifestItem>,
) -> HashMap<String, (String, String)> {
    let planned: Vec<String> = items.iter().map(|item| item.source.clone()).collect();
    let plan = ws.plan(items);
    assert_eq!(plan.failure_count, 0, "plan failures: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "commit job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
        panic!("expected import_commit result");
    };
    assert_eq!(commit.failure_count, 0, "commit failures: {commit:?}");
    let mut map = HashMap::new();
    for (source, item) in planned.iter().zip(commit.items) {
        assert!(item.ok, "import item failed: {:?}", item.error);
        assert_eq!(&item.source, source);
        map.insert(
            source.clone(),
            (
                item.asset_id.expect("asset id"),
                item.version_id.expect("version id"),
            ),
        );
    }
    map
}

struct TenantBOutcome {
    tenant_id: String,
    asset_id: String,
    version_id: String,
    hub_search_aliases: Vec<String>,
    hub_search_asset_ids: Vec<String>,
    candidate_set_id: String,
    export_delivery_id: String,
    export_manifest_sha: String,
    export_outputs: u32,
}

const DESCRIPTION_MARKER: &str = "隐秘描述标记";

fn run_joint_workflow(upgraded: bool) {
    let has_ffmpeg = require_ffmpeg_or_skip("phase7 joint workflow timed audio");

    let (mut source, historical_seed) = if upgraded {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (mut ws, seed) = Workspace::start_historical(tmp, HISTORICAL_V1_SCHEMA_VERSION);
        let info = ws.admin.admin_server_info().expect("historical core info");
        assert_eq!(info.server.library_schema_version, 23);
        assert_eq!(info.server.library_id, seed.library_id);
        assert_eq!(
            migration_backups(&ws.library, "migration-v14-to-v23-").len(),
            1
        );
        (ws, Some(seed))
    } else {
        (Workspace::start(), None)
    };
    let source_library_id = source
        .admin
        .admin_server_info()
        .expect("source info")
        .server
        .library_id;

    // Shared source fixture: two effect frames, a hidden distractor, a timed
    // audio clip with subtitles, a Spine atlas/action package, a glTF model and
    // a scratch asset for lifecycle events.
    if historical_seed.is_none() {
        source.write(
            "a/upward_burst.png",
            &samples::source_png(SampleCode::A).expect("sample A"),
        );
        source.write(
            "d/upward_burst.png",
            &samples::source_png(SampleCode::D).expect("sample D"),
        );
    }
    source.write("effects/peer.png", &seeded_png(128, 64, 7));
    if has_ffmpeg {
        generate_av_clip(
            &source.root.join("media/clip.mkv"),
            &[(0, 800, 440.0), (1600, 2400, 660.0)],
        );
        source.write(
            "media/clip.srt",
            sidecar_srt("lantern in the mist", "another lantern").as_bytes(),
        );
    }
    source.write("spine/hero.json", spine_fixture_json().as_bytes());
    source.write("spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    source.write("spine/page1.png", &texture_png(64, 32));
    source.write("spine/page2.png", &texture_png(64, 32));
    source.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png").as_bytes(),
    );
    source.write("models/hero_tex.png", &texture_png(16, 16));
    source.write("scratch/scratch.png", &seeded_png(64, 64, 41));

    let mut items = Vec::new();
    if historical_seed.is_none() {
        items.push(item_with(
            "a/upward_burst.png",
            Some("/legacy/A"),
            Some(metadata_fields(
                "向上爆发",
                "灰白能量从下向上展开的序列",
                "向上爆发系列，灰白能量从底部向上展开。",
                SERIES,
                &["向上爆发", "灰白", "爆发"],
            )),
            Some(samples::sample_frame_structure(SampleCode::A)),
            None,
        ));
        items.push(item_with(
            "d/upward_burst.png",
            Some("/legacy/D"),
            Some(metadata_fields(
                "向上爆发",
                "向上爆发静态图",
                "同名静态图，图案从下向上展开，全部不透明。",
                SERIES,
                &["向上爆发", "灰白", "爆发"],
            )),
            Some(samples::sample_frame_structure(SampleCode::D)),
            None,
        ));
    }
    items.push(item_with(
        "effects/peer.png",
        Some("/effects/peer"),
        Some(metadata_fields(
            "向上爆发 变体",
            "向上爆发灰白变体序列",
            "向上爆发变体，隐秘描述标记仅描述可见。",
            SERIES,
            &["向上爆发", "灰白", "爆发"],
        )),
        Some(grid_frame_structure(
            2,
            1,
            [64, 64],
            vec!["f00", "f01"],
            12.0,
            true,
            None,
        )),
        None,
    ));
    if has_ffmpeg {
        items.push(item_with(
            "media/clip.mkv",
            Some("/audio/clip"),
            Some(metadata_fields(
                "向上爆发 音效片段",
                "配套音频与画面片段",
                "向上爆发配套音效，含两段对白。",
                SERIES,
                &["向上爆发", "特效", "音频"],
            )),
            None,
            Some(vec![file_spec(
                FileRole::Subtitle,
                "media/clip.srt",
                Some("clip.srt"),
            )]),
        ));
    }
    items.push(item_with(
        "spine/hero.json",
        Some("/models/spine"),
        Some(metadata_fields(
            "英雄动作集",
            "Spine 图集与动作素材",
            "图集动作素材，可供游戏工程加载。",
            SERIES,
            &["动作", "图集", "特效"],
        )),
        None,
        Some(vec![
            file_spec(
                FileRole::AtlasMetadata,
                "spine/hero.atlas",
                Some("hero.atlas"),
            ),
            file_spec(FileRole::Texture, "spine/page1.png", Some("page1.png")),
            file_spec(FileRole::Texture, "spine/page2.png", Some("page2.png")),
        ]),
    ));
    items.push(item_with(
        "models/hero.gltf",
        Some("/models/gltf"),
        Some(metadata_fields(
            "英雄模型",
            "glTF 模型素材",
            "3D 模型素材。",
            SERIES,
            &["模型", "特效"],
        )),
        None,
        Some(vec![file_spec(
            FileRole::Texture,
            "models/hero_tex.png",
            Some("hero_tex.png"),
        )]),
    ));
    items.push(item_with(
        "scratch/scratch.png",
        Some("/scratch/item"),
        Some(metadata_fields(
            "临时回收站样本",
            "用于回收站变化的临时素材",
            "临时样本。",
            "series-scratch",
            &["临时"],
        )),
        Some(single_structure()),
        None,
    ));
    let imported = import_plan_map(&mut source, items);
    let (effect_asset, effect_v1) = match &historical_seed {
        Some(seed) => {
            let effect = asset_by_code(seed, "A");
            let old_job = source
                .admin
                .jobs_get(&GetJobParams {
                    job_id: seed.old_job_id.clone(),
                })
                .expect("historical old job preserved");
            assert_eq!(old_job.status, JobStatus::Succeeded);
            (effect.asset_id.clone(), effect.version_id.clone())
        }
        None => imported["a/upward_burst.png"].clone(),
    };
    let hidden_asset = match &historical_seed {
        Some(seed) => asset_by_code(seed, "D").asset_id.clone(),
        None => imported["d/upward_burst.png"].0.clone(),
    };
    let (peer_asset, _peer_version) = imported["effects/peer.png"].clone();
    let clip = if has_ffmpeg {
        Some(imported["media/clip.mkv"].clone())
    } else {
        None
    };
    let (spine_asset, spine_version) = imported["spine/hero.json"].clone();
    let (gltf_asset, _gltf_version) = imported["models/hero.gltf"].clone();
    let (scratch_asset, scratch_version) = imported["scratch/scratch.png"].clone();
    let original_effect_blob = source
        .get_asset(&effect_asset)
        .version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .expect("effect primary ref")
        .blob_sha256
        .clone();
    let spine_blob = source
        .get_asset(&spine_asset)
        .version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .expect("spine primary ref")
        .blob_sha256
        .clone();

    let mut expected_series_ids = vec![
        effect_asset.as_str(),
        hidden_asset.as_str(),
        peer_asset.as_str(),
        spine_asset.as_str(),
        gltf_asset.as_str(),
    ];
    if let Some((clip_id, _)) = &clip {
        expected_series_ids.push(clip_id.as_str());
    }
    wait_search_ids(
        &mut source.admin,
        None,
        SearchFilters {
            series: Some(SERIES.to_string()),
            ..SearchFilters::default()
        },
        &expected_series_ids,
    );

    // Target library (same tenant) and a second tenant with the same query
    // and asset names but its own Core and library.
    let mut target = Workspace::start();
    target.write("target/effect.png", &seeded_png(128, 64, 13));
    let (target_effect, target_effect_version) = import_plan_map(
        &mut target,
        vec![item_with(
            "target/effect.png",
            Some("/target/effect"),
            Some(metadata_fields(
                "向上爆发 目标库样本",
                "目标库中的同系列特效",
                "目标库样本描述。",
                SERIES,
                &["向上爆发", "灰白", "爆发"],
            )),
            Some(grid_frame_structure(
                2,
                1,
                [64, 64],
                vec!["f00", "f01"],
                12.0,
                true,
                None,
            )),
            None,
        )],
    )["target/effect.png"]
        .clone();
    wait_search_ids(
        &mut target.admin,
        Some("向上爆发"),
        SearchFilters::default(),
        &[target_effect.as_str()],
    );

    let mut tenant_b = Workspace::start();
    tenant_b.write("tb/effect.png", &seeded_png(128, 64, 29));
    let (tenant_b_asset, tenant_b_version) = import_plan_map(
        &mut tenant_b,
        vec![item_with(
            "tb/effect.png",
            Some("/tenant-b/effect"),
            Some(metadata_fields(
                "向上爆发 租户乙样本",
                "租户乙的同系列特效",
                "租户乙样本描述。",
                SERIES,
                &["向上爆发", "灰白", "爆发"],
            )),
            Some(grid_frame_structure(
                2,
                1,
                [64, 64],
                vec!["f00", "f01"],
                12.0,
                true,
                None,
            )),
            None,
        )],
    )["tb/effect.png"]
        .clone();
    wait_search_ids(
        &mut tenant_b.admin,
        Some("向上爆发"),
        SearchFilters::default(),
        &[tenant_b_asset.as_str()],
    );

    let hub_dir = source.tmp_path("hub");
    let hub_a = Hub::with_tenant(&hub_dir, TENANT_A);
    let hub_b = Hub::with_tenant(&hub_dir, TENANT_B);
    hub_a
        .library_add(
            "source",
            &source.library.to_string_lossy(),
            &source.runtime.to_string_lossy(),
            Some("source library".to_string()),
            None,
        )
        .expect("register source");
    hub_a
        .library_add(
            "target",
            &target.library.to_string_lossy(),
            &target.runtime.to_string_lossy(),
            Some("target library".to_string()),
            None,
        )
        .expect("register target");
    hub_b
        .library_add(
            "tenant-b-lib",
            &tenant_b.library.to_string_lossy(),
            &tenant_b.runtime.to_string_lossy(),
            Some("tenant b library".to_string()),
            None,
        )
        .expect("register tenant b");
    assert_eq!(
        source
            .admin
            .admin_server_info()
            .unwrap()
            .tenant_id
            .as_deref(),
        Some(TENANT_A)
    );
    assert_eq!(
        target
            .admin
            .admin_server_info()
            .unwrap()
            .tenant_id
            .as_deref(),
        Some(TENANT_A)
    );
    assert_eq!(
        tenant_b
            .admin
            .admin_server_info()
            .unwrap()
            .tenant_id
            .as_deref(),
        Some(TENANT_B)
    );
    let source_libs = hub_a.library_list().expect("source libraries").libraries;
    let source_aliases: HashSet<String> = source_libs
        .iter()
        .map(|record| record.alias.clone())
        .collect();
    assert_eq!(
        source_aliases,
        HashSet::from(["source".to_string(), "target".to_string()])
    );
    let b_libs = hub_b.library_list().expect("tenant b libraries").libraries;
    assert_eq!(b_libs.len(), 1);
    assert_eq!(b_libs[0].alias, "tenant-b-lib");
    assert_eq!(b_libs[0].tenant_id, TENANT_B);

    // Access rules: the AI principal reads a selected subset and field set;
    // hidden asset D is never granted. Rights facts are configured by admin.
    let mut allowed_ids = vec![
        effect_asset.clone(),
        peer_asset.clone(),
        spine_asset.clone(),
        gltf_asset.clone(),
        scratch_asset.clone(),
    ];
    if let Some((clip_id, _)) = &clip {
        allowed_ids.push(clip_id.clone());
    }
    let allowed_fields = [
        "title",
        "summary",
        "description",
        "tags",
        "series",
        "category",
        "license_scope",
        "valid_from",
        "valid_until",
        "review_status",
    ];
    let ai_rule_source = allow_assets_with_fields(
        &mut source.admin,
        AI_PRINCIPAL,
        &allowed_ids,
        &allowed_fields,
    );
    assert_eq!(ai_rule_source.access_generation, 1);
    let _ai_rule_target = allow_assets_with_fields(
        &mut target.admin,
        AI_PRINCIPAL,
        std::slice::from_ref(&target_effect),
        &allowed_fields,
    );
    revise_rights(
        &mut source.admin,
        &effect_asset,
        1,
        &[
            ("license_scope", rights_update(true, Some("commercial"))),
            (
                "valid_from",
                rights_update(true, Some("2026-01-01T00:00:00Z")),
            ),
            (
                "valid_until",
                rights_update(true, Some("2027-12-31T00:00:00Z")),
            ),
            ("review_status", rights_update(true, Some("accepted"))),
            (
                "responsible_party",
                rights_update(true, Some("rights-team")),
            ),
            (
                "source_credential",
                rights_update(true, Some("credential-secret")),
            ),
            ("note", rights_update(true, Some("private rights note"))),
        ],
    );
    if let Some((clip_id, _)) = &clip {
        revise_rights(
            &mut source.admin,
            clip_id,
            1,
            &[
                ("license_scope", rights_update(true, Some("internal"))),
                (
                    "valid_until",
                    rights_update(true, Some("2027-06-30T00:00:00Z")),
                ),
                ("review_status", rights_update(true, Some("unreviewed"))),
                ("responsible_party", rights_update(true, Some("audio-team"))),
                ("note", rights_update(true, Some("audio private note"))),
            ],
        );
    }

    // Tenant B runs its own searches, candidate set and export concurrently on
    // the same hub directory with its own tenant scope.
    let hub_dir_for_b = hub_dir.clone();
    let tenant_b_asset_for_main = tenant_b_asset.clone();
    let source_id_set = HashSet::from([
        effect_asset.clone(),
        peer_asset.clone(),
        hidden_asset.clone(),
        target_effect.clone(),
        spine_asset.clone(),
        gltf_asset.clone(),
    ]);
    let tenant_b_thread = std::thread::spawn(move || -> TenantBOutcome {
        let mut tb = tenant_b;
        let hub_b = Hub::with_tenant(&hub_dir_for_b, TENANT_B);
        let tenant_id = tb
            .admin
            .admin_server_info()
            .unwrap()
            .tenant_id
            .unwrap_or_default();
        let search = wait_search_ids(
            &mut tb.admin,
            Some("向上爆发"),
            SearchFilters::default(),
            &[tenant_b_asset.as_str()],
        );
        assert!(
            search
                .items
                .iter()
                .all(|card| card.asset_id == tenant_b_asset)
        );
        let hub_search = hub_b
            .search(HubSearchParams {
                query: Some("向上爆发".to_string()),
                filters: SearchFilters::default(),
                limit: Some(10),
                cursor: None,
                libraries: None,
                principal: None,
                preview: None,
                result_level: None,
            })
            .expect("tenant b hub search");
        let (_, _token, mut tb_ai) = issue_session(
            &mut tb.admin,
            &tb.runtime,
            PrincipalKind::Ai,
            "tenant-b-ai",
            CapabilityTier::ReadOnly,
            "mcp",
        );
        let candidates = tb_ai
            .candidates_create(
                &CandidatesCreateParams {
                    name: Some("tenant-b-candidates".to_string()),
                    items: Some(vec![CandidateRefInput {
                        asset_id: tenant_b_asset.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: Some("f00".to_string()),
                    }]),
                    ..Default::default()
                },
                None,
            )
            .expect("tenant b candidate set");
        let export = export_and_verify(
            &mut tb,
            &tenant_b_asset,
            Some(&tenant_b_version),
            frames_spec(),
            "tenant-b-frames",
        );
        assert_eq!(export.success_count, 1);
        TenantBOutcome {
            tenant_id,
            asset_id: tenant_b_asset.clone(),
            version_id: tenant_b_version.clone(),
            hub_search_aliases: hub_search
                .items
                .iter()
                .map(|item| item.library_alias.clone())
                .collect(),
            hub_search_asset_ids: hub_search
                .items
                .iter()
                .map(|item| item.card.asset_id.clone())
                .collect(),
            candidate_set_id: candidates.candidate_set_id.clone(),
            export_delivery_id: export.delivery_id.clone(),
            export_manifest_sha: export.manifest_sha256.clone(),
            export_outputs: export.items[0].output_count,
        }
    });

    // --- Step 1: authorization, search, similarity, timed audio, candidates ---
    let (_, ai_token, mut ai) = source.issue_session(
        PrincipalKind::Ai,
        AI_PRINCIPAL,
        CapabilityTier::ReadOnly,
        "mcp",
    );
    let (_, _operator_token, mut operator) = source.issue_session(
        PrincipalKind::Human,
        "human-operator",
        CapabilityTier::FullContentWrite,
        "desktop",
    );
    let (_, _reviewer_token, mut reviewer) = source.issue_session(
        PrincipalKind::Human,
        "human-reviewer",
        CapabilityTier::FullContentWrite,
        "remote-ui",
    );
    let (_, observer_token, mut observer) = source.issue_session(
        PrincipalKind::Human,
        "human-observer",
        CapabilityTier::ReadOnly,
        "desktop-ui",
    );

    // Rights visibility and independent access rules.
    let ai_rights = ai
        .assets_rights_get(&RightsGetParams {
            asset_id: effect_asset.clone(),
            fields: None,
            include_history: None,
        })
        .expect("ai rights");
    assert_eq!(ai_rights.status, RightsStatus::Valid);
    assert_eq!(ai_rights.revision, 2);
    assert_eq!(
        ai_rights.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );
    assert_eq!(
        ai_rights.fields["valid_until"].value.as_deref(),
        Some("2027-12-31T00:00:00Z")
    );
    assert_eq!(
        ai_rights.fields["review_status"].value.as_deref(),
        Some("accepted")
    );
    assert!(!ai_rights.fields.contains_key("note"));
    assert!(!ai_rights.fields.contains_key("responsible_party"));
    assert!(!ai_rights.fields.contains_key("source_credential"));
    for hidden in [
        RightsField::Note,
        RightsField::ResponsibleParty,
        RightsField::SourceCredential,
    ] {
        let error = expect_api_error(ai.assets_rights_get(&RightsGetParams {
            asset_id: effect_asset.clone(),
            fields: Some(vec![hidden]),
            include_history: None,
        }));
        assert_eq!(error.code, ErrorCode::OutOfScope);
        assert_eq!(error.details["reason"], json!("field_out_of_scope"));
    }
    let ai_effect = ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("ai get effect")
        .items[0]
        .asset
        .clone()
        .expect("visible effect");
    assert_eq!(
        ai_effect.metadata.fields.description.as_deref(),
        Some("向上爆发系列，灰白能量从底部向上展开。")
    );
    let ai_hidden = ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: hidden_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("hidden get");
    assert_eq!(ai_hidden.failure_count, 1);
    assert_eq!(
        ai_hidden.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let ai_desc_search = ai
        .assets_search(&SearchParams {
            query: Some(DESCRIPTION_MARKER.to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("ai description search");
    assert!(
        ai_desc_search
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset),
        "description is readable before the ACL change: {ai_desc_search:?}"
    );
    let ai_series_search = ai
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("ai series search");
    let ai_series_ids: HashSet<String> = ai_series_search
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert!(ai_series_ids.contains(&effect_asset));
    assert!(ai_series_ids.contains(&peer_asset));
    assert!(!ai_series_ids.contains(&hidden_asset));
    let frame_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                asset_class: Some(AssetClass::FrameSequence),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("frame search");
    let frame_ids: HashSet<String> = frame_search
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert_eq!(
        frame_ids,
        HashSet::from([effect_asset.clone(), peer_asset.clone()])
    );
    let format_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                format_id: Some("png".to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("format search");
    assert!(
        format_search
            .items
            .iter()
            .any(|card| card.asset_id == effect_asset)
    );
    assert!(
        format_search
            .items
            .iter()
            .all(|card| card.asset_id != hidden_asset)
    );
    let hidden_facet = expect_api_error(ai.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec!["rights_responsible_party".to_string()]),
    }));
    assert_eq!(hidden_facet.code, ErrorCode::OutOfScope);
    assert_eq!(hidden_facet.details["reason"], json!("field_out_of_scope"));
    let facets = ai
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "series".to_string(),
                "asset_class".to_string(),
                "rights_license_scope".to_string(),
            ]),
        })
        .expect("ai facets");
    let series_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "series")
        .expect("series facet");
    let series_count = series_facet
        .values
        .iter()
        .find(|value| value.value == SERIES)
        .map(|value| value.count)
        .expect("series facet value");
    assert_eq!(series_count, expected_series_ids.len() as u64 - 1);
    let license_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "rights_license_scope")
        .expect("license facet");
    assert_eq!(
        license_facet
            .values
            .iter()
            .find(|value| value.value == "commercial")
            .map(|value| value.count),
        Some(1)
    );
    let class_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "asset_class")
        .expect("class facet");
    let class_total: u64 = class_facet.values.iter().map(|value| value.count).sum();
    assert_eq!(class_total, allowed_ids.len() as u64);
    assert_eq!(
        class_facet
            .values
            .iter()
            .find(|value| value.value == "static_image")
            .map(|value| value.count),
        Some(1)
    );
    assert_eq!(
        class_facet
            .values
            .iter()
            .find(|value| value.value == "frame_sequence")
            .map(|value| value.count),
        Some(2)
    );

    // Multi-library hub search as the AI principal: both libraries visible,
    // hidden asset omitted, result cards carry their origin library.
    let ai_principal = PrincipalRef {
        kind: PrincipalKind::Ai,
        id: AI_PRINCIPAL.to_string(),
        display_name: None,
    };
    let hub_search = hub_a
        .search(HubSearchParams {
            query: Some("向上爆发".to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(20),
            cursor: None,
            libraries: None,
            principal: Some(ai_principal.clone()),
            preview: None,
            result_level: None,
        })
        .expect("hub search as ai");
    assert_eq!(hub_search.coverage.requested, 2);
    assert_eq!(hub_search.coverage.online, 2);
    assert!(!hub_search.coverage.partial);
    let source_card = hub_search
        .items
        .iter()
        .find(|item| item.card.asset_id == effect_asset)
        .expect("source effect card");
    assert_eq!(source_card.library_alias, "source");
    assert_eq!(source_card.library_id, source_library_id);
    assert_eq!(source_card.card.version_id, effect_v1);
    let target_card = hub_search
        .items
        .iter()
        .find(|item| item.card.asset_id == target_effect)
        .expect("target effect card");
    assert_eq!(target_card.library_alias, "target");
    assert_eq!(target_card.card.version_id, target_effect_version);
    assert!(
        hub_search
            .items
            .iter()
            .all(|item| item.card.asset_id != hidden_asset
                && item.card.asset_id != tenant_b_asset_for_main)
    );
    let cross_tenant = hub_a
        .search(HubSearchParams {
            query: Some("向上爆发".to_string()),
            libraries: Some(vec!["tenant-b-lib".to_string()]),
            limit: Some(10),
            ..HubSearchParams::default()
        })
        .expect_err("tenant a must not search tenant b library");
    assert_eq!(cross_tenant.code, "out_of_scope");
    assert_eq!(cross_tenant.details["reason"], json!("tenant_mismatch"));

    // Reference-frame similarity with a stub visual provider.
    let stub = ProviderStub::start();
    configure_provider(
        &mut source.admin,
        "provider-a",
        &stub.endpoint,
        "model-a",
        "1",
        vec![
            TaskKind::VisualEmbedding,
            TaskKind::Transcription,
            TaskKind::Ocr,
            TaskKind::SemanticAnalysis,
        ],
        1,
        AnalysisProviderDeployment::External,
    );
    source
        .admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100_000),
                max_concurrency: Some(4),
            },
            None,
        )
        .expect("analysis settings");
    set_policy(
        &mut source.admin,
        TaskKind::VisualEmbedding,
        "provider-a",
        true,
    );
    set_policy(
        &mut source.admin,
        TaskKind::Transcription,
        "provider-a",
        true,
    );
    let missing_index = expect_api_error(ai.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(effect_asset.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: Some("f01".to_string()),
            time_ms: None,
            track_id: None,
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: Some(20),
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(missing_index.code, ErrorCode::Conflict);
    assert_eq!(
        missing_index.details["reason"],
        json!("visual_index_missing")
    );
    let visual_job_id = submit_batch(
        &mut source.admin,
        TaskKind::VisualEmbedding,
        vec![
            effect_asset.clone(),
            peer_asset.clone(),
            hidden_asset.clone(),
        ],
    );
    let visual_job = wait_job(&mut source.admin, &visual_job_id);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    assert!(stub.calls_with_task_model("visual_embedding", "model-a") > 0);
    let similar_admin = source
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect_asset.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("admin find similar");
    assert_eq!(similar_admin.reference.frames, vec!["f01".to_string()]);
    assert!(
        similar_admin
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    assert!(
        similar_admin
            .items
            .iter()
            .any(|card| card.asset_id == hidden_asset)
    );
    assert!(
        similar_admin
            .items
            .iter()
            .all(|card| card.asset_id != effect_asset)
    );
    let similar_ai = ai
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect_asset.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("ai find similar");
    assert!(
        similar_ai
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    assert!(
        similar_ai
            .items
            .iter()
            .all(|card| card.asset_id != hidden_asset && card.asset_id != effect_asset)
    );
    assert!(
        similar_ai
            .retrieval
            .modes_used
            .contains(&RetrievalMode::VisualVector)
    );
    assert!(similar_ai.retrieval.coverage.visual_vector_indexed >= 1);

    // Timed audio localization (transcription + subtitle search + audition).
    if let Some((clip_id, clip_version)) = &clip {
        let media_job = wait_media_index(
            &mut source.admin,
            clip_id,
            clip_version,
            Duration::from_secs(90),
        );
        assert_eq!(media_job.status, JobStatus::Succeeded, "{media_job:?}");
        let JobResult::MediaIndex(index_result) = media_job.result.expect("media index result")
        else {
            panic!("expected media_index result");
        };
        assert_eq!(index_result.status, "done");
        assert!(!index_result.tool_missing);
        let transcription_job_id = submit_batch(
            &mut source.admin,
            TaskKind::Transcription,
            vec![clip_id.clone()],
        );
        let transcription_job = wait_job(&mut source.admin, &transcription_job_id);
        assert_eq!(
            transcription_job.status,
            JobStatus::Succeeded,
            "{transcription_job:?}"
        );
        let inspect = source
            .admin
            .content_inspect(&ContentInspectParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                include_units: Some(true),
                units_limit: Some(200),
                units_cursor: None,
            })
            .expect("clip inspect");
        let track_kinds: Vec<TimedTrackKind> =
            inspect.tracks.iter().map(|track| track.kind).collect();
        assert!(track_kinds.contains(&TimedTrackKind::Video));
        assert!(track_kinds.contains(&TimedTrackKind::Audio));
        assert_eq!(inspect.timed_index.as_ref().unwrap().status, "done");
        assert!(
            inspect
                .units_summary
                .kinds
                .get("subtitle_cue")
                .copied()
                .unwrap_or(0)
                >= 2
        );
        assert!(
            inspect
                .units_summary
                .kinds
                .get("transcript_segment")
                .copied()
                .unwrap_or(0)
                >= 2
        );

        let transcript_search = ai
            .assets_search(&SearchParams {
                query: Some("orchid".to_string()),
                filters: SearchFilters {
                    series: Some(SERIES.to_string()),
                    ..SearchFilters::default()
                },
                limit: Some(50),
                ..SearchParams::default()
            })
            .expect("transcript search");
        let clip_card = transcript_search
            .items
            .iter()
            .find(|card| card.asset_id == *clip_id)
            .expect("clip card in transcript search");
        let transcript_matches: Vec<&TimedMatch> = clip_card
            .timed_matches
            .iter()
            .filter(|item| item.hit_basis == TimedHitBasis::Transcript)
            .collect();
        assert!(transcript_matches.len() >= 2, "{clip_card:?}");
        assert!(
            transcript_matches
                .iter()
                .any(|item| item.start_ms <= 100 && item.end_ms >= 700)
        );
        assert!(
            transcript_matches
                .iter()
                .any(|item| item.start_ms >= 1550 && item.end_ms <= 2450)
        );
        let subtitle_search = ai
            .assets_search(&SearchParams {
                query: Some("lantern".to_string()),
                filters: SearchFilters {
                    series: Some(SERIES.to_string()),
                    ..SearchFilters::default()
                },
                limit: Some(50),
                ..SearchParams::default()
            })
            .expect("subtitle search");
        let subtitle_card = subtitle_search
            .items
            .iter()
            .find(|card| card.asset_id == *clip_id)
            .expect("clip card in subtitle search");
        let subtitle_matches: Vec<&TimedMatch> = subtitle_card
            .timed_matches
            .iter()
            .filter(|item| item.hit_basis == TimedHitBasis::Subtitle)
            .collect();
        assert!(subtitle_matches.len() >= 2, "{subtitle_card:?}");
        assert!(
            subtitle_matches
                .iter()
                .any(|item| item.start_ms >= 500 && item.end_ms <= 1200)
        );
        assert!(
            subtitle_matches
                .iter()
                .any(|item| item.start_ms >= 2500 && item.end_ms <= 3100)
        );
        let first_match = transcript_matches[0];
        let audition = ai
            .content_audition(&ContentAuditionParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                track_id: Some(first_match.track_id.clone()),
                start_ms: first_match.start_ms,
                end_ms: Some(first_match.end_ms),
                duration_ms: None,
                sample_rate_hz: None,
                channels: None,
                inline: Some(true),
            })
            .expect("content audition");
        assert_eq!(audition.mime, "audio/wav");
        assert_eq!(audition.track_id, first_match.track_id);
        assert_eq!(audition.start_ms, first_match.start_ms);
        assert_eq!(audition.end_ms, first_match.end_ms);
        let audio_bytes = base64::engine::general_purpose::STANDARD
            .decode(audition.data_base64.as_deref().expect("inline audition"))
            .expect("decode audition");
        assert_eq!(&audio_bytes[0..4], b"RIFF");
        assert_eq!(
            shiori_core::process::auth::sha256_hex(&audio_bytes),
            audition.sha256
        );
        let timed_preview = ai
            .previews_timed(&PreviewsTimedParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                track_id: None,
                kind: Some(PreviewKind::Filmstrip),
                start_ms: 800,
                end_ms: 1600,
                sample_rate_hz: Rational::new(12, 1),
                columns: None,
                background: None,
                inline: Some(false),
            })
            .expect("timed preview");
        assert!(!timed_preview.preview.frames.is_empty());
        assert!(timed_preview.preview.timed.is_some());
        assert!(
            timed_preview
                .preview
                .frames
                .iter()
                .all(|frame| frame.time_ms.is_none_or(|ms| (800.0..1600.0).contains(&ms)))
        );
    }

    // Candidate sets: AI and the human operator keep different orders, each
    // session sees only its own set, and previews use the captured version.
    let mut ai_candidate_refs = vec![
        CandidateRefInput {
            asset_id: peer_asset.clone(),
            version_id: None,
            sequence_name: Some("default".to_string()),
            frame_key: Some("f00".to_string()),
        },
        CandidateRefInput {
            asset_id: effect_asset.clone(),
            version_id: None,
            sequence_name: Some("default".to_string()),
            frame_key: Some("f01".to_string()),
        },
    ];
    if let Some((clip_id, _)) = &clip {
        ai_candidate_refs.push(CandidateRefInput {
            asset_id: clip_id.clone(),
            version_id: None,
            sequence_name: None,
            frame_key: None,
        });
    }
    let ai_set = ai
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("ai-shortlist".to_string()),
                items: Some(ai_candidate_refs.clone()),
                ..Default::default()
            },
            None,
        )
        .expect("ai candidate set");
    assert_eq!(ai_set.count as usize, ai_candidate_refs.len());
    assert_eq!(ai_set.valid_count, ai_set.count);
    assert_eq!(ai_set.items[0].asset_id, peer_asset);
    assert_eq!(ai_set.items[1].asset_id, effect_asset);
    assert_eq!(ai_set.items[1].version_id, effect_v1);
    assert_eq!(ai_set.items[1].frame_key.as_deref(), Some("f01"));
    let ai_set_preview = ai
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: ai_set.candidate_set_id.clone(),
            index: 1,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("ai candidate preview");
    assert_eq!(ai_set_preview.state, CandidateItemState::Valid);
    assert_eq!(ai_set_preview.version_id, effect_v1);
    assert_eq!(ai_set_preview.preview.frames[0].frame_key, "f01");
    let operator_set_refs = {
        let mut refs = vec![CandidateRefInput {
            asset_id: effect_asset.clone(),
            version_id: None,
            sequence_name: Some("default".to_string()),
            frame_key: Some("f01".to_string()),
        }];
        if let Some((clip_id, _)) = &clip {
            refs.push(CandidateRefInput {
                asset_id: clip_id.clone(),
                version_id: None,
                sequence_name: None,
                frame_key: None,
            });
        }
        refs.push(CandidateRefInput {
            asset_id: peer_asset.clone(),
            version_id: None,
            sequence_name: Some("default".to_string()),
            frame_key: Some("f00".to_string()),
        });
        refs
    };
    let operator_set = operator
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("human-confirm".to_string()),
                items: Some(operator_set_refs),
                ..Default::default()
            },
            None,
        )
        .expect("operator candidate set");
    assert_eq!(operator_set.items[0].asset_id, effect_asset);
    assert_ne!(operator_set.candidate_set_id, ai_set.candidate_set_id);
    assert_eq!(
        ai.candidates_list(&CandidatesListParams::default())
            .expect("ai candidate list")
            .sets
            .len(),
        1
    );
    assert_eq!(
        operator
            .candidates_list(&CandidatesListParams::default())
            .expect("operator candidate list")
            .sets
            .len(),
        1
    );

    // Disconnect both the observer and the AI client before the human edits.
    let observer_cursor = latest_event_seq(&mut observer);
    drop(observer);
    let ai_cursor = latest_event_seq(&mut ai);
    drop(ai);

    // --- Step 2: human confirmation, frame structure edit/merge, model
    // selection, hub move, exports and previews ---
    let confirm_preview = operator
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: operator_set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("confirm preview");
    assert_eq!(confirm_preview.state, CandidateItemState::Valid);
    assert_eq!(confirm_preview.version_id, effect_v1);
    let confirmed = operator
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: operator_set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("人工确认：向上爆发序列".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("candidate metadata writeback");
    assert_eq!(confirmed.status, BatchStatus::Succeeded, "{confirmed:?}");
    assert!(confirmed.items[0].applied);
    assert_eq!(confirmed.items[0].metadata_revision, Some(2));
    let effect_after_confirm = source.get_asset(&effect_asset);
    assert_eq!(effect_after_confirm.metadata_revision, 2);
    assert_eq!(
        effect_after_confirm.metadata.fields.summary.as_deref(),
        Some("人工确认：向上爆发序列")
    );

    let set_v2 = operator
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: effect_asset.clone(),
                expected_version: effect_v1.clone(),
                frame_structure: frame_merge_structure(24.0),
                dry_run: None,
            },
            None,
        )
        .expect("set frame structure");
    let effect_v2 = set_v2.current_version_id.clone();
    assert_eq!(set_v2.version.as_ref().unwrap().version_number, 2);
    assert_eq!(
        set_v2.version.as_ref().unwrap().sequences[0].fps,
        Some(24.0)
    );
    let stale_merge = expect_api_error(reviewer.assets_merge_frame_structure(
        &merge_frame_params(&effect_asset, &effect_v1, &effect_v1, 30.0, None),
        None,
    ));
    assert_eq!(stale_merge.code, ErrorCode::StaleVersion);
    assert_eq!(
        stale_merge.details["current"]["current_version_id"],
        json!(effect_v2)
    );
    let merged = reviewer
        .assets_merge_frame_structure(
            &merge_frame_params(
                &effect_asset,
                &effect_v1,
                &effect_v2,
                30.0,
                Some(vec![FrameStructureMergeChoice {
                    field: Some("fps".to_string()),
                    decision: Some(MergeDecision::Manual),
                    value: Some(json!(30.0)),
                }]),
            ),
            None,
        )
        .expect("merge frame structure");
    let effect_v3 = merged.version_id.clone().expect("merged version");
    assert_eq!(merged.status, FrameStructureMergeStatus::Merged);
    assert_eq!(merged.version_number, Some(3));
    assert_eq!(merged.summary.as_ref().unwrap().fps, Some(30.0));
    let decisions = source
        .admin
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id: Some(effect_asset.clone()),
            kind: Some(ConflictDecisionKind::FrameStructure),
            limit: Some(10),
            cursor: None,
        })
        .expect("frame decisions");
    assert_eq!(decisions.decisions.len(), 1);
    assert_eq!(
        decisions.decisions[0].result_ref.as_deref(),
        Some(effect_v3.as_str())
    );

    // Tighten the AI read policy while its client is disconnected.
    let mut acl_update = access_rule_params(
        PrincipalKind::Ai,
        AI_PRINCIPAL,
        AccessEffect::Allow,
        AccessResourceScope::AssetIds,
        Some(&allowed_ids),
        AccessFieldScope::Names,
        Some(&[
            "title",
            "summary",
            "tags",
            "series",
            "category",
            "license_scope",
            "valid_from",
            "valid_until",
            "review_status",
        ]),
        AccessCollectionScope::All,
        None,
    );
    acl_update.rule_id = Some(ai_rule_source.rule.rule_id.clone());
    acl_update.expected_revision = Some(ai_rule_source.rule.revision);
    let updated_rule = source
        .admin
        .admin_access_rule_set(&acl_update, None)
        .expect("update ai access rule");
    assert!(updated_rule.access_generation > ai_rule_source.access_generation);

    // Reconnect the AI client with the same credential; its read view now
    // reflects the tightened fields, the new version and the stale candidates.
    let mut ai = ApiClient::connect_data(&source.runtime, ai_token.clone()).expect("ai reconnect");
    let after_acl = ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("ai get after acl")
        .items[0]
        .asset
        .clone()
        .expect("ai effect after acl");
    assert_eq!(after_acl.metadata.fields.description, None);
    assert_eq!(
        after_acl.metadata.fields.summary.as_deref(),
        Some("人工确认：向上爆发序列")
    );
    assert_eq!(after_acl.metadata_revision, 2);
    assert_eq!(after_acl.current_version_id, effect_v3);
    assert_eq!(after_acl.version.version_number, 3);
    assert_eq!(after_acl.version.sequences[0].fps, Some(30.0));
    assert_eq!(
        after_acl.version.file_refs[0].blob_sha256,
        original_effect_blob
    );
    for (version_id, number, fps, origin) in [
        (&effect_v1, 1u32, 12.0f64, VersionOrigin::Import),
        (&effect_v2, 2, 24.0, VersionOrigin::StructureUpdate),
        (&effect_v3, 3, 30.0, VersionOrigin::StructureUpdate),
    ] {
        let view = ai
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: effect_asset.clone(),
                    version_id: Some(version_id.clone()),
                }],
                include_suggestions: None,
            })
            .expect("ai historical version")
            .items[0]
            .asset
            .clone()
            .expect("historical version asset");
        assert_eq!(view.selected_version_id, *version_id);
        assert_eq!(view.version.version_number, number);
        assert_eq!(view.version.sequences[0].fps, Some(fps));
        assert_eq!(view.version.origin, origin);
        assert_eq!(view.version.file_refs[0].blob_sha256, original_effect_blob);
        assert_eq!(view.version.frame_map.frames.len(), 8);
        assert!(view.version.frame_map.frames[7].empty);
    }
    let ai_desc_after = ai
        .assets_search(&SearchParams {
            query: Some(DESCRIPTION_MARKER.to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("ai hidden description search");
    assert!(ai_desc_after.items.is_empty());
    let admin_desc_after = source
        .admin
        .assets_search(&SearchParams {
            query: Some(DESCRIPTION_MARKER.to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("admin description search");
    assert!(
        admin_desc_after
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    let ai_candidates = ai
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: ai_set.candidate_set_id.clone(),
            include_assets: None,
        })
        .expect("ai candidates after version change");
    let stale_effect_item = ai_candidates
        .items
        .iter()
        .find(|item| item.asset_id == effect_asset)
        .expect("effect candidate item");
    assert_eq!(stale_effect_item.state, CandidateItemState::VersionChanged);
    assert_eq!(
        stale_effect_item.current_version_id.as_deref(),
        Some(effect_v3.as_str())
    );
    assert!(
        stale_effect_item
            .hint
            .as_deref()
            .unwrap_or("")
            .contains(&effect_v3)
    );
    let stale_index = stale_effect_item.index;
    let stale_preview = ai
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: ai_set.candidate_set_id.clone(),
            index: stale_index,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("stale candidate preview");
    assert_eq!(stale_preview.state, CandidateItemState::VersionChanged);
    assert_eq!(stale_preview.version_id, effect_v1);
    assert_eq!(stale_preview.preview.frames[0].frame_key, "f01");
    assert_eq!(
        stale_preview.current_version_id.as_deref(),
        Some(effect_v3.as_str())
    );

    // Lifecycle change during the disconnected window: trash and restore.
    let trash = operator
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: scratch_asset.clone(),
                    expected_version: Some(scratch_version.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash scratch");
    assert_eq!(trash.status, BatchStatus::Succeeded, "{trash:?}");
    assert_eq!(trash.items[0].status, LifecycleItemStatus::Trashed);
    let trash_list = source
        .admin
        .admin_trash_list(&TrashListParams {
            limit: None,
            cursor: None,
        })
        .expect("trash list");
    assert!(
        trash_list
            .items
            .iter()
            .any(|item| item.asset_id == scratch_asset)
    );
    let restored_scratch = operator
        .assets_restore(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: scratch_asset.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore scratch");
    assert_eq!(
        restored_scratch.items[0].status,
        LifecycleItemStatus::Restored
    );
    assert_eq!(
        source.get_asset(&scratch_asset).lifecycle.status,
        LifecycleState::Active
    );

    // Model selection, inspection and previews through the AI session.
    let model_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                asset_class: Some(AssetClass::Model),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("model search");
    let model_ids: HashSet<String> = model_search
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert_eq!(
        model_ids,
        HashSet::from([spine_asset.clone(), gltf_asset.clone()])
    );
    let spine_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                model_family: Some("spine".to_string()),
                model_action: Some("walk".to_string()),
                model_skin: Some("alt".to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("spine search");
    assert_eq!(spine_search.items.len(), 1);
    assert_eq!(spine_search.items[0].asset_id, spine_asset);
    let gltf_search = ai
        .assets_search(&SearchParams {
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                model_family: Some("3d".to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("gltf search");
    assert_eq!(gltf_search.items.len(), 1);
    assert_eq!(gltf_search.items[0].asset_id, gltf_asset);
    let model_facets = ai
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["model_family".to_string(), "model_action".to_string()]),
        })
        .expect("model facets");
    let family_facet = model_facets
        .fields
        .iter()
        .find(|field| field.name == "model_family")
        .expect("model family facet");
    assert_eq!(
        family_facet
            .values
            .iter()
            .find(|value| value.value == "spine")
            .map(|value| value.count),
        Some(1)
    );
    assert_eq!(
        family_facet
            .values
            .iter()
            .find(|value| value.value == "3d")
            .map(|value| value.count),
        Some(1)
    );
    let spine_inspect = ai
        .content_inspect(&ContentInspectParams {
            asset_id: spine_asset.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("spine inspect");
    assert_eq!(spine_inspect.capability.format_id, "spine_skeleton");
    assert_eq!(spine_inspect.profile.parse_state, ContentParseState::Parsed);
    let spine_model = spine_inspect.model.expect("spine model summary");
    assert_eq!(spine_model.family, "spine");
    assert!(spine_model.actions.contains(&"walk".to_string()));
    assert!(spine_model.skins.contains(&"alt".to_string()));
    let spine_preview = ai
        .previews_model(&PreviewsModelParams {
            asset_id: spine_asset.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                skin: Some("alt".to_string()),
                animation: Some("walk".to_string()),
                sample_ms: Some(250),
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("spine preview");
    assert!(!spine_preview.preview.frames.is_empty());
    assert_eq!(spine_preview.preview.processor.id, "shiori-spine-collage");
    let spine_meta = spine_preview.preview.model.expect("spine preview meta");
    assert_eq!(spine_meta.skin.as_deref(), Some("alt"));
    assert_eq!(spine_meta.animation.as_deref(), Some("walk"));
    let gltf_preview = ai
        .previews_model(&PreviewsModelParams {
            asset_id: gltf_asset.clone(),
            version_id: None,
            selector: None,
            inline: Some(false),
        })
        .expect("gltf preview");
    assert!(!gltf_preview.preview.frames.is_empty());
    assert_eq!(gltf_preview.preview.model.expect("gltf meta").family, "3d");

    // Hub transfer with an interrupted export and resumed completion.
    let plan = hub_a
        .transfer_plan(TransferPlanParams {
            source: "source".to_string(),
            target: "target".to_string(),
            asset_id: spine_asset.clone(),
            placement_override: None,
        })
        .expect("transfer plan");
    assert!(plan.ready, "{plan:?}");
    assert_eq!(plan.source_version_id, spine_version);
    assert_eq!(plan.placement.path, "/models/spine");
    assert_eq!(plan.steps, vec!["export", "import", "finalize"]);
    let target_before = target
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: spine_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("target before transfer");
    assert!(target_before.items[0].asset.is_none());
    let exported = hub_a
        .transfer_commit(TransferCommitParams {
            transfer_id: Some(plan.transfer_id.clone()),
            stop_after: Some("export".to_string()),
            ..TransferCommitParams::default()
        })
        .expect("transfer export phase");
    assert_eq!(exported.record.state, "exported");
    assert!(exported.record.exported_at.is_some());
    assert!(exported.record.package_digest.is_some());
    let package_dir = PathBuf::from(&plan.package_dir);
    assert!(package_dir.join("transfer.json").is_file());
    assert!(package_dir.join("blobs").is_dir());
    let source_status_mid = source
        .admin
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: plan.transfer_id.clone(),
        })
        .expect("source status mid");
    assert_eq!(source_status_mid.export.unwrap().state, "exported");
    assert!(
        source
            .admin
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: plan.transfer_id.clone(),
            })
            .unwrap()
            .import
            .is_none()
    );
    assert_eq!(
        source.get_asset(&spine_asset).lifecycle.status,
        LifecycleState::Active
    );
    assert!(
        target
            .admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: spine_asset.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .is_none()
    );
    let resumed = hub_a
        .transfer_resume_one(&plan.transfer_id)
        .expect("resume transfer");
    assert_eq!(resumed.record.state, "completed");
    assert_eq!(resumed.verified, Some(true), "{resumed:?}");
    assert_eq!(
        source.get_asset(&spine_asset).lifecycle.status,
        LifecycleState::Trashed
    );
    let moved_spine = target.get_asset(&spine_asset);
    assert_eq!(moved_spine.lifecycle.status, LifecycleState::Active);
    assert_eq!(moved_spine.current_version_id, spine_version);
    assert_eq!(moved_spine.placement.path, "/models/spine");
    assert_eq!(moved_spine.version.file_refs[0].blob_sha256, spine_blob);
    let moved_inspect = target
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: spine_asset.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("moved spine inspect");
    assert_eq!(moved_inspect.capability.format_id, "spine_skeleton");
    let moved_preview = target
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: spine_asset.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                skin: Some("default".to_string()),
                animation: Some("walk".to_string()),
                sample_ms: Some(100),
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("moved spine preview");
    assert!(!moved_preview.preview.frames.is_empty());
    let moved_search = hub_a
        .search(HubSearchParams {
            query: Some("英雄动作集".to_string()),
            limit: Some(10),
            ..HubSearchParams::default()
        })
        .expect("hub search after move");
    let moved_card = moved_search
        .items
        .iter()
        .find(|item| item.card.asset_id == spine_asset)
        .expect("moved spine card");
    assert_eq!(moved_card.library_alias, "target");
    assert!(
        moved_search
            .items
            .iter()
            .all(|item| item.library_alias != "source")
    );

    // Manifest exports: frames, timed frames, source package and previews.
    let frames_export = export_and_verify(
        &mut source,
        &effect_asset,
        Some(&effect_v3),
        frames_spec(),
        "phase7-frames",
    );
    assert_eq!(frames_export.success_count, 1);
    assert!(frames_export.items[0].output_count >= 7);
    if let Some((clip_id, clip_version)) = &clip {
        let timed_export = export_and_verify(
            &mut source,
            clip_id,
            Some(clip_version),
            timed_export_spec(800, 1600, Rational::new(12, 1)),
            "phase7-timed",
        );
        assert_eq!(timed_export.success_count, 1);
        assert!(timed_export.items[0].output_count > 0);
        let delivery = source
            .admin
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: timed_export.delivery_id.clone(),
                include_manifest: Some(true),
            })
            .expect("timed delivery");
        let manifest: Value =
            serde_json::from_str(delivery.manifest_json.as_deref().expect("timed manifest"))
                .expect("timed manifest json");
        let timed_frames = &manifest["items"][0]["timed_frames"];
        assert_eq!(
            timed_frames["plan"]["target_count"].as_u64(),
            Some(u64::from(timed_export.items[0].output_count))
        );
        assert_eq!(
            timed_frames["frames"].as_array().unwrap().len(),
            timed_export.items[0].output_count as usize
        );
    }
    let source_export = export_and_verify(
        &mut target,
        &spine_asset,
        Some(&spine_version),
        source_files_spec(),
        "phase7-source-package",
    );
    assert_eq!(source_export.success_count, 1);
    let source_delivery = target
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: source_export.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("source package delivery");
    let source_manifest: Value = serde_json::from_str(
        source_delivery
            .manifest_json
            .as_deref()
            .expect("source package manifest"),
    )
    .expect("source manifest json");
    let source_files = source_manifest["items"][0]["source_files"]
        .as_array()
        .expect("source files");
    assert_eq!(source_files.len(), 4);
    let primary_entry = source_files
        .iter()
        .find(|entry| entry["role"] == json!("primary"))
        .expect("primary source entry");
    assert_eq!(primary_entry["blob_sha256"], json!(spine_blob));
    let frame_preview = source
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: effect_asset.clone(),
            version_id: Some(effect_v1.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("historical frame preview");
    let frame_read = source
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: frame_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("historical frame read");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(
            base64::engine::general_purpose::STANDARD
                .decode(&frame_read.data_base64)
                .expect("preview png")
        ),
        frame_read.image_sha256
    );

    // --- Step 3: model switch, restart recovery, reconnect, backup restore ---
    let fingerprint_ids = vec![
        effect_asset.clone(),
        peer_asset.clone(),
        hidden_asset.clone(),
        spine_asset.clone(),
        gltf_asset.clone(),
    ];
    let fingerprint_before = {
        let db = open_db(&source.library);
        authority_fingerprint(&db, &fingerprint_ids)
    };
    configure_provider(
        &mut source.admin,
        "provider-b",
        &stub.endpoint,
        "model-b",
        "2",
        vec![
            TaskKind::VisualEmbedding,
            TaskKind::Transcription,
            TaskKind::Ocr,
            TaskKind::SemanticAnalysis,
        ],
        2,
        AnalysisProviderDeployment::External,
    );
    let switch_assets = vec![
        effect_asset.clone(),
        peer_asset.clone(),
        hidden_asset.clone(),
    ];
    let switch_preview = source
        .admin
        .analysis_switch_preview(&AnalysisSwitchParams {
            targets: vec![AnalysisSwitchTarget {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "provider-b".to_string(),
            }],
            asset_ids: Some(switch_assets.clone()),
            asset_class: None,
            collection_id: None,
            retry_failed: Some(false),
        })
        .expect("switch preview");
    let target_preview = &switch_preview.targets[0];
    assert_eq!(target_preview.model, "model-b");
    assert_eq!(target_preview.model_version, "2");
    assert_eq!(target_preview.space_id.len(), 64);
    assert_eq!(target_preview.eligible_assets, 3);
    assert!(target_preview.pending_units > 0);
    let target_space_id = target_preview.space_id.clone();
    let switch_submit = source
        .admin
        .analysis_switch_submit(
            &AnalysisSwitchParams {
                targets: vec![AnalysisSwitchTarget {
                    task_kind: TaskKind::VisualEmbedding,
                    provider_id: "provider-b".to_string(),
                }],
                asset_ids: Some(switch_assets.clone()),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(false),
            },
            Some("phase7-switch-submit"),
        )
        .expect("switch submit");
    let switch_job = wait_job(&mut source.admin, &switch_submit.targets[0].submit.job_id);
    assert_eq!(switch_job.status, JobStatus::Succeeded);
    let calls_after_switch = stub.calls_with_task_model("visual_embedding", "model-b");
    assert!(calls_after_switch > 0);
    let head = source
        .admin
        .analysis_switch_activate(
            &AnalysisSwitchActivateParams {
                task_kind: TaskKind::VisualEmbedding,
                provider_id: "provider-b".to_string(),
                expected_generation: None,
                allow_partial: Some(true),
            },
            None,
        )
        .expect("activate switch");
    assert_eq!(head.active.provider_id, "provider-b");
    assert_eq!(head.active.model, "model-b");
    assert_eq!(head.active.model_version, "2");
    assert_eq!(head.active.generation, 1);
    assert_eq!(head.active.space_id, target_space_id);
    let index_status = source
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams {
            task_kind: Some(TaskKind::VisualEmbedding),
        })
        .expect("index status");
    assert!(index_status.heads.iter().any(|head| {
        head.task_kind == TaskKind::VisualEmbedding
            && head
                .head
                .as_ref()
                .is_some_and(|view| view.active.provider_id == "provider-b")
    }));
    assert!(index_status.spaces.iter().any(|space| {
        space.provider_id == "provider-b"
            && space.active
            && space.space_id == target_space_id
            && space
                .coverage
                .iter()
                .any(|coverage| coverage.covered_assets >= 3)
    }));
    let similar_after_switch = ai
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect_asset.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("find similar under new head");
    assert!(
        similar_after_switch
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    assert!(
        similar_after_switch
            .items
            .iter()
            .all(|card| card.asset_id != hidden_asset)
    );
    assert_eq!(
        similar_after_switch
            .retrieval
            .coverage
            .visual_space_id
            .as_deref(),
        Some(target_space_id.as_str())
    );
    assert_eq!(
        similar_after_switch
            .retrieval
            .coverage
            .visual_head_generation,
        Some(1)
    );
    assert_eq!(
        stub.calls_with_task_model("visual_embedding", "model-b"),
        calls_after_switch,
        "find_similar must use indexed vectors"
    );
    let rollback = source
        .admin
        .analysis_switch_rollback(
            &AnalysisSwitchRollbackParams {
                task_kind: TaskKind::VisualEmbedding,
                expected_generation: Some(1),
            },
            None,
        )
        .expect("rollback switch");
    assert_eq!(rollback.task_kind, TaskKind::VisualEmbedding);
    assert!(rollback.head.is_none());
    assert!(rollback.fallback_to_policy);
    let fingerprint_after_switch = {
        let db = open_db(&source.library);
        authority_fingerprint(&db, &fingerprint_ids)
    };
    assert_eq!(fingerprint_before, fingerprint_after_switch);
    let rollback_missing = expect_api_error(source.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(effect_asset.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: Some("f01".to_string()),
            time_ms: None,
            track_id: None,
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: Some(20),
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(rollback_missing.code, ErrorCode::Conflict);
    assert_eq!(
        rollback_missing.details["reason"],
        json!("visual_index_missing")
    );
    let rebuild_job_id = submit_batch(
        &mut source.admin,
        TaskKind::VisualEmbedding,
        vec![
            effect_asset.clone(),
            peer_asset.clone(),
            hidden_asset.clone(),
        ],
    );
    let rebuild_job = wait_job(&mut source.admin, &rebuild_job_id);
    assert_eq!(rebuild_job.status, JobStatus::Succeeded, "{rebuild_job:?}");
    let similar_after_rollback = source
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(effect_asset.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f01".to_string()),
                time_ms: None,
                track_id: None,
                candidate_set_id: None,
                index: None,
            },
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("find similar after rollback rebuild");
    assert!(
        similar_after_rollback
            .items
            .iter()
            .any(|card| card.asset_id == peer_asset)
    );
    assert_eq!(
        similar_after_rollback
            .retrieval
            .coverage
            .visual_head_generation,
        None
    );
    {
        let db = open_db(&source.library);
        let old_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'provider-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let new_vectors: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_vectors
                 WHERE task_kind = 'visual_embedding' AND provider_id = 'provider-b'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(old_vectors > 0, "old space vectors must be retained");
        assert!(new_vectors > 0, "new space vectors must be built");
    }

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

    // Backup and restore the source library to a new path; start a new Core.
    let backup_dir = source.tmp_path("backup-main");
    let backup = source
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    assert_eq!(backup.library_id, source_library_id);
    assert_eq!(backup.library_schema_version, 23);
    let verified = source
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("backup verify");
    assert!(verified.valid, "{verified:?}");
    let restored_path = source.tmp_path("restored-main");
    let restored = source
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restored_path.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("backup restore");
    assert_eq!(restored.library_id, source_library_id);
    assert_eq!(restored.library_schema_version, 23);
    assert!(restored.derived_cleared);
    assert!(restored.requires_session_reissue);
    assert!(restored.sessions_revoked >= 1);
    let restored_runtime = source.tmp_path("restored-runtime");
    let restored_log = source.tmp_path("restored-core.log");
    let mut restored_ws = Workspace::attach(
        &source.base_dir.clone(),
        &restored_path,
        &restored_runtime,
        &restored_log,
        &base_envs(),
    );
    let restored_info = restored_ws
        .admin
        .admin_server_info()
        .expect("restored info");
    assert_eq!(restored_info.server.library_id, source_library_id);
    assert_eq!(restored_info.server.library_schema_version, 23);
    assert_eq!(restored_info.tenant_id.as_deref(), Some(TENANT_A));
    let restored_epoch = restored_ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("restored events")
        .stream_epoch;
    assert!(restored_epoch > 0, "backup restore increments stream epoch");
    let mut old_ai_on_restored =
        ApiClient::connect_data(&restored_ws.runtime, ai_token.clone()).expect("old token connect");
    let old_ai_after_restore =
        expect_api_error(old_ai_on_restored.assets_search(&SearchParams::default()));
    assert_eq!(old_ai_after_restore.code, ErrorCode::Unauthenticated);
    assert_eq!(
        old_ai_after_restore.details["reason"],
        json!("session_revoked")
    );

    let restored_search_ids = vec![
        effect_asset.as_str(),
        hidden_asset.as_str(),
        peer_asset.as_str(),
    ];
    wait_search_ids(
        &mut restored_ws.admin,
        Some("向上爆发"),
        SearchFilters {
            series: Some(SERIES.to_string()),
            ..SearchFilters::default()
        },
        &restored_search_ids,
    );
    let (_, _restored_ai_token, mut restored_ai) = restored_ws.issue_session(
        PrincipalKind::Ai,
        AI_PRINCIPAL,
        CapabilityTier::ReadOnly,
        "mcp",
    );
    let restored_effect = restored_ws.get_asset(&effect_asset);
    assert_eq!(restored_effect.current_version_id, effect_v3);
    assert_eq!(restored_effect.metadata_revision, 2);
    assert_eq!(
        restored_effect.metadata.fields.summary.as_deref(),
        Some("人工确认：向上爆发序列")
    );
    assert_eq!(
        restored_effect.version.file_refs[0].blob_sha256,
        original_effect_blob
    );
    let restored_spine = restored_ws.get_asset(&spine_asset);
    assert_eq!(restored_spine.lifecycle.status, LifecycleState::Trashed);
    assert_eq!(restored_spine.current_version_id, spine_version);
    assert_eq!(restored_spine.version.file_refs[0].blob_sha256, spine_blob);
    let restored_first_job = restored_ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: first_job.clone(),
        })
        .expect("restored recovered job");
    assert_eq!(restored_first_job.status, JobStatus::Succeeded);
    assert!(
        restored_first_job
            .history
            .iter()
            .any(|entry| entry.kind == "retry")
    );
    let restored_old_version = restored_ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: Some(effect_v1.clone()),
            }],
            include_suggestions: None,
        })
        .expect("restored historical version")
        .items[0]
        .asset
        .clone()
        .expect("restored historical asset");
    assert_eq!(restored_old_version.version.version_number, 1);
    assert!(restored_old_version.version.frame_map.frames[7].empty);
    let restored_frame_preview = restored_ai
        .previews_get(&PreviewsGetParams {
            asset_id: effect_asset.clone(),
            version_id: Some(effect_v1.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("restored historical preview");
    assert_eq!(restored_frame_preview.frames[0].frame_key, "f01");
    let restored_frame_read = restored_ai
        .previews_read(&PreviewReadParams {
            preview_id: restored_frame_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("restored historical preview read");
    assert!(!restored_frame_read.data_base64.is_empty());
    let restored_ai_rights = restored_ai
        .assets_rights_get(&RightsGetParams {
            asset_id: effect_asset.clone(),
            fields: None,
            include_history: None,
        })
        .expect("restored rights");
    assert_eq!(restored_ai_rights.revision, 2);
    assert_eq!(
        restored_ai_rights.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );
    assert!(!restored_ai_rights.fields.contains_key("note"));
    let restored_ai_effect = restored_ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: effect_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("restored ai get")
        .items[0]
        .asset
        .clone()
        .expect("restored ai effect");
    assert_eq!(restored_ai_effect.metadata.fields.description, None);
    let restored_ai_hidden = restored_ai
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: hidden_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("restored hidden");
    assert_eq!(
        restored_ai_hidden.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let restored_rules = restored_ws
        .admin
        .admin_access_rule_list(&AccessRuleListParams::default())
        .expect("restored rules");
    assert!(
        restored_rules
            .rules
            .iter()
            .any(|rule| rule.principal_id == AI_PRINCIPAL)
    );
    let restored_audit = read_all_audit(&mut restored_ws.admin, Some("admin.backup.restore"));
    assert!(!restored_audit.is_empty());
    let restored_events = read_events(&mut restored_ws.admin, 0).0;
    assert!(
        restored_events
            .iter()
            .any(|event| event.event_type == "library.restored")
    );

    // Re-locate historical frames and timed media segments after restore.
    if let Some((clip_id, clip_version)) = &clip {
        let repaired_job = wait_media_index(
            &mut restored_ws.admin,
            clip_id,
            clip_version,
            Duration::from_secs(90),
        );
        assert_eq!(
            repaired_job.status,
            JobStatus::Succeeded,
            "{repaired_job:?}"
        );
        let transcription_job_id = submit_batch(
            &mut restored_ws.admin,
            TaskKind::Transcription,
            vec![clip_id.clone()],
        );
        let transcription_job = wait_job(&mut restored_ws.admin, &transcription_job_id);
        assert_eq!(
            transcription_job.status,
            JobStatus::Succeeded,
            "{transcription_job:?}"
        );
        let restored_timed_search = restored_ai
            .assets_search(&SearchParams {
                query: Some("orchid".to_string()),
                filters: SearchFilters {
                    series: Some(SERIES.to_string()),
                    ..SearchFilters::default()
                },
                limit: Some(50),
                ..SearchParams::default()
            })
            .expect("restored timed search");
        let card = restored_timed_search
            .items
            .iter()
            .find(|card| card.asset_id == *clip_id)
            .expect("restored clip card");
        let matches: Vec<&TimedMatch> = card
            .timed_matches
            .iter()
            .filter(|item| item.hit_basis == TimedHitBasis::Transcript)
            .collect();
        assert!(matches.len() >= 2, "{card:?}");
        let audition = restored_ai
            .content_audition(&ContentAuditionParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                track_id: Some(matches[0].track_id.clone()),
                start_ms: matches[0].start_ms,
                end_ms: Some(matches[0].end_ms),
                duration_ms: None,
                sample_rate_hz: None,
                channels: None,
                inline: Some(true),
            })
            .expect("restored audition");
        assert_eq!(audition.mime, "audio/wav");
        assert!(audition.data_base64.is_some());
        let timed_preview = restored_ai
            .previews_timed(&PreviewsTimedParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                track_id: None,
                kind: Some(PreviewKind::Filmstrip),
                start_ms: 800,
                end_ms: 1600,
                sample_rate_hz: Rational::new(12, 1),
                columns: None,
                background: None,
                inline: Some(false),
            })
            .expect("restored timed preview");
        assert!(!timed_preview.preview.frames.is_empty());
        let inspect = restored_ws
            .admin
            .content_inspect(&ContentInspectParams {
                asset_id: clip_id.clone(),
                version_id: Some(clip_version.clone()),
                include_units: Some(true),
                units_limit: Some(200),
                units_cursor: None,
            })
            .expect("restored content inspect");
        assert_eq!(inspect.timed_index.as_ref().unwrap().status, "done");
        assert!(
            inspect
                .units_summary
                .kinds
                .get("transcript_segment")
                .copied()
                .unwrap_or(0)
                >= 2
        );
    } else {
        eprintln!(
            "SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable context=phase7 timed media re-location after restore"
        );
    }

    // Hub failover to the restored Core; the tenant-a search still routes.
    let failover = hub_a
        .library_failover(LibraryFailoverParams {
            alias: "source".to_string(),
            library_dir: restored_path.to_string_lossy().into_owned(),
            runtime_dir: restored_runtime.to_string_lossy().into_owned(),
            data_address: None,
            admin_address: None,
            admin_token_env: None,
            admin_token_file: None,
            timeout_seconds: Some(10),
            name: None,
            weight: None,
        })
        .expect("hub failover to restored core");
    assert_eq!(failover.library.library_id, source_library_id);
    assert_eq!(
        failover.library.library_dir,
        restored_path.to_string_lossy()
    );
    assert_eq!(failover.library.tenant_id, TENANT_A);
    source.stop();
    let probe = hub_a.library_probe(Some("source")).expect("probe source");
    assert!(probe.libraries[0].online, "{probe:?}");
    assert_eq!(probe.libraries[0].matches_registration, Some(true));
    let post_failover_search = hub_a
        .search(HubSearchParams {
            query: Some("向上爆发".to_string()),
            filters: SearchFilters {
                series: Some(SERIES.to_string()),
                ..SearchFilters::default()
            },
            limit: Some(20),
            principal: Some(ai_principal.clone()),
            ..HubSearchParams::default()
        })
        .expect("post-failover hub search");
    assert_eq!(post_failover_search.coverage.online, 2);
    assert!(
        post_failover_search
            .items
            .iter()
            .any(|item| item.card.asset_id == effect_asset && item.library_alias == "source")
    );
    assert!(
        post_failover_search
            .items
            .iter()
            .all(|item| item.card.asset_id != hidden_asset)
    );

    // Tenant B's concurrent workflow completed on its own scope and results.
    let outcome_b = tenant_b_thread.join().expect("tenant b thread");
    assert_eq!(outcome_b.tenant_id, TENANT_B);
    assert_eq!(outcome_b.version_id.len(), 36);
    assert_eq!(
        outcome_b.hub_search_aliases,
        vec!["tenant-b-lib".to_string()]
    );
    assert_eq!(
        outcome_b.hub_search_asset_ids,
        vec![outcome_b.asset_id.clone()]
    );
    assert!(
        outcome_b
            .hub_search_asset_ids
            .iter()
            .all(|id| !source_id_set.contains(id))
    );
    assert!(!outcome_b.candidate_set_id.is_empty());
    assert_eq!(outcome_b.export_outputs, 2);
    assert_eq!(outcome_b.export_manifest_sha.len(), 64);
    assert!(!outcome_b.export_delivery_id.is_empty());
    let all_tenants = hub_a.tenant_list(true).expect("tenant list all");
    assert!(
        all_tenants
            .tenants
            .iter()
            .any(|item| item.tenant_id == TENANT_A)
    );
    assert!(
        all_tenants
            .tenants
            .iter()
            .any(|item| item.tenant_id == TENANT_B)
    );
    let scoped_tenants = hub_b.tenant_list(false).expect("tenant b list");
    assert_eq!(scoped_tenants.tenants.len(), 1);
    assert_eq!(scoped_tenants.tenants[0].tenant_id, TENANT_B);

    restored_ws.stop();
}

#[test]
fn joint_workflow_fresh_environment() {
    run_joint_workflow(false);
}

#[test]
fn joint_workflow_upgraded_v14_environment() {
    run_joint_workflow(true);
}

#[test]
fn historical_migration_failure_rolls_back_and_newer_schema_exits_code_4() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path();
    let library = base.join("library");
    let seed = create_historical_library(&library, HISTORICAL_V1_SCHEMA_VERSION)
        .expect("historical v14 library");
    {
        let db = Connection::open(library.join("catalog.db")).expect("catalog");
        db.execute("CREATE TABLE transfer_receipts(x TEXT)", [])
            .expect("inject conflicting table");
    }
    let runtime = base.join("runtime");
    let log = base.join("failed-core.log");
    let output = Command::new(core_bin())
        .args([
            "--library",
            library.to_str().unwrap(),
            "--runtime-dir",
            runtime.to_str().unwrap(),
        ])
        .envs(base_envs())
        .output()
        .expect("run failing core");
    assert!(!output.status.success());
    assert_ne!(output.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("failed to apply library migration"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    {
        let db = Connection::open(library.join("catalog.db")).expect("catalog");
        assert_eq!(schema_migration_version(&db), 14);
        assert!(table_exists(&db, "transfer_receipts"));
        assert!(!table_exists(&db, "job_history"));
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('transfer_receipts')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 1);
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(14));
    assert_eq!(
        migration_backups(&library, "migration-v14-to-v23-").len(),
        1
    );

    // Removing the conflict lets the next startup migrate and take another
    // pre-migration backup.
    {
        let db = Connection::open(library.join("catalog.db")).expect("catalog");
        db.execute("DROP TABLE transfer_receipts", []).unwrap();
    }
    let mut ws = Workspace::attach(base, &library, &runtime, &log, &base_envs());
    let info = ws.admin.admin_server_info().expect("info");
    assert_eq!(info.server.library_schema_version, 23);
    assert_eq!(info.server.library_id, seed.library_id);
    assert_eq!(
        migration_backups(&library, "migration-v14-to-v23-").len(),
        2
    );
    let effect = asset_by_code(&seed, "A");
    assert_eq!(ws.get_asset(&effect.asset_id).asset_id, effect.asset_id);
    ws.stop();

    // A library newer than this build is rejected with exit code 4 and left
    // untouched (no backup directory, metadata unchanged).
    let future = base.join("future-library");
    fs::create_dir_all(&future).unwrap();
    let future_meta = json!({
        "library_id": "40000000-0000-4000-8000-000000000000",
        "schema_version": 24,
        "created_at": "2026-12-24T00:00:00Z",
    });
    fs::write(
        future.join("library.json"),
        serde_json::to_vec_pretty(&future_meta).unwrap(),
    )
    .unwrap();
    fs::copy(library.join("catalog.db"), future.join("catalog.db")).unwrap();
    let future_runtime = base.join("future-runtime");
    let output = Command::new(core_bin())
        .args([
            "--library",
            future.to_str().unwrap(),
            "--runtime-dir",
            future_runtime.to_str().unwrap(),
        ])
        .envs(base_envs())
        .output()
        .expect("run future-schema core");
    assert_eq!(output.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("newer than supported"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let unchanged: Value =
        serde_json::from_slice(&fs::read(future.join("library.json")).unwrap()).unwrap();
    assert_eq!(unchanged["schema_version"], json!(24));
    assert!(!future.join("backups").exists());

    // The database can also be ahead of this build while library.json still
    // reports the previous schema; the DB check must reject it with code 4.
    let future_db = base.join("future-db-library");
    fs::create_dir_all(&future_db).unwrap();
    let mut future_db_meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    future_db_meta["schema_version"] = json!(23);
    fs::write(
        future_db.join("library.json"),
        serde_json::to_vec_pretty(&future_db_meta).unwrap(),
    )
    .unwrap();
    fs::copy(library.join("catalog.db"), future_db.join("catalog.db")).unwrap();
    {
        let db = Connection::open(future_db.join("catalog.db")).expect("future db");
        db.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (24, '2026-12-24T00:00:00Z')",
            [],
        )
        .expect("insert future migration");
    }
    let future_db_runtime = base.join("future-db-runtime");
    let output = Command::new(core_bin())
        .args([
            "--library",
            future_db.to_str().unwrap(),
            "--runtime-dir",
            future_db_runtime.to_str().unwrap(),
        ])
        .envs(base_envs())
        .output()
        .expect("run future-db core");
    assert_eq!(output.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("newer than supported"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let future_db_unchanged: Value =
        serde_json::from_slice(&fs::read(future_db.join("library.json")).unwrap()).unwrap();
    assert_eq!(future_db_unchanged["schema_version"], json!(23));
    assert!(!future_db.join("backups").exists());
}
