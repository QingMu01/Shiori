use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

struct CoreProc {
    child: Child,
    runtime: PathBuf,
    log: PathBuf,
    finished: bool,
}

impl CoreProc {
    fn spawn_env(library: &Path, runtime: &Path, log: &Path, envs: &[(&str, &str)]) -> Self {
        let file = File::create(log).expect("create core log");
        let err_file = file.try_clone().expect("clone log file");
        let mut command = Command::new(core_bin());
        command
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file));
        for (key, value) in envs {
            command.env(key, value);
        }
        let child = command.spawn().expect("spawn shiori-core");
        Self {
            child,
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        }
    }

    fn start_env(
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
        let mut proc = Self::spawn_env(library, runtime, log, envs);
        let client = proc.wait_ready();
        (proc, client)
    }

    fn start_clock(library: &Path, runtime: &Path, log: &Path, clock: &str) -> (Self, ApiClient) {
        Self::start_env(
            library,
            runtime,
            log,
            &[
                ("SHIORI_ALLOW_TEST_FAULTS", "1"),
                ("SHIORI_TEST_CLOCK_RFC3339", clock),
            ],
        )
    }

    fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&self.runtime)
                && client.admin_server_info().is_ok()
            {
                return client;
            }
            if Instant::now() >= deadline {
                panic!(
                    "core did not become ready; log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        if self.wait_exit(Duration::from_secs(8)).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
        }
    }
}

impl Drop for CoreProc {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "condition not reached in time");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

fn db_count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0))
        .unwrap_or_else(|error| panic!("count query failed ({sql}): {error}"))
}

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    _log: PathBuf,
    samples_root: PathBuf,
    proc: Option<CoreProc>,
    admin: ApiClient,
    clock: String,
}

impl Workspace {
    fn start() -> Self {
        Self::start_env(&[])
    }

    fn start_env(extra_envs: &[(&str, &str)]) -> Self {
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
        let (proc, admin) = CoreProc::start_env(&library, &runtime, &log, &envs);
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

    fn tmp_path(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }

    fn add_import_root(&mut self) -> String {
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

    fn import_items(&mut self, items: Vec<ImportManifestItem>) -> Vec<ImportCommitItemResult> {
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

    fn import_sample(&mut self, code: SampleCode) -> (String, String) {
        let items = self.import_items(vec![samples::sample_manifest_item(code)]);
        let item = items.into_iter().next().expect("item");
        (
            item.asset_id.expect("asset id"),
            item.version_id.expect("version id"),
        )
    }

    fn wait_job(&mut self, job_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.to_string(),
                })
                .expect("jobs.get");
            if job.status.is_terminal() {
                return job;
            }
            assert!(Instant::now() < deadline, "job timeout: {job:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn get_asset(&mut self, asset_id: &str) -> AssetView {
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

    fn wait_derived_ready(&self, version_ids: &[String]) {
        wait_until(Duration::from_secs(10), || {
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

    fn backup(&mut self, destination: &Path, key: Option<&str>) -> BackupInfo {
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
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }
}

fn copy_dir_recursive(source: &Path, destination: &Path) {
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

fn rehash_manifest(backup_dir: &Path, mutate: impl FnOnce(&mut Value)) {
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

#[test]
fn backup_create_verify_manifest_and_path_guards() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    let (_asset_d, version_d) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&[version_a, version_d]);
    let events_before = ws.admin.server_info().expect("info").event_seq;

    let destination = ws.tmp_path("backup-out").join("first");
    let info = ws.backup(&destination, None);
    assert!(uuid::Uuid::parse_str(&info.backup_id).is_ok());
    assert_eq!(info.library_id, ws.admin.server_info().unwrap().library_id);
    assert_eq!(info.library_schema_version, 23);
    let canonical_parent = fs::canonicalize(destination.parent().unwrap()).unwrap();
    assert_eq!(
        PathBuf::from(&info.path),
        canonical_parent.join(destination.file_name().unwrap())
    );
    assert_eq!(info.blob_count, 2);
    assert!(info.blob_bytes > 0);

    let backup_path = PathBuf::from(&info.path);
    let mut top_level: Vec<String> = fs::read_dir(&backup_path)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    top_level.sort();
    assert_eq!(
        top_level,
        vec!["backup.json", "blobs", "catalog.db", "library.json"]
    );

    let manifest_bytes = fs::read(backup_path.join("backup.json")).unwrap();
    let manifest_value: Value = serde_json::from_slice(&manifest_bytes).unwrap();
    assert_eq!(
        shiori_core::storage::canonical_json::canonical_json_bytes(&manifest_value).unwrap(),
        manifest_bytes
    );
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&manifest_bytes),
        info.snapshot_sha256
    );
    assert_eq!(manifest_value["schema"], json!("shiori-backup-manifest-v1"));
    assert_eq!(manifest_value["backup_id"], json!(info.backup_id));
    assert_eq!(
        manifest_value["catalog_sha256"],
        json!(shiori_core::process::auth::sha256_hex(
            fs::read(backup_path.join("catalog.db")).unwrap()
        ))
    );
    assert_eq!(
        manifest_value["library_meta_sha256"],
        json!(shiori_core::process::auth::sha256_hex(
            fs::read(backup_path.join("library.json")).unwrap()
        ))
    );
    assert_eq!(
        manifest_value["excludes"],
        json!(["backups", "core.lock", "derived", "tmp"])
    );
    let blobs = manifest_value["blobs"].as_array().unwrap();
    assert_eq!(blobs.len(), 2);
    assert_eq!(manifest_value["counts"]["assets"], json!(2));
    assert_eq!(manifest_value["counts"]["versions"], json!(2));
    assert_eq!(manifest_value["counts"]["file_refs"], json!(2));
    assert_eq!(manifest_value["counts"]["blobs"], json!(2));
    let blob_sha = blobs[0]["sha256"].as_str().unwrap().to_string();
    assert!(
        backup_path
            .join("blobs")
            .join(&blob_sha[..2])
            .join(&blob_sha[2..4])
            .join(&blob_sha)
            .is_file()
    );

    let audit_before = db_count(&open_db(&ws.library), "SELECT COUNT(*) FROM audit_events");
    let verify_params = BackupVerifyParams {
        path: info.path.clone(),
    };
    let verified = ws
        .admin
        .admin_backup_verify(&verify_params)
        .expect("verify");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.backup_id.as_deref(), Some(info.backup_id.as_str()));
    assert_eq!(verified.blob_count, Some(2));
    assert_eq!(
        verified.snapshot_sha256.as_deref(),
        Some(info.snapshot_sha256.as_str())
    );
    assert!(verified.issues.is_empty());
    assert_eq!(
        db_count(&open_db(&ws.library), "SELECT COUNT(*) FROM audit_events"),
        audit_before,
        "verify must be read-only"
    );
    let events_after = ws.admin.server_info().expect("info").event_seq;
    assert_eq!(events_before, events_after, "backup must not write events");

    // Audit record for create.
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(50),
            asset_id: None,
            session_id: None,
            command: Some("admin.backup.create".to_string()),
            result: None,
        })
        .expect("audit read");
    assert_eq!(audit.events.len(), 1);
    assert_eq!(
        audit.events[0].resource.as_deref(),
        Some(format!("backup:{}", info.backup_id).as_str())
    );
    assert_eq!(audit.events[0].detail["blob_count"], json!(2));

    // Path and destination guards.
    let relative = expect_api_error(ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: "relative/backup".to_string(),
        },
        None,
    ));
    assert_eq!(relative.code, ErrorCode::InvalidRequest);
    assert_eq!(relative.details["field"], json!("destination"));
    assert_eq!(relative.details["reason"], json!("path_not_allowed"));

    let inside_library = ws.library.join("inside-backup");
    let overlap = expect_api_error(ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: inside_library.to_string_lossy().into_owned(),
        },
        None,
    ));
    assert_eq!(overlap.code, ErrorCode::InvalidRequest);
    assert_eq!(overlap.details["reason"], json!("path_not_allowed"));

    let existing = expect_api_error(ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: info.path.clone(),
        },
        None,
    ));
    assert_eq!(existing.code, ErrorCode::Conflict);
    assert_eq!(
        existing.details["reason"],
        json!("backup_destination_exists")
    );

    let missing_parent = ws.tmp_path("no-such-parent").join("backup");
    let missing = expect_api_error(ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: missing_parent.to_string_lossy().into_owned(),
        },
        None,
    ));
    assert_eq!(missing.details["reason"], json!("parent_not_found"));

    // Idempotency replay works even after the destination disappears.
    let keyed_dest = ws.tmp_path("backup-out").join("keyed");
    let first = ws.backup(&keyed_dest, Some("backup-key-1"));
    let moved = ws.tmp_path("backup-out").join("keyed-moved");
    fs::rename(&keyed_dest, &moved).unwrap();
    let replayed = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: keyed_dest.to_string_lossy().into_owned(),
            },
            Some("backup-key-1"),
        )
        .expect("replay backup");
    assert_eq!(replayed, first);
    let conflict = expect_api_error(
        ws.admin.admin_backup_create(
            &BackupCreateParams {
                destination: ws
                    .tmp_path("backup-out")
                    .join("another")
                    .to_string_lossy()
                    .into_owned(),
            },
            Some("backup-key-1"),
        ),
    );
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    let _ = asset_a;
}

