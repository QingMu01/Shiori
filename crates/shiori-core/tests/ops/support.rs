use super::*;

pub(crate) fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

pub(crate) fn db_count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0))
        .unwrap_or_else(|error| panic!("count query failed ({sql}): {error}"))
}

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) _log: PathBuf,
    pub(crate) samples_root: PathBuf,
    pub(crate) proc: Option<CoreServer>,
    pub(crate) admin: ApiClient,
    pub(crate) clock: String,
}

impl Workspace {
    pub(crate) fn start() -> Self {
        Self::start_env(&[])
    }

    pub(crate) fn start_env(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        samples::write_sample_tree(&samples_root).expect("write samples");
        let clock = "2026-12-19T10:00:00Z".to_string();
        let mut envs = vec![
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", clock.as_str()),
        ];
        envs.extend_from_slice(extra_envs);
        let (proc, admin) = start_core(&library, &runtime, &log, &envs);
        Self {
            _tmp: tmp,
            library,
            runtime,
            _log: log,
            samples_root,
            proc: Some(proc),
            admin,
            clock,
        }
    }

    pub(crate) fn tmp_path(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }

    pub(crate) fn stop(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            proc.stop();
        }
    }

    pub(crate) fn add_import_root(&mut self) -> String {
        let existing = self
            .admin
            .admin_import_root_list()
            .expect("list roots")
            .roots;
        if let Some(root) = existing.into_iter().next() {
            return root.root_id;
        }
        self.admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.samples_root.to_string_lossy().into_owned(),
                    label: Some("samples".to_string()),
                },
                None,
            )
            .expect("add root")
            .root
            .root_id
    }

    pub(crate) fn import_items(
        &mut self,
        items: Vec<ImportManifestItem>,
    ) -> Vec<ImportCommitItemResult> {
        let root_id = self.add_import_root();
        let plan = self
            .admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest { items },
                    preview_options: None,
                },
                None,
            )
            .expect("plan import");
        assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id,
                },
                None,
            )
            .expect("commit import");
        let job = self.wait_job(&commit.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        match job.result.expect("job result") {
            JobResult::ImportCommit(result) => result.items,
            other => panic!("unexpected result {other:?}"),
        }
    }

    pub(crate) fn import_sample(&mut self, code: SampleCode) -> (String, String) {
        let items = self.import_items(vec![samples::sample_manifest_item(code)]);
        let item = items.into_iter().next().expect("item");
        (
            item.asset_id.expect("asset id"),
            item.version_id.expect("version id"),
        )
    }

    pub(crate) fn wait_job(&mut self, job_id: &str) -> JobView {
        wait_job_terminal(&mut self.admin, job_id)
    }

    pub(crate) fn get_asset(&mut self, asset_id: &str) -> AssetView {
        self.admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.to_string(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .expect("assets.get")
            .items
            .into_iter()
            .next()
            .expect("item")
            .asset
            .expect("asset")
    }

    pub(crate) fn wait_derived_ready(&self, version_ids: &[String]) {
        wait_for("condition", Duration::from_secs(10), || {
            let db = open_db(&self.library);
            let pending = db_count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            );
            if pending != 0 {
                return false;
            }
            for version_id in version_ids {
                let ready: i64 = db
                    .query_row(
                        "SELECT COUNT(*) FROM derived_outputs
                         WHERE version_id = ?1 AND output_kind = 'preview'
                           AND content_sha256 != ''",
                        [version_id],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);
                let stats: i64 = db
                    .query_row(
                        "SELECT COUNT(*) FROM derived_outputs
                         WHERE version_id = ?1 AND output_kind = 'version_stats'
                           AND manifest_json IS NOT NULL",
                        [version_id],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);
                if ready == 0 || stats == 0 {
                    return false;
                }
            }
            true
        });
    }

    pub(crate) fn backup(&mut self, destination: &Path, key: Option<&str>) -> BackupInfo {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).expect("destination parent");
        }
        self.admin
            .admin_backup_create(
                &BackupCreateParams {
                    destination: destination.to_string_lossy().into_owned(),
                },
                key,
            )
            .expect("backup create")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            proc.stop();
        }
    }
}

