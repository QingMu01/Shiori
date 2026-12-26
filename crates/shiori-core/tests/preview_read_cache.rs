//! Preview cache read path: one SHA-256 per read, unchanged cache hits skip
//! rewriting the derived index, and stale digests are still repaired.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, params};
use shiori_api::{
    AddImportRootParams, ApiClient, ClientError, ErrorCode, GetJobParams, ImportCommitParams,
    ImportManifest, ImportPlanParams, JobResult, JobStatus, PreviewBackground, PreviewKind,
    PreviewReadParams, PreviewsGetParams,
};
use shiori_core::process::auth::sha256_hex;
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
    fn start_env(
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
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
        let mut proc = Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        };
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = proc.child.try_wait().expect("try_wait") {
                proc.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&proc.runtime)
                && client.admin_server_info().is_ok()
            {
                return (proc, client);
            }
            if Instant::now() >= deadline {
                panic!(
                    "core did not become ready; log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if self.child.try_wait().expect("try_wait").is_some() {
                self.finished = true;
                break;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                self.finished = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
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

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> shiori_api::ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    samples_root: PathBuf,
    proc: Option<CoreProc>,
    admin: ApiClient,
}

impl Workspace {
    fn start() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        samples::write_sample_tree(&samples_root).expect("write samples");
        let (proc, admin) = CoreProc::start_env(
            &library,
            &runtime,
            &log,
            &[
                ("SHIORI_ALLOW_TEST_FAULTS", "1"),
                ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-26T10:00:00Z"),
            ],
        );
        Self {
            _tmp: tmp,
            library,
            samples_root,
            proc: Some(proc),
            admin,
        }
    }

    fn open_db(&self) -> Connection {
        let conn = Connection::open(self.library.join("catalog.db")).expect("open catalog");
        conn.busy_timeout(Duration::from_secs(5))
            .expect("busy timeout");
        conn
    }

    fn import_sample(&mut self, code: SampleCode) -> (String, String) {
        let root_id = self
            .admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.samples_root.to_string_lossy().into_owned(),
                    label: Some("samples".to_string()),
                },
                None,
            )
            .expect("add import root")
            .root
            .root_id;
        let plan = self
            .admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest {
                        items: vec![samples::sample_manifest_item(code)],
                    },
                    preview_options: None,
                },
                None,
            )
            .expect("plan import");
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id,
                },
                None,
            )
            .expect("commit import");
        let deadline = Instant::now() + Duration::from_secs(20);
        let job = loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: commit.job_id.clone(),
                })
                .expect("jobs.get");
            if job.status.is_terminal() {
                break job;
            }
            assert!(Instant::now() < deadline, "job timeout: {job:?}");
            std::thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        match job.result.expect("job result") {
            JobResult::ImportCommit(result) => {
                let item = result.items.into_iter().next().expect("item");
                (
                    item.asset_id.expect("asset id"),
                    item.version_id.expect("version id"),
                )
            }
            other => panic!("unexpected result {other:?}"),
        }
    }

    fn wait_derived_ready(&self, version_id: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let conn = self.open_db();
            let pending: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            let ready: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM derived_outputs
                     WHERE version_id = ?1 AND output_kind = 'preview'
                       AND content_sha256 != ''",
                    params![version_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if pending == 0 && ready > 0 {
                return;
            }
            assert!(Instant::now() < deadline, "derived data not ready");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }
}

fn index_row(conn: &Connection, preview_id: &str) -> (String, String) {
    conn.query_row(
        "SELECT content_sha256, generated_at FROM derived_outputs
         WHERE cache_key = ?1 AND output_kind = 'preview'",
        params![preview_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .expect("derived preview index row")
}

#[test]
fn committed_preview_cache_read_hashes_once_and_skips_unchanged_index_update() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    ws.wait_derived_ready(&version_id);

    let manifest = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id,
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("previews.get");
    let preview_id = manifest.preview_id.clone();

    let first = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: None,
        })
        .expect("first previews.read");
    let first_bytes = base64::engine::general_purpose::STANDARD
        .decode(&first.data_base64)
        .expect("decode first preview");
    assert_eq!(first.mime, "image/png");
    assert_eq!(first.byte_length as usize, first_bytes.len());
    assert_eq!(first.image_sha256, sha256_hex(&first_bytes));
    assert_eq!(first.preview.preview_id, preview_id);

    {
        let conn = ws.open_db();
        let (content_sha, generated_at) = index_row(&conn, &preview_id);
        assert_eq!(content_sha, first.image_sha256);
        assert!(!generated_at.is_empty());
        conn.execute(
            "UPDATE derived_outputs SET generated_at = ?1
             WHERE cache_key = ?2 AND output_kind = 'preview'",
            params!["sentinel-cache-hit", preview_id],
        )
        .expect("mark cache-hit generation");
    }

    let second = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: None,
        })
        .expect("second previews.read");
    assert_eq!(second.preview, first.preview);
    assert_eq!(second.data_base64, first.data_base64);
    assert_eq!(second.image_sha256, first.image_sha256);
    assert_eq!(second.byte_length, first.byte_length);
    {
        let conn = ws.open_db();
        let (content_sha, generated_at) = index_row(&conn, &preview_id);
        assert_eq!(content_sha, first.image_sha256);
        // An unchanged cache hit must not rewrite the derived index row.
        assert_eq!(generated_at, "sentinel-cache-hit");
    }

    // A stale/missing digest still triggers the index repair path.
    {
        let conn = ws.open_db();
        conn.execute(
            "UPDATE derived_outputs SET content_sha256 = '', generated_at = ?1
             WHERE cache_key = ?2 AND output_kind = 'preview'",
            params!["sentinel-needs-repair", preview_id],
        )
        .expect("clear digest for repair");
    }
    let third = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: None,
        })
        .expect("third previews.read");
    assert_eq!(third.data_base64, first.data_base64);
    assert_eq!(third.image_sha256, first.image_sha256);
    {
        let conn = ws.open_db();
        let (content_sha, generated_at) = index_row(&conn, &preview_id);
        assert_eq!(content_sha, first.image_sha256);
        assert_ne!(generated_at, "sentinel-needs-repair");
    }

    let unknown = expect_api_error(ws.admin.previews_read(&PreviewReadParams {
        preview_id: format!("pv_{}", "0".repeat(32)),
        max_size: None,
    }));
    assert_eq!(unknown.code, ErrorCode::NotFound);
    ws.stop();
}