#[test]
fn backup_verify_detects_corruption() {
    let mut ws = Workspace::start();
    let (_asset, version) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(&[version]);
    let source = ws.tmp_path("backup-out").join("source");
    let info = ws.backup(&source, None);
    let backup_path = PathBuf::from(&info.path);
    let verify = |admin: &mut ApiClient, path: &Path| {
        admin
            .admin_backup_verify(&BackupVerifyParams {
                path: path.to_string_lossy().into_owned(),
            })
            .expect("verify")
    };
    let assert_issue = |result: &BackupVerifyResult, code: &str| {
        assert!(!result.valid, "{result:?}");
        assert!(
            result.issues.iter().any(|issue| issue.code == code),
            "missing issue {code}: {result:?}"
        );
    };

    // Missing path and non-directory path are API errors.
    let missing = expect_api_error(ws.admin.admin_backup_verify(&BackupVerifyParams {
        path: ws.tmp_path("does-not-exist").to_string_lossy().into_owned(),
    }));
    assert_eq!(missing.code, ErrorCode::NotFound);
    let file_path = ws.tmp_path("plain-file");
    fs::write(&file_path, b"x").unwrap();
    let not_dir = expect_api_error(ws.admin.admin_backup_verify(&BackupVerifyParams {
        path: file_path.to_string_lossy().into_owned(),
    }));
    assert_eq!(not_dir.code, ErrorCode::InvalidRequest);
    assert_eq!(not_dir.details["reason"], json!("not_directory"));

    // Non-canonical manifest.
    let copy = ws.tmp_path("corrupt").join("noncanonical");
    copy_dir_recursive(&backup_path, &copy);
    let mut bytes = fs::read(copy.join("backup.json")).unwrap();
    bytes.push(b'\n');
    fs::write(copy.join("backup.json"), bytes).unwrap();
    assert_issue(&verify(&mut ws.admin, &copy), "manifest_not_canonical");
    let restore_error = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: copy.to_string_lossy().into_owned(),
            target_path: ws.tmp_path("restore-fail-1").to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("backup_path"));
    assert_eq!(restore_error.details["reason"], json!("backup_invalid"));
    assert!(!ws.tmp_path("restore-fail-1").exists());

    // Missing blob.
    let copy = ws.tmp_path("corrupt").join("missing-blob");
    copy_dir_recursive(&backup_path, &copy);
    let manifest: Value =
        serde_json::from_slice(&fs::read(copy.join("backup.json")).unwrap()).unwrap();
    let sha = manifest["blobs"][0]["sha256"].as_str().unwrap().to_string();
    fs::remove_file(
        copy.join("blobs")
            .join(&sha[..2])
            .join(&sha[2..4])
            .join(&sha),
    )
    .unwrap();
    assert_issue(&verify(&mut ws.admin, &copy), "blob_missing");

    // Extra blob file.
    let copy = ws.tmp_path("corrupt").join("extra-blob");
    copy_dir_recursive(&backup_path, &copy);
    let extra = "ff".repeat(32);
    let extra_path = copy
        .join("blobs")
        .join(&extra[..2])
        .join(&extra[2..4])
        .join(&extra);
    fs::create_dir_all(extra_path.parent().unwrap()).unwrap();
    fs::write(&extra_path, b"extra").unwrap();
    assert_issue(&verify(&mut ws.admin, &copy), "blob_list_mismatch");

    // Blob content mismatch.
    let copy = ws.tmp_path("corrupt").join("bad-blob");
    copy_dir_recursive(&backup_path, &copy);
    let blob_path = copy
        .join("blobs")
        .join(&sha[..2])
        .join(&sha[2..4])
        .join(&sha);
    let len = fs::metadata(&blob_path).unwrap().len() as usize;
    let mut corrupted = fs::read(&blob_path).unwrap();
    corrupted[0] ^= 0xff;
    assert_eq!(corrupted.len(), len);
    fs::write(&blob_path, corrupted).unwrap();
    assert_issue(&verify(&mut ws.admin, &copy), "blob_sha256_mismatch");

    // Catalog mismatch.
    let copy = ws.tmp_path("corrupt").join("bad-catalog");
    copy_dir_recursive(&backup_path, &copy);
    let mut catalog_bytes = fs::read(copy.join("catalog.db")).unwrap();
    catalog_bytes.push(0);
    fs::write(copy.join("catalog.db"), catalog_bytes).unwrap();
    let result = verify(&mut ws.admin, &copy);
    assert_issue(&result, "catalog_sha256_mismatch");

    // Count mismatch.
    let copy = ws.tmp_path("corrupt").join("bad-count");
    copy_dir_recursive(&backup_path, &copy);
    rehash_manifest(&copy, |value| {
        value["counts"]["assets"] = json!(999);
    });
    assert_issue(&verify(&mut ws.admin, &copy), "count_mismatch");

    // library.json mismatch.
    let copy = ws.tmp_path("corrupt").join("bad-meta");
    copy_dir_recursive(&backup_path, &copy);
    let mut meta: Value =
        serde_json::from_slice(&fs::read(copy.join("library.json")).unwrap()).unwrap();
    meta["schema_version"] = json!(13);
    fs::write(
        copy.join("library.json"),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();
    let meta_sha =
        shiori_core::process::auth::sha256_hex(fs::read(copy.join("library.json")).unwrap());
    rehash_manifest(&copy, |value| {
        value["library_meta_sha256"] = json!(meta_sha);
    });
    let result = verify(&mut ws.admin, &copy);
    assert_issue(&result, "library_meta_mismatch");

    // Schema newer than supported.
    let copy = ws.tmp_path("corrupt").join("future-schema");
    copy_dir_recursive(&backup_path, &copy);
    let mut meta: Value =
        serde_json::from_slice(&fs::read(copy.join("library.json")).unwrap()).unwrap();
    meta["schema_version"] = json!(99);
    fs::write(
        copy.join("library.json"),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();
    let meta_sha =
        shiori_core::process::auth::sha256_hex(fs::read(copy.join("library.json")).unwrap());
    rehash_manifest(&copy, |value| {
        value["library_schema_version"] = json!(99);
        value["library_meta_sha256"] = json!(meta_sha);
    });
    let result = verify(&mut ws.admin, &copy);
    assert_issue(&result, "schema_newer_than_supported");
    let restore_future = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: copy.to_string_lossy().into_owned(),
                target_path: ws
                    .tmp_path("restore-fail-future")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ),
    );
    assert_eq!(restore_future.code, ErrorCode::InvalidRequest);
    assert_eq!(
        restore_future.details["reason"],
        json!("backup_schema_too_new")
    );
}

#[test]
fn backup_protects_snapshot_blobs_from_purge_and_gc() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_BACKUP_DELAY_MS", "1200")]);
    let (asset_id, version_id) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(&[version_id]);
    let asset = ws.get_asset(&asset_id);
    let blob_sha = asset.version.file_refs[0].blob_sha256.clone();
    let blob_path = ws
        .library
        .join("blobs")
        .join(&blob_sha[..2])
        .join(&blob_sha[2..4])
        .join(&blob_sha);
    assert!(blob_path.is_file());

    let destination = ws.tmp_path("backup-out").join("concurrent");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    let runtime = ws.runtime.clone();
    let destination_string = destination.to_string_lossy().into_owned();
    let parent = destination.parent().unwrap().to_path_buf();
    let backup_thread = std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime).expect("connect admin");
        client
            .admin_backup_create(
                &BackupCreateParams {
                    destination: destination_string,
                },
                None,
            )
            .expect("backup create")
    });

    // Wait until the snapshot exists in the staging directory (protection is
    // installed during snapshot creation, before the artificial copy delay).
    wait_until(Duration::from_secs(5), || {
        let Ok(entries) = fs::read_dir(&parent) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(".shiori-backup-")
                && name.ends_with(".tmp")
                && entry.path().join("catalog.db").is_file()
        })
    });
    std::thread::sleep(Duration::from_millis(150));

    let purge = ws
        .admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge during backup");
    assert_eq!(purge.status, BatchStatus::Succeeded);
    assert!(
        blob_path.is_file(),
        "purge GC must not delete a blob protected by an in-flight backup"
    );

    let info = backup_thread.join().expect("backup thread");
    assert_eq!(info.blob_count, 1);
    assert_eq!(info.blob_bytes, fs::metadata(&blob_path).unwrap().len());
    let backup_blob = PathBuf::from(&info.path)
        .join("blobs")
        .join(&blob_sha[..2])
        .join(&blob_sha[2..4])
        .join(&blob_sha);
    assert!(backup_blob.is_file());
    assert!(
        blob_path.is_file(),
        "protection releases only after backup finishes"
    );

    let gc = ws
        .admin
        .admin_maintenance_gc(&GcParams::default(), None)
        .expect("gc after backup");
    assert!(
        gc.removed_blob_hashes.contains(&blob_sha),
        "unreferenced blob should be collected after protection ends: {gc:?}"
    );
    assert!(!blob_path.exists());
    {
        let db = open_db(&ws.library);
        let rows: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM blobs WHERE sha256 = ?1",
                [&blob_sha],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0);
    }
    assert!(backup_blob.is_file());
}