pub(crate) fn copy_dir_recursive(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create dest");
    for entry in fs::read_dir(source).expect("read source") {
        let entry = entry.expect("entry");
        let kind = entry.file_type().expect("file type");
        let dest = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_dir_recursive(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).expect("copy file");
        }
    }
}

pub(crate) fn rehash_manifest(backup_dir: &Path, mutate: impl FnOnce(&mut Value)) {
    let manifest_path = backup_dir.join("backup.json");
    let bytes = fs::read(&manifest_path).expect("manifest");
    let mut value: Value = serde_json::from_slice(&bytes).expect("manifest json");
    let catalog_bytes = fs::read(backup_dir.join("catalog.db")).expect("catalog");
    let catalog_sha = shiori_core::process::auth::sha256_hex(&catalog_bytes);
    value["catalog_sha256"] = Value::String(catalog_sha);
    mutate(&mut value);
    let canonical = shiori_core::storage::canonical_json::canonical_json_bytes(&value)
        .expect("canonical manifest");
    fs::write(&manifest_path, canonical).expect("write manifest");
}

pub(crate) fn assert_restore_inconsistent(
    admin: &mut ApiClient,
    backup_path: &Path,
    target: &Path,
    expected_issue: &str,
) {
    let error = expect_api_error(admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: backup_path.to_string_lossy().into_owned(),
            target_path: target.to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("backup_path"));
    assert_eq!(error.details["reason"], json!("backup_inconsistent"));
    assert_eq!(error.details["issue"], json!(expected_issue), "{error:?}");
    assert!(!target.exists(), "failed restore must not leave target");
    if let Some(parent) = target.parent()
        && let Ok(entries) = fs::read_dir(parent)
    {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !(name.starts_with(".shiori-restore-") && name.ends_with(".tmp")),
                "failed restore left staging dir {name}"
            );
        }
    }
}