#[test]
fn backup_restore_roundtrip_clears_runtime_and_rebuilds() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    let (asset_d, version_d) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&[version_a.clone(), version_d.clone()]);

    // Metadata revision 2, collection membership (revision 3).
    let updated = ws
        .admin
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
                        title: Some("恢复标题".to_string()),
                        notes: Some("历史备注".to_string()),
                        tags_add: Some(vec!["恢复标签".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update metadata");
    assert_eq!(updated.success_count, 1, "{updated:?}");
    let collection = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "恢复集合".to_string(),
                    description: Some("保留集合".to_string()),
                }],
            },
            None,
        )
        .expect("create collection");
    let collection_id = collection.operations[0]
        .collection_id
        .clone()
        .expect("collection id");
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![asset_a.clone()],
                }],
            },
            None,
        )
        .expect("add member");
    let baseline = ws.get_asset(&asset_a);

    // Export target directory and session.
    let export_dir = ws.tmp_path("export-targets");
    fs::create_dir_all(&export_dir).unwrap();
    let library_id = ws.admin.server_info().unwrap().library_id;
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "restore-agent".to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::FullContentWrite),
            scope: Some(SessionScope {
                library_id: library_id.clone(),
            }),
            ttl_seconds: Some(86400),
            quota: None,
        })
        .expect("issue session");
    let old_session_id = issued.session.session_id.clone();
    let old_token = issued.token.clone();

    // Analysis configuration and preserved ledger rows.
    let provider_id = "restore-provider".to_string();
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: provider_id.clone(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: "http://127.0.0.1:1/analyze".to_string(),
                model: "model-a".to_string(),
                version: "v1".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis],
                cost_cents_per_call: 0,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set provider");
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            Some("seed-idempotency"),
        )
        .expect("set settings");
    ws.admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::SemanticAnalysis,
                enabled: false,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some(provider_id.clone()),
                outbound_authorized: false,
            },
            None,
        )
        .expect("set policy");
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("set field policy");
    ws.admin
        .admin_controlled_terms_set(
            &ControlledTermSetParams {
                canonical: "恢复词".to_string(),
                aliases: vec!["restore-term".to_string()],
            },
            None,
        )
        .expect("set controlled term");

    // Pending and approved approvals.
    let pending = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "admin.retention.purge".to_string(),
                params: json!({ "items": [{ "asset_id": asset_a }] }),
                target_session_id: None,
            },
            None,
        )
        .expect("request pending approval");
    let approved_request = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "admin.retention.purge".to_string(),
                params: json!({ "items": [{ "asset_id": asset_d }] }),
                target_session_id: None,
            },
            None,
        )
        .expect("request approved approval");
    let approved = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approved_request.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve");
    assert_eq!(approved.status, ApprovalStatus::Approved);

    // Runtime rows that restore must clear or complete as failed.
    let queued_job = "00000000-0000-7000-8000-000000000101";
    let running_job = "00000000-0000-7000-8000-000000000102";
    let queued_delivery = "00000000-0000-7000-8000-000000000201";
    let running_delivery = "00000000-0000-7000-8000-000000000202";
    let now_text = "2026-12-19T10:00:00Z";
    {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO jobs(job_id, kind, status, owner_kind, owner_session_id, library_visible,
                progress_completed, progress_total, result_json, error_json, attempts, payload_json,
                created_at, started_at, finished_at, updated_at)
             VALUES (?1, 'future_kind', 'queued', 'admin', NULL, 1, 0, 1, NULL, NULL, 1, '{}', ?2, NULL, NULL, ?2)",
            params![queued_job, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO jobs(job_id, kind, status, owner_kind, owner_session_id, library_visible,
                progress_completed, progress_total, result_json, error_json, attempts, payload_json,
                created_at, started_at, finished_at, updated_at)
             VALUES (?1, 'future_kind', 'running', 'admin', NULL, 1, 0, 1, NULL, NULL, 1, '{}', ?2, ?2, NULL, ?2)",
            params![running_job, now_text],
        )
        .unwrap();
        for job_id in [queued_job, running_job] {
            db.execute(
                "INSERT INTO job_items(job_id, item_index, payload_json, status, updated_at)
                 VALUES (?1, 0, '{}', 'pending', ?2)",
                params![job_id, now_text],
            )
            .unwrap();
        }
        for (delivery_id, job_id, status, started_at, target_name) in [
            (queued_delivery, queued_job, "queued", None, "rel-queued"),
            (
                running_delivery,
                running_job,
                "running",
                Some(now_text),
                "rel-running",
            ),
        ] {
            let target_path = export_dir.join(target_name).to_string_lossy().into_owned();
            db.execute(
                "INSERT INTO export_deliveries(delivery_id, job_id, owner_kind, owner_session_id,
                    library_visible, root_id, target_relative_path, target_path, status,
                    manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                    processor_id, processor_version, item_count, output_count, total_bytes,
                    created_at, started_at, delivered_at, failed_at, error_json)
                 VALUES (?1, ?2, 'admin', NULL, 1, '', ?3, ?3, ?4, NULL, NULL, NULL, NULL,
                    'shiori-export-frames', '1', 1, 0, 0, ?5, ?6, NULL, NULL, NULL)",
                params![
                    delivery_id,
                    job_id,
                    target_path,
                    status,
                    now_text,
                    started_at
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO export_delivery_items(delivery_id, item_index, asset_id, version_id,
                    bind_current, selection_json, status, output_count, output_bytes, error_json)
                 VALUES (?1, 0, ?2, ?3, 1, '{}', 'queued', 0, 0, NULL)",
                params![delivery_id, asset_a, version_a],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO analysis_units(task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json, provider_id, model,
                model_version, job_id, created_at, updated_at, started_at, finished_at)
             VALUES ('semantic_analysis', ?1, ?2, '', 'seed-digest', 'manual', 'succeeded',
                NULL, 1, NULL, ?3, 'model-a', 'v1', NULL, ?4, ?4, ?4, ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_results(task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, result_json, created_at)
             VALUES ('semantic_analysis', ?1, ?2, '', 'seed-digest', ?3, 'model-a', 'v1',
                '{\"summary\":\"seed\"}', ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_vectors(task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, dimensions, vector_json, created_at)
             VALUES ('text_embedding', ?1, ?2, '', 'seed-vector', ?3, 'model-a', 'v1', 2,
                '[1.0,0.0]', ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_usage(day, job_id, unit_id, task_kind, asset_id, version_id,
                frame_key, provider_id, model, model_version, input_digest, cost_cents, status,
                created_at, settled_at, failure_reason)
             VALUES ('2026-12-19', NULL, NULL, 'semantic_analysis', ?1, ?2, '', ?3, 'model-a',
                'v1', 'seed-digest', 0, 'succeeded', ?4, ?4, NULL)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_outbound_log(at, job_id, unit_id, task_kind, asset_id,
                version_id, frame_key, provider_id, model, model_version, input_digest, endpoint,
                http_status, outcome, error_reason, duration_ms, request_bytes, response_bytes)
             VALUES (?1, NULL, NULL, 'semantic_analysis', ?2, ?3, '', ?4, 'model-a', 'v1',
                'seed-digest', 'http://127.0.0.1:1/analyze', 200, 'success', NULL, 5, 10, 20)",
            params![now_text, asset_a, version_a, provider_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO upload_sessions(upload_id, session_id, target_placement, status,
                created_at, expires_at, expires_epoch, sealed_at, consumed_at, consumed_job_id,
                cancelled_at, created_by_json)
             VALUES ('00000000-0000-7000-8000-000000000301', ?1, '/', 'open', ?2, ?2, 1,
                NULL, NULL, NULL, NULL, '{}')",
            params![old_session_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO upload_files(upload_id, path, size_bytes, sha256, updated_at)
             VALUES ('00000000-0000-7000-8000-000000000301', 'a.png', 1, NULL, ?1)",
            params![now_text],
        )
        .unwrap();
        let import_root_id: String = db
            .query_row("SELECT root_id FROM import_roots LIMIT 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        db.execute(
            "INSERT INTO import_drafts(draft_id, owner_kind, owner_session_id, principal_kind,
                principal_id, adapter, root_id, plan_json, created_at, expires_at, expires_epoch,
                status, committed_job_id, committed_at, source_kind, upload_id)
             VALUES ('00000000-0000-7000-8000-000000000401', 'admin', NULL, 'human',
                'local-admin', NULL, ?1, '{}', ?2, ?2, 1, 'open', NULL, NULL, 'root', NULL)",
            params![import_root_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO draft_previews(preview_id, draft_id, item_index, manifest_json,
                relative_path, content_sha256, generated_at)
             VALUES ('dpv_00000000000000000000000000000001',
                '00000000-0000-7000-8000-000000000401', 0, '{}',
                'derived/previews/dpv_00000000000000000000000000000001.png', 'sha', ?1)",
            params![now_text],
        )
        .unwrap();
    }

    let destination = ws.tmp_path("backup-out").join("roundtrip");
    let info = ws.backup(&destination, None);
    let audit_before_backup: i64 = {
        let db = open_db(&ws.library);
        db_count(&db, "SELECT COUNT(*) FROM audit_events")
    };

    let target = ws.tmp_path("restored-library");
    let target_str = target.to_string_lossy().into_owned();
    let restore_params = BackupRestoreParams {
        backup_path: info.path.clone(),
        target_path: target_str.clone(),
        expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
    };
    let result = ws
        .admin
        .admin_backup_restore(&restore_params, Some("restore-key-1"))
        .expect("restore");
    assert_eq!(result.library_id, library_id);
    assert_eq!(result.library_schema_version, 23);
    assert_eq!(result.backup_id, info.backup_id);
    assert_eq!(result.snapshot_sha256, info.snapshot_sha256);
    assert_eq!(result.blobs_verified, info.blob_count);
    assert!(result.sessions_revoked >= 1);
    assert!(result.derived_cleared);
    assert!(result.rebuild_required);
    assert!(result.requires_session_reissue);
    assert_eq!(
        PathBuf::from(&result.library_path),
        fs::canonicalize(target.parent().unwrap())
            .unwrap()
            .join(target.file_name().unwrap())
    );

    // Idempotent replay and mismatched expected hash.
    let replay = ws
        .admin
        .admin_backup_restore(&restore_params, Some("restore-key-1"))
        .expect("replay restore");
    assert_eq!(replay, result);
    let reused = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: info.path.clone(),
            target_path: ws.tmp_path("another-target").to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        Some("restore-key-1"),
    ));
    assert_eq!(reused.code, ErrorCode::Conflict);
    assert_eq!(
        reused.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    let mismatch = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: ws
                    .tmp_path("mismatch-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: Some("0".repeat(64)),
            },
            None,
        ),
    );
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert_eq!(mismatch.details["field"], json!("expected_snapshot_sha256"));
    assert_eq!(
        mismatch.details["reason"],
        json!("snapshot_sha256_mismatch")
    );
    let target_exists = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: info.path.clone(),
            target_path: target_str.clone(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(target_exists.code, ErrorCode::Conflict);
    assert_eq!(target_exists.details["reason"], json!("target_exists"));
    let overlap_target = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: ws
                    .library
                    .join("restore-inside")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ),
    );
    assert_eq!(overlap_target.details["reason"], json!("path_not_allowed"));
    let relative_target = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: info.path.clone(),
            target_path: "relative/target".to_string(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(relative_target.details["reason"], json!("invalid_path"));
    #[cfg(unix)]
    {
        let link_parent = ws.tmp_path("symlink-parent");
        std::os::unix::fs::symlink(ws.tmp_path("real-parent"), &link_parent).unwrap();
        fs::create_dir_all(ws.tmp_path("real-parent")).unwrap();
        let symlink_target = link_parent.join("child");
        let symlink_error = expect_api_error(ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: symlink_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ));
        assert_eq!(
            symlink_error.details["reason"],
            json!("symlink_not_allowed")
        );
    }

    // Inspect the restored library before starting a new Core.
    {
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
        for job_id in [queued_job, running_job] {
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
        for delivery_id in [queued_delivery, running_delivery] {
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
        for approval_id in [&pending.approval_id, &approved_request.approval_id] {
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
        assert_eq!(policy_provider.as_deref(), Some(provider_id.as_str()));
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
        let _ = audit_before_backup;
    }

    // Start a new Core on the restored library and verify rebuild/reissue.
    let runtime2 = ws.tmp_path("runtime-restored");
    let log2 = ws.tmp_path("core-restored.log");
    let (proc2, mut admin2) = CoreProc::start_clock(&target, &runtime2, &log2, &ws.clock);
    let info2 = admin2.server_info().expect("restored server info");
    assert_eq!(info2.library_id, library_id);
    assert_eq!(info2.library_schema_version, 23);
    let events = admin2
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("events");
    assert_eq!(
        events.events.last().map(|event| event.event_type.as_str()),
        Some("library.restored")
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let db = open_db(&target);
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
                fs::read_to_string(&log2).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let old_data = ApiClient::connect_data(&runtime2, old_token).expect("connect old token");
    let mut old_data = old_data;
    let old_error = expect_api_error(old_data.session_info());
    assert_eq!(old_error.code, ErrorCode::Unauthenticated);
    assert_eq!(old_error.details["reason"], json!("session_revoked"));

    let new_issue = admin2
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "restored-agent".to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue on restored");
    let mut data2 = ApiClient::connect_data(&runtime2, new_issue.token).expect("connect new");
    let search = data2
        .assets_search(&SearchParams {
            query: Some("恢复标题".to_string()),
            ..SearchParams::default()
        })
        .expect("search restored");
    assert!(
        search.items.iter().any(|card| card.asset_id == asset_a),
        "restored search should find rebuilt index: {search:?}"
    );

    let restored_asset = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get restored asset")
        .items
        .into_iter()
        .next()
        .unwrap()
        .asset
        .expect("asset");
    assert_eq!(
        restored_asset.current_version_id,
        baseline.current_version_id
    );
    assert_eq!(restored_asset.metadata_revision, baseline.metadata_revision);
    assert_eq!(restored_asset.metadata.fields, baseline.metadata.fields);
    assert_eq!(
        restored_asset.metadata.history.len(),
        baseline.metadata.history.len()
    );
    assert_eq!(restored_asset.version.frame_map, baseline.version.frame_map);
    assert_eq!(restored_asset.version.sequences, baseline.version.sequences);
    assert_eq!(restored_asset.version.file_refs, baseline.version.file_refs);

    let preview_manifest = admin2
        .previews_get(&PreviewsGetParams {
            asset_id: asset_a.clone(),
            version_id: None,
            kind: PreviewKind::SlotOverlay,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview after restore");
    let preview_read = admin2
        .previews_read(&PreviewReadParams {
            preview_id: preview_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read preview after restore");
    assert_eq!(preview_read.mime, "image/png");
    assert!(preview_read.byte_length > 0);
    let _ = version_d;
    proc2.stop();
    ws.stop();
}

fn assert_restore_inconsistent(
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

#[test]
fn backup_restore_rejects_inconsistent_catalogs_and_allows_purged_blobs() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(std::slice::from_ref(&version_a));
    let source = ws.tmp_path("backup-out").join("inconsistent-source");
    let info = ws.backup(&source, None);
    let backup_path = PathBuf::from(&info.path);

    // Metadata history gap.
    let copy = ws.tmp_path("bad-restores").join("history-gap");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE assets SET metadata_revision = metadata_revision + 5 WHERE asset_id = ?1",
            params![asset_a],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_history_gap = ws.tmp_path("restore-history-gap");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_history_gap,
        "reference_integrity_failed",
    );

    // Frame rect outside source bounds.
    let copy = ws.tmp_path("bad-restores").join("frame-bounds");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        let raw: String = db
            .query_row(
                "SELECT frame_map_json FROM asset_versions WHERE version_id = ?1",
                params![version_a],
                |row| row.get(0),
            )
            .unwrap();
        let mut frame_map: Value = serde_json::from_str(&raw).unwrap();
        frame_map["frames"][0]["rect"]["width"] = json!(9999);
        db.execute(
            "UPDATE asset_versions SET frame_map_json = ?1 WHERE version_id = ?2",
            params![serde_json::to_string(&frame_map).unwrap(), version_a],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_frame_bounds = ws.tmp_path("restore-frame-bounds");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_frame_bounds,
        "reference_integrity_failed",
    );

    // Dangling relation target.
    let copy = ws.tmp_path("bad-restores").join("relation-target");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute(
            "INSERT INTO asset_relations(asset_id, kind, target_asset_id, source_json)
             VALUES (?1, 'references', '00000000-0000-7000-8000-00000000ffff', '{}')",
            params![asset_a],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_relation_target = ws.tmp_path("restore-relation-target");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_relation_target,
        "reference_integrity_failed",
    );

    // Approval JSON is not parseable.
    let copy = ws.tmp_path("bad-restores").join("approval-json");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute(
            "INSERT INTO approvals(approval_id, action, requester_kind, requester_session_id,
                requester_principal_id, target_session_id, params_json, payload_digest,
                preview_digest, status, created_at, expires_at, expires_epoch)
             VALUES ('00000000-0000-7000-8000-000000000501', 'admin.retention.purge', 'admin',
                NULL, 'local-admin', NULL, '{broken', ?1, ?2, 'pending',
                '2026-12-19T10:00:00Z', '2026-12-19T11:00:00Z', 1766142000)",
            params!["a".repeat(64), "b".repeat(64)],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_approval_json = ws.tmp_path("restore-approval-json");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_approval_json,
        "reference_integrity_failed",
    );

    // Delivered export without a manifest is inconsistent.
    let copy = ws.tmp_path("bad-restores").join("delivery-state");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute(
            "INSERT INTO export_deliveries(delivery_id, job_id, owner_kind, owner_session_id,
                library_visible, root_id, target_relative_path, target_path, status,
                manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                processor_id, processor_version, item_count, output_count, total_bytes,
                created_at, started_at, delivered_at, failed_at, error_json)
             VALUES ('00000000-0000-7000-8000-000000000601',
                '00000000-0000-7000-8000-000000000701', 'admin', NULL, 1, '', '/tmp/x', '/tmp/x',
                'delivered', NULL, NULL, NULL, NULL, 'shiori-export-frames', '1', 0, 0, 0,
                '2026-12-19T10:00:00Z', '2026-12-19T10:00:00Z', '2026-12-19T10:00:00Z', NULL, NULL)",
            [],
        )
        .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let target_delivery_state = ws.tmp_path("restore-delivery-state");
    assert_restore_inconsistent(
        &mut ws.admin,
        &copy,
        &target_delivery_state,
        "reference_integrity_failed",
    );

    // The current Core library remains usable.
    let _ = ws.get_asset(&asset_a);
    ws.stop();

    // Purged assets do not require their blobs in the backup.
    let mut ws = Workspace::start();
    let (purged_asset, purged_version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&[purged_version]);
    let asset = ws.get_asset(&purged_asset);
    let blob_sha = asset.version.file_refs[0].blob_sha256.clone();
    let blob_path = ws
        .library
        .join("blobs")
        .join(&blob_sha[..2])
        .join(&blob_sha[2..4])
        .join(&blob_sha);
    let purge = ws
        .admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: purged_asset.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge asset");
    assert_eq!(purge.status, BatchStatus::Succeeded);
    wait_until(Duration::from_secs(5), || !blob_path.exists());
    let destination = ws.tmp_path("backup-out").join("purged");
    let info = ws.backup(&destination, None);
    assert_eq!(info.blob_count, 0);
    assert_eq!(info.blob_bytes, 0);
    let manifest: Value =
        serde_json::from_slice(&fs::read(PathBuf::from(&info.path).join("backup.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["blobs"], json!([]));
    assert_eq!(manifest["counts"]["assets"], json!(1));
    assert_eq!(manifest["counts"]["file_refs"], json!(1));
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: info.path.clone(),
        })
        .expect("verify purged backup");
    assert!(verified.valid, "{verified:?}");
    let target = ws.tmp_path("restored-purged");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("restore purged backup");
    assert_eq!(restore.blobs_verified, 0);
    assert!(
        restore
            .warnings
            .iter()
            .any(|warning| warning.contains("purged")),
        "{restore:?}"
    );
    let db = Connection::open(target.join("catalog.db")).unwrap();
    let lifecycle: String = db
        .query_row(
            "SELECT lifecycle FROM assets WHERE asset_id = ?1",
            params![purged_asset],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(lifecycle, "purged");
}

fn downgrade_to_v13(library: &Path) {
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

fn build_backup_from_library(library: &Path, backup_path: &Path, schema_version: u32) -> String {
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

#[test]
fn backup_restore_migrates_v13_backup_and_cleans_failed_migration() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(std::slice::from_ref(&version_a));
    let library = ws.library.clone();
    let original_library_id = ws.admin.server_info().unwrap().library_id;
    ws.stop();
    downgrade_to_v13(&library);

    let v13_backup = library.parent().unwrap().join("v13-backup");
    let snapshot_sha = build_backup_from_library(&library, &v13_backup, 13);

    // Use a fresh control Core to verify and restore the old-schema backup.
    let mut control = Workspace::start();
    let verified = control
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: v13_backup.to_string_lossy().into_owned(),
        })
        .expect("verify v13");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.library_schema_version, Some(13));
    assert_eq!(
        verified.snapshot_sha256.as_deref(),
        Some(snapshot_sha.as_str())
    );

    let target = control.tmp_path("v13-restored");
    let restored = control
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: v13_backup.to_string_lossy().into_owned(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(snapshot_sha.clone()),
            },
            None,
        )
        .expect("restore v13");
    assert_eq!(restored.library_id, original_library_id);
    assert_eq!(restored.library_schema_version, 23);
    assert!(
        restored
            .warnings
            .iter()
            .any(|warning| warning.contains("migrated from v13 to v23")),
        "{restored:?}"
    );
    {
        let db = Connection::open(target.join("catalog.db")).unwrap();
        let version: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 23);
        let policy: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'approval_policy'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(policy.contains("bulk_delete_threshold"));
        let restored_asset: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM assets WHERE asset_id = ?1",
                params![asset_a],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(restored_asset, 1);
        let meta: Value =
            serde_json::from_slice(&fs::read(target.join("library.json")).unwrap()).unwrap();
        assert_eq!(meta["schema_version"], json!(23));
    }
    let runtime3 = control.tmp_path("runtime-v13");
    let log3 = control.tmp_path("core-v13.log");
    let (proc3, mut admin3) = CoreProc::start_clock(&target, &runtime3, &log3, &control.clock);
    let asset = admin3
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get migrated")
        .items
        .into_iter()
        .next()
        .unwrap()
        .asset
        .expect("asset");
    assert_eq!(asset.current_version_id, version_a);
    proc3.stop();

    // Migration failure inside restore rolls back the staged catalog and
    // leaves no target or staging directory.
    let bad_backup = control.tmp_path("v13-bad-migration");
    copy_dir_recursive(&v13_backup, &bad_backup);
    {
        let db = Connection::open(bad_backup.join("catalog.db")).unwrap();
        db.execute("CREATE TABLE output_roots(x TEXT)", []).unwrap();
    }
    rehash_manifest(&bad_backup, |_| {});
    let bad_target = control.tmp_path("v13-bad-target");
    assert_restore_inconsistent(
        &mut control.admin,
        &bad_backup,
        &bad_target,
        "migration_failed",
    );
    let _ = control
        .admin
        .server_info()
        .expect("control core remains usable");
    control.stop();
}

#[test]
fn schema_v13_to_v15_migration_failure_rolls_back_and_retry_succeeds() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version_id));
    let library = ws.library.clone();
    let runtime = ws.runtime.clone();
    let log = ws.tmp_path("migration.log");
    ws.stop();
    downgrade_to_v13(&library);
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.execute("CREATE TABLE output_roots(x TEXT)", []).unwrap();
    }
    let mut proc = CoreProc::spawn_env(&library, &runtime, &log, &[]);
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("failed migration exits");
    assert!(!status.success());
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let version: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 13, "failed migration must roll back");
        let conflicting: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='output_roots'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(conflicting, 1);
        let v14_tables: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='approvals'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(v14_tables, 0);
        db.execute("DROP TABLE output_roots", []).unwrap();
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(13));
    let backups: Vec<String> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(backups[0].starts_with("migration-v13-to-v23-"));
    drop(proc);

    // Retrying succeeds and creates a fresh pre-migration backup.
    let (proc2, mut admin) = CoreProc::start_env(&library, &runtime, &log, &[]);
    let info = admin.server_info().expect("info");
    assert_eq!(info.library_schema_version, 23);
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        for table in ["transfer_receipts", "conflict_decisions"] {
            let present: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "{table} was not recreated by migration");
        }
        let epoch: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'event_stream_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(epoch, "0");
    }
    let backups: Vec<String> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups.len(), 2);
    assert!(
        backups
            .iter()
            .all(|name| name.starts_with("migration-v13-to-v23-"))
    );
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get after retry")
        .items
        .into_iter()
        .next()
        .unwrap()
        .asset
        .expect("asset");
    assert_eq!(asset.current_version_id, version_id);
    proc2.stop();
}

#[test]
fn maintenance_rebuild_index_search_and_all_scope() {
    let mut ws = Workspace::start();
    let (asset_a, version_a) = ws.import_sample(SampleCode::A);
    let (asset_d, version_d) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&[version_a.clone(), version_d.clone()]);
    let baseline_a = ws.get_asset(&asset_a);
    let generation_before = ws.admin.server_info().expect("info").index_generation;
    let search_docs_before = db_count(
        &open_db(&ws.library),
        "SELECT COUNT(*) FROM search_documents",
    );
    let derived_before = db_count(
        &open_db(&ws.library),
        "SELECT COUNT(*) FROM derived_outputs",
    );
    let preview_files_before = fs::read_dir(ws.library.join("derived").join("previews"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("pv_"))
        .count();
    assert!(search_docs_before >= 2);
    assert!(derived_before >= 2);
    assert!(preview_files_before > 0);

    // Provider/settings and usage/outbound ledger rows must survive rebuilds.
    let provider_id = "rebuild-provider".to_string();
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: provider_id.clone(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: "http://127.0.0.1:1/analyze".to_string(),
                model: "model-b".to_string(),
                version: "v1".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis],
                cost_cents_per_call: 0,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set provider");
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(55),
                max_concurrency: Some(3),
            },
            None,
        )
        .expect("set settings");
    let now_text = "2026-12-19T10:00:00Z";
    {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO analysis_units(task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json, provider_id, model,
                model_version, job_id, created_at, updated_at, started_at, finished_at)
             VALUES ('semantic_analysis', ?1, ?2, '', 'seed-digest', 'manual', 'succeeded',
                NULL, 1, NULL, ?3, 'model-b', 'v1', NULL, ?4, ?4, ?4, ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_results(task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, result_json, created_at)
             VALUES ('semantic_analysis', ?1, ?2, '', 'seed-digest', ?3, 'model-b', 'v1',
                '{\"summary\":\"seed\"}', ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_vectors(task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, dimensions, vector_json, created_at)
             VALUES ('text_embedding', ?1, ?2, '', 'seed-vector', ?3, 'model-b', 'v1', 2,
                '[1.0,0.0]', ?4)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_usage(day, job_id, unit_id, task_kind, asset_id, version_id,
                frame_key, provider_id, model, model_version, input_digest, cost_cents, status,
                created_at, settled_at, failure_reason)
             VALUES ('2026-12-19', NULL, NULL, 'semantic_analysis', ?1, ?2, '', ?3, 'model-b',
                'v1', 'seed-digest', 0, 'succeeded', ?4, ?4, NULL)",
            params![asset_a, version_a, provider_id, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_outbound_log(at, job_id, unit_id, task_kind, asset_id,
                version_id, frame_key, provider_id, model, model_version, input_digest, endpoint,
                http_status, outcome, error_reason, duration_ms, request_bytes, response_bytes)
             VALUES (?1, NULL, NULL, 'semantic_analysis', ?2, ?3, '', ?4, 'model-b', 'v1',
                'seed-digest', 'http://127.0.0.1:1/analyze', 200, 'success', NULL, 5, 10, 20)",
            params![now_text, asset_a, version_a, provider_id],
        )
        .unwrap();
    }

    // Conflicts while paused.
    ws.admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused_error = expect_api_error(ws.admin.admin_maintenance_rebuild_index(
        &RebuildIndexParams {
            scope: Some(RebuildIndexScope::Search),
        },
        None,
    ));
    assert_eq!(paused_error.code, ErrorCode::Conflict);
    assert_eq!(paused_error.details["reason"], json!("derived_paused"));
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM search_documents"
        ),
        search_docs_before
    );
    ws.admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    ws.admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    let index_error = expect_api_error(ws.admin.admin_maintenance_rebuild_index(
        &RebuildIndexParams {
            scope: Some(RebuildIndexScope::Search),
        },
        None,
    ));
    assert_eq!(index_error.code, ErrorCode::Conflict);
    assert_eq!(index_error.details["reason"], json!("index_paused"));
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM search_documents"
        ),
        search_docs_before
    );
    ws.admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
    let invalid_scope = expect_api_error(ws.admin.call_value(
        "admin.maintenance.rebuild_index",
        json!({ "scope": "bogus" }),
        None,
    ));
    assert_eq!(invalid_scope.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_scope.details["field"], json!("scope"));
    assert_eq!(invalid_scope.details["reason"], json!("invalid_value"));

    // scope=search preserves analysis tables and configuration.
    let search_result = ws
        .admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::Search),
            },
            None,
        )
        .expect("rebuild search");
    assert_eq!(search_result.scope, "search");
    assert!(search_result.cleared_search_documents >= search_docs_before as u64);
    assert!(search_result.cleared_derived_outputs >= derived_before as u64);
    assert!(search_result.cleared_outbox_entries > 0);
    assert!(search_result.removed_preview_files >= preview_files_before as u64);
    assert_eq!(search_result.cleared_analysis_units, 0);
    assert_eq!(search_result.cleared_analysis_results, 0);
    assert_eq!(search_result.cleared_analysis_vectors, 0);
    assert_eq!(search_result.scheduled_version_stats, 2);
    assert_eq!(search_result.scheduled_previews, 2);
    assert!(search_result.search_documents_reconcile);
    assert!(search_result.index_generation > generation_before);
    {
        let db = open_db(&ws.library);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_units"), 1);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_results"), 1);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_vectors"), 1);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_usage"), 1);
        assert_eq!(
            db_count(&db, "SELECT COUNT(*) FROM analysis_outbound_log"),
            1
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = open_db(&ws.library);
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
        let docs = db_count(&db, "SELECT COUNT(*) FROM search_documents");
        let old_preview_gone = fs::read_dir(ws.library.join("derived").join("previews"))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with("pv_"))
                    .count()
            })
            .unwrap_or(0);
        if pending == 0 && reconcile == "false" && docs >= 2 && old_preview_gone > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "rebuild search timeout");
        std::thread::sleep(Duration::from_millis(50));
    }
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            ..SearchParams::default()
        })
        .expect("search after rebuild");
    assert!(search.items.iter().any(|card| card.asset_id == asset_a));
    let after_search_asset = ws.get_asset(&asset_a);
    assert_eq!(
        after_search_asset.metadata_revision,
        baseline_a.metadata_revision
    );
    assert_eq!(
        after_search_asset.version.frame_map,
        baseline_a.version.frame_map
    );
    assert_eq!(
        after_search_asset.version.sequences,
        baseline_a.version.sequences
    );

    // Idempotent scope=all rebuild clears analysis tables but preserves config.
    let generation_before_all = ws.admin.server_info().expect("info").index_generation;
    let all_params = RebuildIndexParams {
        scope: Some(RebuildIndexScope::All),
    };
    let all_result = ws
        .admin
        .admin_maintenance_rebuild_index(&all_params, Some("rebuild-all-key"))
        .expect("rebuild all");
    assert_eq!(all_result.scope, "all");
    assert!(all_result.cleared_analysis_units >= 1);
    assert!(all_result.cleared_analysis_results >= 1);
    assert!(all_result.cleared_analysis_vectors >= 1);
    assert_eq!(all_result.scheduled_version_stats, 2);
    assert_eq!(all_result.scheduled_previews, 2);
    assert!(all_result.search_documents_reconcile);
    assert!(all_result.index_generation > generation_before_all);
    {
        let db = open_db(&ws.library);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_units"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_results"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_vectors"), 0);
        assert_eq!(db_count(&db, "SELECT COUNT(*) FROM analysis_usage"), 1);
        assert_eq!(
            db_count(&db, "SELECT COUNT(*) FROM analysis_outbound_log"),
            1
        );
        assert_eq!(
            db_count(
                &db,
                "SELECT COUNT(*) FROM analysis_providers WHERE provider_id = 'rebuild-provider'"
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
        assert_eq!(budget, 55);
    }
    let replayed = ws
        .admin
        .admin_maintenance_rebuild_index(&all_params, Some("rebuild-all-key"))
        .expect("replay rebuild");
    assert_eq!(replayed, all_result);
    let reused = expect_api_error(ws.admin.admin_maintenance_rebuild_index(
        &RebuildIndexParams {
            scope: Some(RebuildIndexScope::Search),
        },
        Some("rebuild-all-key"),
    ));
    assert_eq!(reused.code, ErrorCode::Conflict);
    assert_eq!(
        reused.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(100),
            asset_id: None,
            session_id: None,
            command: Some("admin.maintenance.rebuild_index".to_string()),
            result: None,
        })
        .expect("audit rebuild");
    assert!(audit.events.len() >= 2);
    let last_audit = audit
        .events
        .iter()
        .rev()
        .find(|event| event.resource.as_deref() == Some("maintenance:index"))
        .expect("successful rebuild audit");
    assert_eq!(last_audit.resource.as_deref(), Some("maintenance:index"));
    assert_eq!(last_audit.detail["scope"], json!("all"));
    assert_eq!(last_audit.detail["scheduled_previews"], json!(2));

    // Wait for rebuilt index/preview/stats and confirm authority unchanged.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = open_db(&ws.library);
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
        let docs = db_count(&db, "SELECT COUNT(*) FROM search_documents");
        let previews: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE output_kind='preview' AND content_sha256 != ''",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if pending == 0 && reconcile == "false" && docs >= 2 && previews >= 2 {
            break;
        }
        assert!(Instant::now() < deadline, "rebuild all timeout");
        std::thread::sleep(Duration::from_millis(50));
    }
    let search_again = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("向上爆发".to_string()),
            ..SearchParams::default()
        })
        .expect("search after all rebuild");
    assert!(
        search_again
            .items
            .iter()
            .any(|card| card.asset_id == asset_a)
    );
    assert!(
        search_again
            .items
            .iter()
            .any(|card| card.asset_id == asset_d)
    );
    let after_all = ws.get_asset(&asset_a);
    assert_eq!(after_all.metadata_revision, baseline_a.metadata_revision);
    assert_eq!(after_all.version.version_id, baseline_a.version.version_id);
    assert_eq!(after_all.version.frame_map, baseline_a.version.frame_map);
}