pub(crate) fn downgrade_to_v13(library: &Path) {
    {
        let db = Connection::open(library.join("catalog.db")).expect("open catalog");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS approvals;
             DROP TABLE IF EXISTS asset_derivations;
             DROP TABLE IF EXISTS export_delivery_items;
             DROP TABLE IF EXISTS export_deliveries;
             DROP TABLE IF EXISTS session_output_roots;
             DROP TABLE IF EXISTS output_roots;
             DELETE FROM settings WHERE key = 'approval_policy';
             DROP TABLE IF EXISTS candidate_items;
             DROP TABLE IF EXISTS candidate_sets;
             DROP TABLE IF EXISTS job_history;
             ALTER TABLE jobs DROP COLUMN cancel_requested_at;
             ALTER TABLE jobs DROP COLUMN cancel_reason;
             DROP TABLE IF EXISTS analysis_index_heads;
             DROP INDEX IF EXISTS idx_analysis_units_active_target;
             DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
             ALTER TABLE analysis_providers DROP COLUMN deployment;
             ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;
             ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;
             ALTER TABLE analysis_outbound_log DROP COLUMN external;
             ALTER TABLE analysis_usage DROP COLUMN external;
             DROP TABLE IF EXISTS asset_rights_history;
             DROP TABLE IF EXISTS asset_rights;
             DROP TABLE IF EXISTS access_rules;
             DELETE FROM settings WHERE key = \'access_generation\';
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
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DELETE FROM schema_migrations WHERE version IN (14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade db");
    }
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(13);
    let mut bytes = serde_json::to_vec_pretty(&meta).unwrap();
    bytes.push(b'\n');
    fs::write(&meta_path, bytes).unwrap();
}

pub(crate) fn build_backup_from_library(
    library: &Path,
    backup_path: &Path,
    schema_version: u32,
) -> String {
    fs::create_dir_all(backup_path.join("blobs")).unwrap();
    let catalog_path = backup_path.join("catalog.db");
    {
        let source = Connection::open(library.join("catalog.db")).expect("open source catalog");
        source
            .execute("VACUUM INTO ?1", params![catalog_path.to_string_lossy()])
            .expect("snapshot catalog");
    }
    let library_meta = fs::read(library.join("library.json")).expect("library.json");
    fs::write(backup_path.join("library.json"), &library_meta).unwrap();
    let snapshot = Connection::open(&catalog_path).expect("open snapshot");
    let counts = |sql: &str| -> u64 {
        snapshot
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .unwrap() as u64
    };
    let assets = counts("SELECT COUNT(*) FROM assets");
    let versions = counts("SELECT COUNT(*) FROM asset_versions");
    let file_refs = counts("SELECT COUNT(*) FROM version_file_refs");
    let mut refs: Vec<(String, u64)> = {
        let mut statement = snapshot
            .prepare(
                "SELECT DISTINCT f.blob_sha256, f.size_bytes
                 FROM version_file_refs f
                 JOIN asset_versions v ON v.version_id = f.version_id
                 JOIN assets a ON a.asset_id = v.asset_id
                 WHERE a.lifecycle IN ('active', 'trashed')
                 ORDER BY f.blob_sha256 ASC",
            )
            .unwrap();
        statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    refs.sort_by(|left, right| left.0.cmp(&right.0));
    drop(snapshot);
    let mut blob_bytes = 0u64;
    let mut blob_entries = Vec::new();
    for (sha, size) in &refs {
        let source = library
            .join("blobs")
            .join(&sha[..2])
            .join(&sha[2..4])
            .join(sha);
        let dest = backup_path
            .join("blobs")
            .join(&sha[..2])
            .join(&sha[2..4])
            .join(sha);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(&source, &dest).unwrap();
        blob_bytes += *size;
        blob_entries.push(json!({ "sha256": sha, "size_bytes": size }));
    }
    let catalog_sha = shiori_core::process::auth::sha256_hex(fs::read(&catalog_path).unwrap());
    let meta_sha = shiori_core::process::auth::sha256_hex(&library_meta);
    let meta_value: Value = serde_json::from_slice(&library_meta).unwrap();
    let manifest = json!({
        "schema": "shiori-backup-manifest-v1",
        "backup_id": uuid::Uuid::new_v4().to_string(),
        "created_at": "2026-12-19T10:00:00Z",
        "library_id": meta_value["library_id"],
        "library_schema_version": schema_version,
        "catalog_sha256": catalog_sha,
        "library_meta_sha256": meta_sha,
        "blobs": blob_entries,
        "counts": {
            "assets": assets,
            "versions": versions,
            "file_refs": file_refs,
            "blobs": refs.len(),
            "blob_bytes": blob_bytes,
        },
        "excludes": ["backups", "core.lock", "derived", "tmp"],
    });
    let bytes = shiori_core::storage::canonical_json::canonical_json_bytes(&manifest).unwrap();
    fs::write(backup_path.join("backup.json"), &bytes).unwrap();
    shiori_core::process::auth::sha256_hex(&bytes)
}

pub(crate) fn restart_with_test_faults(ws: &mut Workspace) {
    let clock = ws.clock.clone();
    let (proc, admin) = start_core(
        &ws.library,
        &ws.runtime,
        &ws._log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", clock.as_str()),
        ],
    );
    ws.proc = Some(proc);
    ws.admin = admin;
}

pub(crate) fn staging_entries(parent: &Path, prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(parent)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix) && name.ends_with(".tmp"))
        .collect();
    names.sort();
    names
}

pub(crate) fn marker_entries(parent: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(parent)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".shiori-") && name.ends_with(".stage"))
        .collect();
    names.sort();
    names
}