#[test]
fn jobs_diagnose_findings_limits_and_read_only() {
    let mut ws = Workspace::start();
    // Fresh-library migrations schedule a reconcile pass; wait for the
    // background worker to drain it before asserting the clean baseline.
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams::default())
        .expect("clean diagnose")
        .reconcile
        .search_documents_reconcile
    {
        assert!(Instant::now() < ready_deadline, "startup reconcile timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Clean state.
    let clean = ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams::default())
        .expect("clean diagnose");
    assert_eq!(clean.server.library_schema_version, 23, "{clean:?}");
    assert!(!clean.server.derived_paused);
    assert!(!clean.server.index_paused);
    assert_eq!(
        clean.registered_kinds,
        vec![
            "analysis_batch".to_string(),
            "export_assets".to_string(),
            "import_commit".to_string(),
            "media_index".to_string(),
            "save_as".to_string()
        ]
    );
    assert!(clean.queues.is_empty());
    assert_eq!(clean.outbox.pending, 0);
    assert_eq!(clean.outbox.oldest_age_seconds, 0);
    assert!(!clean.reconcile.search_documents_reconcile);
    assert!(clean.jobs.is_empty());
    assert!(!clean.jobs_truncated);
    assert!(clean.findings.is_empty());

    // Pause index consumption so outbox/reconcile findings stay observable.
    ws.admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    let now_text = "2026-12-19T10:00:00Z";
    let failed_job = "00000000-0000-7000-8000-000000000010";
    let running_job = "00000000-0000-7000-8000-000000000011";
    let queued_retry = "00000000-0000-7000-8000-000000000012";
    let queued_orphan = "00000000-0000-7000-8000-000000000013";
    {
        let db = open_db(&ws.library);
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let insert_job = |job_id: &str,
                          kind: &str,
                          status: &str,
                          created_at: &str,
                          started_at: Option<&str>,
                          finished_at: Option<&str>,
                          attempts: i64,
                          error_json: Option<&str>| {
            db.execute(
                "INSERT INTO jobs(job_id, kind, status, owner_kind, owner_session_id,
                    library_visible, progress_completed, progress_total, result_json, error_json,
                    attempts, payload_json, created_at, started_at, finished_at, updated_at)
                 VALUES (?1, ?2, ?3, 'admin', NULL, 1, 0, 1, NULL, ?4, ?5, '{}', ?6, ?7, ?8, ?6)",
                params![
                    job_id,
                    kind,
                    status,
                    error_json,
                    attempts,
                    created_at,
                    started_at,
                    finished_at
                ],
            )
            .unwrap();
        };
        let terminal_error = json!({
            "code": "job_failed",
            "message": "failed",
            "retryable": false,
            "details": { "job_id": failed_job, "reason": "boom" }
        })
        .to_string();
        insert_job(
            failed_job,
            "import_commit",
            "failed",
            "2026-12-19T09:00:00Z",
            Some("2026-12-19T09:00:10Z"),
            Some("2026-12-19T09:02:00Z"),
            2,
            Some(&terminal_error),
        );
        insert_job(
            running_job,
            "export_assets",
            "running",
            "2026-12-19T09:50:00Z",
            Some("2026-12-19T09:50:30Z"),
            None,
            2,
            None,
        );
        insert_job(
            queued_retry,
            "unknown_future_kind",
            "queued",
            "2026-12-19T09:58:00Z",
            None,
            None,
            2,
            None,
        );
        insert_job(
            queued_orphan,
            "unknown_future_kind",
            "queued",
            "2026-12-19T09:59:30Z",
            None,
            None,
            1,
            None,
        );
        db.execute(
            "INSERT INTO job_items(job_id, item_index, payload_json, status, updated_at)
             VALUES (?1, 0, '{}', 'pending', ?2)",
            params![running_job, now_text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO outbox(kind, payload_json, created_at, attempts, acknowledged_at)
             VALUES ('derived.metadata_stats', '{}', '2026-12-19T09:40:00Z', 0, NULL)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO settings(key, value) VALUES ('search_documents_reconcile', 'true')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )
        .unwrap();
    }
    let audit_before = db_count(&open_db(&ws.library), "SELECT COUNT(*) FROM audit_events");
    let event_seq_before = ws.admin.server_info().expect("info").event_seq;

    let diagnose = ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams::default())
        .expect("diagnose");
    assert!(diagnose.server.index_paused);
    assert!(!diagnose.server.derived_paused);
    assert_eq!(diagnose.queues.len(), 2, "{diagnose:?}");
    assert_eq!(diagnose.queues[0].kind, "export_assets");
    assert_eq!(diagnose.queues[0].status, "running");
    assert_eq!(diagnose.queues[0].count, 1);
    assert_eq!(diagnose.queues[0].oldest_age_seconds, 570);
    assert_eq!(diagnose.queues[1].kind, "unknown_future_kind");
    assert_eq!(diagnose.queues[1].status, "queued");
    assert_eq!(diagnose.queues[1].count, 2);
    assert_eq!(diagnose.queues[1].oldest_age_seconds, 120);
    assert_eq!(diagnose.outbox.pending, 1);
    assert_eq!(diagnose.outbox.oldest_age_seconds, 1200);
    assert!(diagnose.reconcile.search_documents_reconcile);
    assert_eq!(diagnose.jobs.len(), 3);
    assert!(!diagnose.jobs_truncated);
    let job_ids: Vec<&str> = diagnose
        .jobs
        .iter()
        .map(|job| job.job_id.as_str())
        .collect();
    assert_eq!(job_ids, vec![running_job, queued_retry, queued_orphan]);
    let first = &diagnose.jobs[0];
    assert_eq!(first.age_seconds, 570);
    assert!(first.stale);
    assert_eq!(first.attempts, 2);
    assert_eq!(first.pending_items, 1);
    assert_eq!(first.progress.total, 1);
    assert!(!diagnose.jobs[1].stale);
    assert_eq!(diagnose.jobs[1].age_seconds, 120);
    assert_eq!(diagnose.jobs[2].age_seconds, 30);

    let findings: std::collections::BTreeMap<&str, u32> = diagnose
        .findings
        .iter()
        .map(|finding| (finding.code.as_str(), finding.count))
        .collect();
    assert_eq!(
        findings.get("index_paused").copied(),
        Some(1),
        "{diagnose:?}"
    );
    assert_eq!(findings.get("outbox_backlog").copied(), Some(1));
    assert_eq!(findings.get("queued_no_runner").copied(), Some(2));
    assert_eq!(findings.get("reconcile_pending").copied(), Some(1));
    assert_eq!(findings.get("retrying").copied(), Some(2));
    assert_eq!(findings.get("stuck_running").copied(), Some(1));
    assert!(!findings.contains_key("derived_paused"));
    assert!(
        diagnose
            .findings
            .windows(2)
            .all(|pair| pair[0].code < pair[1].code),
        "findings must be sorted by code"
    );

    // Truncation and single-job lookup (terminal jobs included).
    let limited = ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id: None,
            stale_after_seconds: Some(300),
            limit: Some(2),
        })
        .expect("limited diagnose");
    assert!(limited.jobs_truncated);
    assert_eq!(
        limited
            .jobs
            .iter()
            .map(|job| job.job_id.as_str())
            .collect::<Vec<_>>(),
        vec![running_job, queued_retry]
    );
    let single = ws
        .admin
        .admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id: Some(failed_job.to_string()),
            stale_after_seconds: None,
            limit: None,
        })
        .expect("single job diagnose");
    assert!(!single.jobs_truncated);
    assert_eq!(single.jobs.len(), 1);
    let item = &single.jobs[0];
    assert_eq!(item.status, "failed");
    assert_eq!(item.age_seconds, 120);
    assert!(!item.stale);
    assert_eq!(item.error_reason.as_deref(), Some("boom"));

    let unknown = expect_api_error(ws.admin.admin_jobs_diagnose(&DiagnoseJobsParams {
        job_id: Some("00000000-0000-7000-8000-00000000ffff".to_string()),
        stale_after_seconds: None,
        limit: None,
    }));
    assert_eq!(unknown.code, ErrorCode::NotFound);
    assert!(unknown.details.is_empty());
    let empty_job = expect_api_error(ws.admin.admin_jobs_diagnose(&DiagnoseJobsParams {
        job_id: Some(String::new()),
        stale_after_seconds: None,
        limit: None,
    }));
    assert_eq!(empty_job.code, ErrorCode::InvalidRequest);
    assert_eq!(empty_job.details["field"], json!("job_id"));
    for (stale, reason) in [(Some(0u64), "out_of_range"), (Some(86_401), "out_of_range")] {
        let error = expect_api_error(ws.admin.admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id: None,
            stale_after_seconds: stale,
            limit: None,
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("stale_after_seconds"));
        assert_eq!(error.details["reason"], json!(reason));
    }
    let bad_type = expect_api_error(ws.admin.call_value(
        "admin.jobs.diagnose",
        json!({ "stale_after_seconds": "fast" }),
        None,
    ));
    assert_eq!(bad_type.details["reason"], json!("invalid_type"));
    for limit in [0u32, 201] {
        let error = expect_api_error(ws.admin.admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id: None,
            stale_after_seconds: None,
            limit: Some(limit),
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("limit"));
        assert_eq!(error.details["reason"], json!("out_of_range"));
    }

    assert_eq!(
        db_count(&open_db(&ws.library), "SELECT COUNT(*) FROM audit_events"),
        audit_before,
        "diagnose must be read-only"
    );
    assert_eq!(
        ws.admin.server_info().expect("info").event_seq,
        event_seq_before
    );
    ws.admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
}

#[test]
fn fault_backup_and_restore_staging_cleanup_and_retry() {
    // Backup staging fault leaves no destination; retry cleans the stale
    // staging directory and succeeds.
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "backup.after_staging_before_rename",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let destination = ws.tmp_path("fault-backup").join("out");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    let _ = ws.admin.admin_backup_create(
        &BackupCreateParams {
            destination: destination.to_string_lossy().into_owned(),
        },
        None,
    );
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(!destination.exists());
    let parent = destination.parent().unwrap().to_path_buf();
    let staging_names = |parent: &Path| -> Vec<String> {
        fs::read_dir(parent)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".shiori-backup-") && name.ends_with(".tmp"))
            .collect()
    };
    assert_eq!(staging_names(&parent).len(), 1);
    let (proc2, admin2) = CoreProc::start_env(
        &ws.library,
        &ws.runtime,
        &ws._log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    ws.proc = Some(proc2);
    ws.admin = admin2;
    let info = ws.backup(&destination, None);
    assert!(destination.is_dir());
    assert_eq!(
        PathBuf::from(&info.path),
        fs::canonicalize(&destination).unwrap_or(destination.clone())
    );
    assert!(staging_names(&parent).is_empty());
    ws.stop();

    // Restore staging fault leaves no target; retry cleans staging and
    // succeeds.
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "restore.after_staging_before_rename",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let backup_dest = ws.tmp_path("fault-restore-backup").join("source");
    let info = ws.backup(&backup_dest, None);
    let target_parent = ws.tmp_path("fault-restore-target");
    fs::create_dir_all(&target_parent).unwrap();
    let target = target_parent.join("library");
    let _ = ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: info.path.clone(),
            target_path: target.to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        None,
    );
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(!target.exists());
    let staging_names = |parent: &Path| -> Vec<String> {
        fs::read_dir(parent)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".shiori-restore-") && name.ends_with(".tmp"))
            .collect()
    };
    assert_eq!(staging_names(&target_parent).len(), 1);
    let (proc2, admin2) = CoreProc::start_env(
        &ws.library,
        &ws.runtime,
        &ws._log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    ws.proc = Some(proc2);
    ws.admin = admin2;
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("retry restore");
    assert!(target.join("catalog.db").is_file());
    assert_eq!(restored.library_id, info.library_id);
    assert!(staging_names(&target_parent).is_empty());
    ws.stop();
}