pub(crate) fn pending_publication_count(library: &Path) -> i64 {
    db_count(
        &open_db(library),
        "SELECT COUNT(*) FROM settings WHERE key LIKE 'backup_pending_publication:%'",
    )
}

pub(crate) fn start_core(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(&str, &str)],
) -> (CoreServer, ApiClient) {
    CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        envs,
    )
}

pub(crate) fn start_core_clock(
    library: &Path,
    runtime: &Path,
    log: &Path,
    clock: &str,
) -> (CoreServer, ApiClient) {
    start_core(
        library,
        runtime,
        log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", clock),
        ],
    )
}

pub(crate) fn spawn_core(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(&str, &str)],
) -> CoreServer {
    CoreServer::spawn(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        envs,
    )
}

pub(crate) const RESTORE_QUEUED_JOB: &str = "00000000-0000-7000-8000-000000000101";
pub(crate) const RESTORE_RUNNING_JOB: &str = "00000000-0000-7000-8000-000000000102";
pub(crate) const RESTORE_QUEUED_DELIVERY: &str = "00000000-0000-7000-8000-000000000201";
pub(crate) const RESTORE_RUNNING_DELIVERY: &str = "00000000-0000-7000-8000-000000000202";
pub(crate) const RESTORE_NOW: &str = "2026-12-19T10:00:00Z";

pub(crate) struct RestoreAssertions<'a> {
    pub(crate) target: &'a Path,
    pub(crate) library_id: &'a str,
    pub(crate) info: &'a BackupInfo,
    pub(crate) result: &'a RestoreResult,
    pub(crate) provider_id: &'a str,
    pub(crate) pending_approval_id: &'a str,
    pub(crate) approved_approval_id: &'a str,
}