fn restart_with_test_faults(ws: &mut Workspace) {
    let clock = ws.clock.clone();
    let (proc, admin) = CoreProc::start_env(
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

fn staging_entries(parent: &Path, prefix: &str) -> Vec<String> {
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

fn marker_entries(parent: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(parent)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".shiori-") && name.ends_with(".stage"))
        .collect();
    names.sort();
    names
}

fn pending_publication_count(library: &Path) -> i64 {
    db_count(
        &open_db(library),
        "SELECT COUNT(*) FROM settings WHERE key LIKE 'backup_pending_publication:%'",
    )
}

#[test]
fn backup_cleanup_preserves_foreign_staging_and_concurrent_processes() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_BACKUP_DELAY_MS", "800")]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));

    let parent = ws.tmp_path("shared-backup-parent");
    fs::create_dir_all(&parent).unwrap();
    let sentinel_backup = parent.join(".shiori-backup-other-process.tmp");
    let sentinel_restore = parent.join(".shiori-restore-other-process.tmp");
    let markerless_backup = parent.join(format!(".shiori-backup-{}.tmp", uuid::Uuid::new_v4()));
    let markerless_restore = parent.join(format!(".shiori-restore-{}.tmp", uuid::Uuid::new_v4()));
    for dir in [
        &sentinel_backup,
        &sentinel_restore,
        &markerless_backup,
        &markerless_restore,
    ] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("sentinel"), b"keep").unwrap();
    }

    let mut ws2 = Workspace::start_env(&[("SHIORI_TEST_BACKUP_DELAY_MS", "600")]);
    let (_asset2, version2) = ws2.import_sample(SampleCode::D);
    ws2.wait_derived_ready(std::slice::from_ref(&version2));

    let dest1 = parent.join("backup-one");
    let dest2 = parent.join("backup-two");
    let runtime1 = ws.runtime.clone();
    let dest1_string = dest1.to_string_lossy().into_owned();
    let first = std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime1).expect("connect admin 1");
        client
            .admin_backup_create(
                &BackupCreateParams {
                    destination: dest1_string,
                },
                None,
            )
            .expect("backup one")
    });
    wait_until(Duration::from_secs(5), || {
        fs::read_dir(&parent).unwrap().flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(".shiori-backup-")
                && name.ends_with(".tmp")
                && entry.path().join("catalog.db").is_file()
        })
    });
    std::thread::sleep(Duration::from_millis(120));
    // The second Core runs cleanup while the first Core's staging directory is
    // live (marker locked); it must leave that staging directory alone.
    let info2 = ws2.backup(&dest2, None);
    let info1 = first.join().expect("backup thread");
    assert!(dest1.is_dir());
    assert_eq!(info2.backup_id.len(), 36);
    assert_eq!(info1.backup_id.len(), 36);
    let expected_backup = {
        let mut names = vec![
            ".shiori-backup-other-process.tmp".to_string(),
            markerless_backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ];
        names.sort();
        names
    };
    assert_eq!(staging_entries(&parent, ".shiori-backup-"), expected_backup);
    assert!(sentinel_restore.is_dir());
    assert!(markerless_restore.is_dir());

    // A crash-leftover staging directory from this implementation (valid
    // marker + unlocked, i.e. owner dead) is cleaned on the next operation.
    let stale_id = uuid::Uuid::new_v4().to_string();
    let stale_dir = parent.join(format!(".shiori-backup-{stale_id}.tmp"));
    let stale_marker = parent.join(format!(".shiori-backup-{stale_id}.stage"));
    fs::create_dir_all(&stale_dir).unwrap();
    fs::write(stale_dir.join("leftover"), b"x").unwrap();
    fs::write(
        &stale_marker,
        serde_json::to_vec(&json!({
            "version": 1,
            "operation": "backup",
            "staging_id": stale_id,
            "created_at_epoch": 1,
            "pid": 1
        }))
        .unwrap(),
    )
    .unwrap();
    let _info3 = ws.backup(&parent.join("backup-three"), None);
    assert!(!stale_dir.exists());
    assert!(!stale_marker.exists());
    assert_eq!(staging_entries(&parent, ".shiori-backup-"), expected_backup);

    // Restore cleanup also leaves foreign/unknown staging directories alone.
    let target = parent.join("restored-library");
    ws.admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info1.path.clone(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(info1.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("restore");
    assert!(target.join("catalog.db").is_file());
    let expected_restore = {
        let mut names = vec![
            ".shiori-restore-other-process.tmp".to_string(),
            markerless_restore
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ];
        names.sort();
        names
    };
    assert_eq!(
        staging_entries(&parent, ".shiori-restore-"),
        expected_restore
    );
    assert!(marker_entries(&parent).is_empty());
    ws2.stop();
    ws.stop();
}

#[test]
fn fault_backup_after_rename_recovers_with_same_idempotency_key() {
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "backup.after_rename_before_commit",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let destination = ws.tmp_path("recover-backup").join("published");
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    let params = BackupCreateParams {
        destination: destination.to_string_lossy().into_owned(),
    };
    let _ = ws
        .admin
        .admin_backup_create(&params, Some("backup-recover-key"));
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(destination.is_dir());
    let manifest_bytes = fs::read(destination.join("backup.json")).expect("manifest");
    let manifest: Value = serde_json::from_slice(&manifest_bytes).expect("manifest json");
    let published_sha = shiori_core::process::auth::sha256_hex(&manifest_bytes);
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.create'"
        ),
        0
    );
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM idempotency WHERE method = 'admin.backup.create'"
        ),
        0
    );
    assert_eq!(pending_publication_count(&ws.library), 1);
    assert_eq!(marker_entries(destination.parent().unwrap()).len(), 1);

    restart_with_test_faults(&mut ws);
    let recovered = ws
        .admin
        .admin_backup_create(&params, Some("backup-recover-key"))
        .expect("recover backup");
    assert_eq!(
        recovered.backup_id,
        manifest["backup_id"].as_str().unwrap().to_string()
    );
    assert_eq!(recovered.snapshot_sha256, published_sha);
    assert_eq!(
        PathBuf::from(&recovered.path),
        fs::canonicalize(destination.parent().unwrap())
            .unwrap()
            .join(destination.file_name().unwrap())
    );
    assert_eq!(
        recovered.blob_count,
        manifest["blobs"].as_array().unwrap().len() as u64
    );
    assert_eq!(pending_publication_count(&ws.library), 0);
    assert!(marker_entries(destination.parent().unwrap()).is_empty());
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.create'"
        ),
        1
    );
    let replay = ws
        .admin
        .admin_backup_create(&params, Some("backup-recover-key"))
        .expect("replay recovered backup");
    assert_eq!(replay, recovered);
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.create'"
        ),
        1
    );
    ws.stop();
}

#[test]
fn fault_restore_after_rename_recovers_with_same_idempotency_key() {
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "restore.after_rename_before_commit",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let backup_dest = ws.tmp_path("recover-restore-source").join("backup");
    let info = ws.backup(&backup_dest, None);
    let target_parent = ws.tmp_path("recover-restore-target");
    fs::create_dir_all(&target_parent).unwrap();
    let target = target_parent.join("library");
    let params = BackupRestoreParams {
        backup_path: info.path.clone(),
        target_path: target.to_string_lossy().into_owned(),
        expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
    };
    let _ = ws
        .admin
        .admin_backup_restore(&params, Some("restore-recover-key"));
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(target.is_dir());
    let catalog_before = fs::read(target.join("catalog.db")).expect("published catalog");
    let meta_before = fs::read(target.join("library.json")).expect("published meta");
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.restore'"
        ),
        0
    );
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM idempotency WHERE method = 'admin.backup.restore'"
        ),
        0
    );
    assert_eq!(pending_publication_count(&ws.library), 1);
    assert_eq!(marker_entries(&target_parent).len(), 1);

    restart_with_test_faults(&mut ws);
    let recovered = ws
        .admin
        .admin_backup_restore(&params, Some("restore-recover-key"))
        .expect("recover restore");
    assert_eq!(recovered.library_id, info.library_id);
    assert_eq!(recovered.backup_id, info.backup_id);
    assert_eq!(recovered.snapshot_sha256, info.snapshot_sha256);
    assert_eq!(recovered.blobs_verified, info.blob_count);
    assert_eq!(fs::read(target.join("catalog.db")).unwrap(), catalog_before);
    assert_eq!(fs::read(target.join("library.json")).unwrap(), meta_before);
    assert_eq!(pending_publication_count(&ws.library), 0);
    assert!(marker_entries(&target_parent).is_empty());
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.restore'"
        ),
        1
    );
    let replay = ws
        .admin
        .admin_backup_restore(&params, Some("restore-recover-key"))
        .expect("replay recovered restore");
    assert_eq!(replay, recovered);
    assert_eq!(
        db_count(
            &open_db(&ws.library),
            "SELECT COUNT(*) FROM audit_events WHERE command = 'admin.backup.restore'"
        ),
        1
    );
    ws.stop();
}

#[test]
fn pending_publication_does_not_claim_preexisting_destinations() {
    // Backup: crash after pending record before rename; a user directory that
    // appears at the destination must remain a conflict, not be claimed.
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "backup.after_pending_before_rename",
    )]);
    let (asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let dest = ws.tmp_path("pending-backup").join("target");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let backup_params = BackupCreateParams {
        destination: dest.to_string_lossy().into_owned(),
    };
    let _ = ws
        .admin
        .admin_backup_create(&backup_params, Some("pending-backup-key"));
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(!dest.exists());
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("user-file"), b"keep").unwrap();

    restart_with_test_faults(&mut ws);
    let conflict = expect_api_error(
        ws.admin
            .admin_backup_create(&backup_params, Some("pending-backup-key")),
    );
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("backup_destination_exists")
    );
    assert_eq!(fs::read(dest.join("user-file")).unwrap(), b"keep");
    assert_eq!(pending_publication_count(&ws.library), 0);
    // A later operation cleans the crashed staging directory and marker.
    let _ = ws.backup(&dest.parent().unwrap().join("other"), None);
    assert!(marker_entries(dest.parent().unwrap()).is_empty());
    assert!(staging_entries(dest.parent().unwrap(), ".shiori-backup-").is_empty());
    ws.stop();

    // Restore: same guarantee for a user-created target directory.
    let mut ws = Workspace::start_env(&[(
        "SHIORI_TEST_FAULT_POINTS",
        "restore.after_pending_before_rename",
    )]);
    let (_asset, version) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let info = ws.backup(&ws.tmp_path("pending-restore-source").join("backup"), None);
    let target_parent = ws.tmp_path("pending-restore-target");
    fs::create_dir_all(&target_parent).unwrap();
    let target = target_parent.join("library");
    let restore_params = BackupRestoreParams {
        backup_path: info.path.clone(),
        target_path: target.to_string_lossy().into_owned(),
        expected_snapshot_sha256: None,
    };
    let _ = ws
        .admin
        .admin_backup_restore(&restore_params, Some("pending-restore-key"));
    let mut proc = ws.proc.take().expect("core process");
    let status = proc.wait_exit(Duration::from_secs(8)).expect("core aborts");
    assert!(!status.success());
    assert!(!target.exists());
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("user-file"), b"keep").unwrap();

    restart_with_test_faults(&mut ws);
    let conflict = expect_api_error(
        ws.admin
            .admin_backup_restore(&restore_params, Some("pending-restore-key")),
    );
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(conflict.details["reason"], json!("target_exists"));
    assert_eq!(fs::read(target.join("user-file")).unwrap(), b"keep");
    assert_eq!(pending_publication_count(&ws.library), 0);
    let _ = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: target_parent.join("other").to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("later restore cleanup");
    assert!(staging_entries(&target_parent, ".shiori-restore-").is_empty());
    ws.stop();
    let _ = asset;
}

#[test]
fn backup_verify_rejects_missing_required_catalog_tables() {
    let mut ws = Workspace::start();
    let (_asset, version) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let source = ws.tmp_path("backup-missing-tables").join("source");
    let info = ws.backup(&source, None);
    let backup_path = PathBuf::from(&info.path);
    let copy = ws.tmp_path("backup-missing-tables").join("copy");
    copy_dir_recursive(&backup_path, &copy);
    {
        let db = Connection::open(copy.join("catalog.db")).unwrap();
        db.execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE version_file_refs;")
            .unwrap();
    }
    rehash_manifest(&copy, |_| {});
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: copy.to_string_lossy().into_owned(),
        })
        .expect("verify");
    assert!(!verified.valid, "{verified:?}");
    assert!(
        verified
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                || issue.code == "reference_integrity_failed"),
        "{verified:?}"
    );
    let target = ws.tmp_path("backup-missing-tables").join("restore-target");
    let restore_error = expect_api_error(ws.admin.admin_backup_restore(
        &BackupRestoreParams {
            backup_path: copy.to_string_lossy().into_owned(),
            target_path: target.to_string_lossy().into_owned(),
            expected_snapshot_sha256: None,
        },
        None,
    ));
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("backup_path"));
    assert_eq!(restore_error.details["reason"], json!("backup_invalid"));
    assert!(
        restore_error.details["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|code| code == "catalog_integrity_failed" || code == "reference_integrity_failed"),
        "{restore_error:?}"
    );
    assert!(!target.exists());
}

#[test]
fn backup_and_restore_paths_reject_portable_aliases() {
    let mut ws = Workspace::start();
    let parent = ws.tmp_path("portable-alias-parent");
    fs::create_dir_all(&parent).unwrap();
    for bad in [
        "CON",
        "nul.txt",
        "Aux ",
        "COM1.png",
        "Trailing.",
        "Trailing ",
        ".SHIORI-reserved",
    ] {
        let error = expect_api_error(ws.admin.admin_backup_create(
            &BackupCreateParams {
                destination: parent.join(bad).to_string_lossy().into_owned(),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad}");
        assert_eq!(error.details["field"], json!("destination"), "{bad}");
        assert_eq!(error.details["reason"], json!("path_not_allowed"), "{bad}");
    }
    let info = ws.backup(&parent.join("valid-backup"), None);
    for bad in ["CON", "lpt9.txt", "Target.", "Target ", ".shiori-target"] {
        let error = expect_api_error(ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: parent.join(bad).to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad}");
        assert_eq!(error.details["field"], json!("target_path"), "{bad}");
        assert_eq!(error.details["reason"], json!("invalid_path"), "{bad}");
    }
}

#[test]
fn migration_committed_catalog_with_stale_library_meta_restarts() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(std::slice::from_ref(&version_id));
    let library = ws.library.clone();
    ws.stop();
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(13);
    let mut bytes = serde_json::to_vec_pretty(&meta).unwrap();
    bytes.push(b'\n');
    fs::write(&meta_path, bytes).unwrap();

    let (proc, mut admin) = CoreProc::start_env(
        &library,
        &ws.runtime,
        &ws._log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    assert_eq!(
        admin.server_info().expect("info").library_schema_version,
        23
    );
    let meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset after restart")
        .items
        .into_iter()
        .next()
        .unwrap()
        .asset
        .expect("asset");
    assert_eq!(asset.current_version_id, version_id);
    proc.stop();
}

#[test]
fn backup_verify_and_restore_reject_missing_v16_schema_objects() {
    let mut ws = Workspace::start();
    let (_asset, version) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(std::slice::from_ref(&version));
    let source = ws.tmp_path("backup-missing-v16").join("source");
    let info = ws.backup(&source, None);
    let backup_path = PathBuf::from(&info.path);
    let cases = [
        (
            "missing-heads-table",
            "DROP TABLE analysis_index_heads;",
            "analysis_index_heads",
        ),
        (
            "missing-provider-deployment",
            "ALTER TABLE analysis_providers DROP COLUMN deployment;",
            "analysis_providers.deployment",
        ),
        (
            "missing-provider-local-capabilities",
            "ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;",
            "analysis_providers.local_capabilities_json",
        ),
        (
            "missing-provider-shared-space",
            "ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;",
            "analysis_providers.shared_image_text_space",
        ),
        (
            "missing-unit-pinned",
            "DROP INDEX idx_analysis_units_active_target;
             DROP INDEX idx_analysis_units_queued_scope;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;",
            "analysis_units.provider_pinned",
        ),
        (
            "missing-usage-external",
            "ALTER TABLE analysis_usage DROP COLUMN external;",
            "analysis_usage.external",
        ),
        (
            "missing-outbound-external",
            "ALTER TABLE analysis_outbound_log DROP COLUMN external;",
            "analysis_outbound_log.external",
        ),
    ];
    for (label, sql, expected_part) in cases {
        let copy = ws.tmp_path("backup-missing-v16").join(label);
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
            .expect("verify missing v16 object");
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
        let target = ws
            .tmp_path("backup-missing-v16")
            .join(format!("restore-{label}"));
        let error = expect_api_error(ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: copy.to_string_lossy().into_owned(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{label}: {error:?}");
        assert_eq!(error.details["field"], json!("backup_path"), "{label}");
        assert_eq!(error.details["reason"], json!("backup_invalid"), "{label}");
        assert!(
            error.details["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|code| code == "catalog_integrity_failed"),
            "{label}: {error:?}"
        );
        assert!(
            !target.exists(),
            "{label}: failed restore must not leave target"
        );
    }
}