pub(crate) fn assert_restored_catalog_cleared(ctx: &RestoreAssertions) {
    {
        let target = ctx.target;
        let library_id = ctx.library_id;
        let info = ctx.info;
        let result = ctx.result;
        let provider_id = ctx.provider_id;
        let db = Connection::open(target.join("catalog.db")).expect("open restored catalog");
        assert_eq!(
            db_count(
                &db,
                "SELECT COUNT(*) FROM sessions WHERE revoked_at IS NULL"
            ),
            0
        );
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM idempotency"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM search_documents"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM derived_outputs"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_units"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_results"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_vectors"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM upload_sessions"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM upload_files"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM import_drafts"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM draft_previews"), 0);
        assert_eq!(
            db_count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL"
            ),
            0
        );
        for job_id in [RESTORE_QUEUED_JOB, RESTORE_RUNNING_JOB] {
            let (status, error_json): (String, String) = db
                .query_row(
                    "SELECT status, error_json FROM jobs WHERE job_id = ?1",
                    params![job_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(status, "failed");
            let error: Value = serde_json::from_str(&error_json).unwrap();
            assert_eq!(error["code"], json!("job_failed"));
            assert_eq!(
                error["message"],
                json!("job interrupted by library restore")
            );
            assert_eq!(error["details"]["job_id"], json!(job_id));
            assert_eq!(error["details"]["reason"], json!("library_restored"));
            let pending_items: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status = 'pending'",
                    params![job_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(pending_items, 0);
        }
        for delivery_id in [RESTORE_QUEUED_DELIVERY, RESTORE_RUNNING_DELIVERY] {
            let (status, error_json): (String, String) = db
                .query_row(
                    "SELECT status, error_json FROM export_deliveries WHERE delivery_id = ?1",
                    params![delivery_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(status, "failed");
            let error: Value = serde_json::from_str(&error_json).unwrap();
            assert_eq!(error["details"]["reason"], json!("library_restored"));
        }
        for approval_id in [ctx.pending_approval_id, ctx.approved_approval_id] {
            let (status, reason): (String, Option<String>) = db
                .query_row(
                    "SELECT status, revoked_reason FROM approvals WHERE approval_id = ?1",
                    params![approval_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(status, "revoked");
            assert_eq!(reason.as_deref(), Some("library_restored"));
        }
        // Preserved configuration and ledgers.
        assert_eq!(
            db_count(
                &db,
                "SELECT COUNT(*) FROM analysis_providers WHERE provider_id = 'restore-provider'"
            ),
            1
        );
        let budget: i64 = db
            .query_row(
                "SELECT daily_budget_cents FROM analysis_settings WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(budget, 100);
        let policy_provider: Option<String> = db
            .query_row(
                "SELECT provider_id FROM analysis_policies WHERE task_kind = 'semantic_analysis'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(policy_provider.as_deref(), Some(provider_id));
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_usage"), 1);
        assert_eq!(
            db_count(&db, "SELECT COUNT(*) FROM analysis_outbound_log"),
            1
        );
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM collections"), 1);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM collection_members"), 1);
        let field_mode: String = db
            .query_row(
                "SELECT mode FROM field_policies WHERE field = 'notes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(field_mode, "restricted");
        let term: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM controlled_terms WHERE canonical = '恢复词'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(term, 1);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM import_roots"), 1);
        assert!(db_count(&db, "SELECT COUNT(*) FROM approvals") >= 2);

        let audit = db
            .query_row(
                "SELECT resource, detail_json FROM audit_events
                 WHERE command = 'admin.backup.restore' ORDER BY seq DESC LIMIT 1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .unwrap();
        assert_eq!(audit.0, format!("library:{library_id}"));
        let detail: Value = serde_json::from_str(&audit.1).unwrap();
        assert_eq!(detail["backup_id"], json!(info.backup_id));
        assert_eq!(detail["snapshot_sha256"], json!(info.snapshot_sha256));
        assert_eq!(detail["blobs_verified"], json!(info.blob_count));
        assert_eq!(detail["sessions_revoked"], json!(result.sessions_revoked));
        assert_eq!(detail["derived_cleared"], json!(true));
        assert_eq!(detail["rebuild_required"], json!(true));
        assert_eq!(detail["previous_schema_version"], json!(23));
        assert_eq!(detail["library_schema_version"], json!(23));
        let (last_type, last_data): (String, String) = db
            .query_row(
                "SELECT event_type, data_json FROM events ORDER BY seq DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(last_type, "library.restored");
        let data: Value = serde_json::from_str(&last_data).unwrap();
        assert_eq!(data["library_id"], json!(library_id));
        assert_eq!(data["backup_id"], json!(info.backup_id));
        assert_eq!(data["snapshot_sha256"], json!(info.snapshot_sha256));
        let dirs_ok = ["derived", "tmp", "backups"].iter().all(|name| {
            let path = target.join(name);
            path.is_dir()
                && fs::read_dir(&path)
                    .map(|mut entries| entries.next().is_none())
                    .unwrap_or(false)
        });
        assert!(dirs_ok, "derived/tmp/backups must be empty dirs");
        let meta: Value =
            serde_json::from_slice(&fs::read(target.join("library.json")).unwrap()).unwrap();
        assert_eq!(meta["schema_version"], json!(23));
        assert_eq!(meta["library_id"], json!(library_id));
    }
}

pub(crate) fn wait_restored_rebuild(target: &Path, version_a: &str, log2: &Path) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let db = open_db(target);
        let pending = db_count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        );
        let reconcile: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
                [],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let search_docs = db_count(&db, "SELECT COUNT(*) FROM search_documents");
        let previews: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = ?1
                 AND output_kind = 'preview' AND content_sha256 != ''",
                params![version_a],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let stats: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = ?1
                 AND output_kind = 'version_stats' AND manifest_json IS NOT NULL",
                params![version_a],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if pending == 0 && reconcile == "false" && search_docs >= 2 && previews > 0 && stats > 0 {
            break;
        }
        if Instant::now() >= deadline {
            panic!(
                "rebuild timeout pending={pending} reconcile={reconcile} search_docs={search_docs} previews={previews} stats={stats}; log={}",
                fs::read_to_string(log2).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
