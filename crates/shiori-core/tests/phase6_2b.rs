//! Phase 6.2B integration tests: independent read-only search service.
//!
//! Covers admin configuration/sync, real `shiori-search` subprocesses, parity
//! with the in-process lexical path, scope/version invalidation, security
//! review against a hostile service stub, fallback, snapshot rebuild and
//! standalone service protocol/limits.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use shiori_core::search::search_service::{
    MAX_SERVICE_RESPONSE_BYTES, SNAPSHOT_SCHEMA_VERSION, SnapshotDocument, SnapshotFile,
    load_snapshot_file,
};
use tempfile::TempDir;

const TEST_CLOCK: &str = "2026-12-24T12:00:00Z";

fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

fn search_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-search"))
}

struct CoreProc {
    child: Child,
    runtime: PathBuf,
    log: PathBuf,
    finished: bool,
}

impl CoreProc {
    fn spawn(library: &Path, runtime: &Path, log: &Path, envs: &[(&str, &str)]) -> Self {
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
        Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        }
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

    fn stop(&mut self) {
        if self.finished {
            return;
        }
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if self.child.try_wait().expect("try_wait").is_some() {
                self.finished = true;
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                self.finished = true;
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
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

struct SearchProc {
    child: Child,
    ready: PathBuf,
    log: PathBuf,
    finished: bool,
}

impl SearchProc {
    fn spawn(snapshot: &Path, ready: &Path, listen: &str) -> Self {
        let log = ready.with_extension("log");
        let file = File::create(&log).expect("create search log");
        let err_file = file.try_clone().expect("clone log");
        let child = Command::new(search_bin())
            .arg("--snapshot")
            .arg(snapshot)
            .arg("--listen")
            .arg(listen)
            .arg("--ready-file")
            .arg(ready)
            .arg("--shutdown-on-stdin-eof")
            .stdin(Stdio::piped())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file))
            .spawn()
            .expect("spawn shiori-search");
        Self {
            child,
            ready: ready.to_path_buf(),
            log,
            finished: false,
        }
    }

    fn start(snapshot: &Path, ready: &Path) -> (Self, String) {
        let mut proc = Self::spawn(snapshot, ready, "127.0.0.1:0");
        let endpoint = proc.wait_ready();
        (proc, endpoint)
    }

    fn wait_ready(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                panic!(
                    "shiori-search exited early ({status}); log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            if let Ok(text) = fs::read_to_string(&self.ready)
                && !text.trim().is_empty()
            {
                let endpoint = text.trim().to_string();
                assert!(!endpoint.contains('\n'), "ready file must be one line");
                endpoint
                    .parse::<SocketAddr>()
                    .expect("ready file must contain IP:PORT");
                return endpoint;
            }
            if Instant::now() >= deadline {
                panic!(
                    "shiori-search did not become ready; log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop(&mut self) {
        if self.finished {
            return;
        }
        // Closing stdin requests a cross-platform graceful shutdown and
        // ready-file cleanup; SIGTERM remains available on Unix.
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if self.child.try_wait().expect("try_wait").is_some() {
                self.finished = true;
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                self.finished = true;
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for SearchProc {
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    root: PathBuf,
    proc: Option<CoreProc>,
    admin: ApiClient,
}

impl Workspace {
    fn start() -> Self {
        Self::start_with_envs(&[])
    }

    fn start_with_envs(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let root = tmp.path().join("import-root");
        fs::create_dir_all(&root).expect("import root");
        samples::write_sample_tree(&root).expect("write sample tree");
        let mut envs = vec![
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
        ];
        envs.extend_from_slice(extra_envs);
        let mut proc = CoreProc::spawn(&library, &runtime, &log, &envs);
        let admin = proc.wait_ready();
        Self {
            _tmp: tmp,
            library,
            runtime,
            root,
            proc: Some(proc),
            admin,
        }
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write import file");
    }

    fn snapshot_path(&self) -> PathBuf {
        self.library
            .join("derived")
            .join("search_service")
            .join("snapshot.json")
    }

    fn root_id(&mut self) -> String {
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
                    path: self.root.to_string_lossy().into_owned(),
                    label: Some("phase6_2b".to_string()),
                },
                None,
            )
            .expect("add root")
            .root
            .root_id
    }

    fn wait_job(&mut self, job_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(25);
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
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn import_items(&mut self, items: Vec<ImportManifestItem>) -> Vec<(String, String)> {
        let root_id = self.root_id();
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
        assert_eq!(plan.failure_count, 0, "plan failed: {:?}", plan.items);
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
            JobResult::ImportCommit(result) => result
                .items
                .into_iter()
                .map(|item| {
                    assert!(item.ok, "item failed: {:?}", item.error);
                    (
                        item.asset_id.expect("asset id"),
                        item.version_id.expect("version id"),
                    )
                })
                .collect(),
            other => panic!("unexpected result {other:?}"),
        }
    }

    fn import_sample(
        &mut self,
        code: SampleCode,
        title: &str,
        summary: &str,
        tags: &[&str],
    ) -> (String, String) {
        let mut item = samples::sample_manifest_item(code);
        item.metadata = Some(MetadataFields {
            title: Some(title.to_string()),
            summary: Some(summary.to_string()),
            description: Some(format!("description of {title}")),
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            ..MetadataFields::default()
        });
        self.import_items(vec![item]).remove(0)
    }

    fn import_document(&mut self, source: &str, title: &str, summary: &str) -> (String, String) {
        let item = ImportManifestItem {
            source: source.to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some(title.to_string()),
                summary: Some(summary.to_string()),
                description: Some(format!("description of {title}")),
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: None,
        };
        self.import_items(vec![item]).remove(0)
    }

    /// Waits until derived outbox/reconcile/jobs are idle and the index
    /// generation is stable, avoiding benign generation bumps during parity
    /// assertions.
    fn wait_index_settled(&mut self) {
        self.wait_index_settled_for(Duration::from_secs(20));
    }

    fn wait_index_settled_for(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            let diag = self
                .admin
                .admin_jobs_diagnose(&DiagnoseJobsParams::default())
                .expect("diagnose");
            if diag.outbox.pending == 0
                && !diag.reconcile.search_documents_reconcile
                && diag.jobs.is_empty()
            {
                let generation = diag.server.index_generation;
                std::thread::sleep(Duration::from_millis(60));
                let again = self
                    .admin
                    .admin_jobs_diagnose(&DiagnoseJobsParams::default())
                    .expect("diagnose again");
                if again.server.index_generation == generation
                    && again.outbox.pending == 0
                    && !again.reconcile.search_documents_reconcile
                    && again.jobs.is_empty()
                {
                    return;
                }
            }
            assert!(Instant::now() < deadline, "index did not settle: {diag:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn issue_session(&mut self, principal_id: &str, tier: CapabilityTier) -> (String, ApiClient) {
        let issued = self
            .admin
            .admin_session_issue(&IssueSessionParams {
                principal: PrincipalRef {
                    kind: PrincipalKind::Ai,
                    id: principal_id.to_string(),
                    display_name: None,
                },
                adapter: "test".to_string(),
                client_name: None,
                tier: Some(tier),
                scope: None,
                ttl_seconds: Some(3600),
                quota: None,
            })
            .expect("issue session");
        let client =
            ApiClient::connect_data(&self.runtime, issued.token.clone()).expect("connect data");
        (issued.session.session_id, client)
    }

    fn set_service(&mut self, enabled: bool, endpoint: Option<&str>) {
        self.admin
            .admin_search_service_set(
                &SearchServiceSetParams {
                    enabled,
                    endpoint: endpoint.map(str::to_string),
                },
                None,
            )
            .expect("search_service set");
        self.wait_index_settled();
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.as_mut() {
            proc.stop();
        }
    }

    fn restart(&mut self) {
        self.stop();
        let log = self._tmp.path().join("core-restart.log");
        let envs = [
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
        ];
        let mut proc = CoreProc::spawn(&self.library, &self.runtime, &log, &envs);
        let admin = proc.wait_ready();
        self.proc = Some(proc);
        self.admin = admin;
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(proc) = self.proc.as_mut() {
            proc.stop();
        }
    }
}

fn wait_admin_index_settled(admin: &mut ApiClient) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let diag = admin
            .admin_jobs_diagnose(&DiagnoseJobsParams::default())
            .expect("diagnose");
        if diag.outbox.pending == 0
            && !diag.reconcile.search_documents_reconcile
            && diag.jobs.is_empty()
        {
            let generation = diag.server.index_generation;
            std::thread::sleep(Duration::from_millis(60));
            let again = admin
                .admin_jobs_diagnose(&DiagnoseJobsParams::default())
                .expect("diagnose again");
            if again.server.index_generation == generation
                && again.outbox.pending == 0
                && !again.reconcile.search_documents_reconcile
                && again.jobs.is_empty()
            {
                return;
            }
        }
        assert!(Instant::now() < deadline, "index did not settle: {diag:?}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn search_full(client: &mut ApiClient, query: &str) -> SearchResult {
    client
        .assets_search(&SearchParams {
            query: Some(query.to_string()),
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("search")
}

fn search_paged(
    client: &mut ApiClient,
    query: &str,
    limit: u32,
    cursor: Option<String>,
) -> SearchResult {
    client
        .assets_search(&SearchParams {
            query: Some(query.to_string()),
            limit: Some(limit),
            cursor,
            ..SearchParams::default()
        })
        .expect("search paged")
}

fn search_ids(result: &SearchResult) -> Vec<String> {
    result
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect()
}

fn assert_service_used(result: &SearchResult) {
    let service = result
        .retrieval
        .search_service
        .as_ref()
        .expect("search_service status");
    assert_eq!(service.status, "used", "{service:?}");
    assert_eq!(service.index_generation, Some(result.index_generation));
    assert!(service.snapshot_sha256.is_some());
    assert!(
        result
            .retrieval
            .notes
            .iter()
            .any(|note| note == "search_service_used"),
        "{}",
        result.retrieval.notes.join(",")
    );
}

fn assert_service_fallback(result: &SearchResult, expected_reason: Option<&str>) {
    let service = result
        .retrieval
        .search_service
        .as_ref()
        .expect("search_service status");
    assert_eq!(service.status, "fallback", "{service:?}");
    if let Some(reason) = expected_reason {
        assert_eq!(service.reason.as_deref(), Some(reason), "{service:?}");
    }
    assert!(
        result
            .retrieval
            .notes
            .iter()
            .any(|note| note.starts_with("search_service_fallback: ")),
        "{}",
        result.retrieval.notes.join(",")
    );
}

fn tcp_exchange(endpoint: &str, request_line: &[u8]) -> Value {
    let address: SocketAddr = endpoint.parse().expect("endpoint");
    let mut stream = TcpStream::connect(address).expect("connect service");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(request_line).expect("write request");
    stream.flush().expect("flush");
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read response");
    serde_json::from_str(line.trim()).expect("parse response JSON")
}

// ---------------------------------------------------------------------------
// Hostile / controllable service stub
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum FakeBehavior {
    MaliciousRows {
        a_id: String,
        a_version: String,
        c_id: String,
        c_version: String,
        b_id: String,
        b_version: String,
    },
    WrongLibrary,
    WrongGeneration,
    BadJson,
    Huge,
    Hang,
    SlowDrip,
    TimeoutError,
    TotalMismatch {
        a_id: String,
        a_version: String,
    },
    StaleThenValid {
        a_id: String,
        a_version: String,
        calls: Arc<AtomicUsize>,
    },
}

struct FakeService {
    endpoint: String,
    requests: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl FakeService {
    fn start(behavior: FakeBehavior) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake");
        let address = listener.local_addr().expect("fake addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let behavior = Arc::new(Mutex::new(behavior));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let server_behavior = Arc::clone(&behavior);
        let server_requests = Arc::clone(&requests);
        let server_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let behavior = Arc::clone(&server_behavior);
                        let requests = Arc::clone(&server_requests);
                        std::thread::spawn(move || handle_fake(stream, behavior, requests));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint: address.to_string(),
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for FakeService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_fake(
    mut stream: TcpStream,
    behavior: Arc<Mutex<FakeBehavior>>,
    requests: Arc<Mutex<Vec<Value>>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().expect("clone fake stream"));
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => return,
        Ok(_) => {}
    }
    if line.trim().is_empty() {
        return;
    }
    let request: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
    requests.lock().unwrap().push(request.clone());
    let mode = behavior.lock().unwrap().clone();
    let library_id = request
        .get("library_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let generation = request
        .get("index_generation")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if matches!(mode, FakeBehavior::SlowDrip) {
        let response = json!({
            "ok": true,
            "library_id": library_id,
            "index_generation": generation,
            "results": [],
            "total_matched": 0,
            "truncated": false
        });
        let mut bytes = serde_json::to_vec(&response).unwrap();
        bytes.push(b'\n');
        for byte in bytes {
            if stream.write_all(&[byte]).is_err() || stream.flush().is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        return;
    }
    let payload: Vec<u8> = match mode {
        FakeBehavior::MaliciousRows {
            a_id,
            a_version,
            c_id,
            c_version,
            b_id,
            b_version,
        } => {
            let response = json!({
                "ok": true,
                "library_id": library_id,
                "index_generation": generation,
                "results": [
                    {"asset_id": a_id, "version_id": a_version, "score": 100, "matched_terms": ["zephyr"]},
                    {"asset_id": c_id, "version_id": c_version, "score": 90, "matched_terms": ["zephyr"]},
                    {"asset_id": b_id, "version_id": b_version, "score": 80, "matched_terms": ["zephyr"]},
                    {"asset_id": a_id, "version_id": "old-version", "score": 70, "matched_terms": ["zephyr"]},
                    {"asset_id": "ghost-asset", "version_id": "ghost-version", "score": 60, "matched_terms": ["zephyr"]}
                ],
                "total_matched": 5,
                "truncated": false
            });
            let mut bytes = serde_json::to_vec(&response).unwrap();
            bytes.push(b'\n');
            bytes
        }
        FakeBehavior::WrongLibrary => {
            let response = json!({
                "ok": true,
                "library_id": "other-library",
                "index_generation": generation,
                "results": [],
                "total_matched": 0,
                "truncated": false
            });
            let mut bytes = serde_json::to_vec(&response).unwrap();
            bytes.push(b'\n');
            bytes
        }
        FakeBehavior::WrongGeneration => {
            let response = json!({
                "ok": true,
                "library_id": library_id,
                "index_generation": generation + 1,
                "results": [],
                "total_matched": 0,
                "truncated": false
            });
            let mut bytes = serde_json::to_vec(&response).unwrap();
            bytes.push(b'\n');
            bytes
        }
        FakeBehavior::BadJson => b"not-json\n".to_vec(),
        FakeBehavior::Huge => {
            let mut bytes = Vec::with_capacity(MAX_SERVICE_RESPONSE_BYTES + 2048);
            bytes.extend_from_slice(b"{\"ok\":true,\"junk\":\"");
            bytes.extend(std::iter::repeat_n(b'x', MAX_SERVICE_RESPONSE_BYTES + 1024));
            bytes.extend_from_slice(b"\"}\n");
            bytes
        }
        FakeBehavior::Hang => {
            std::thread::sleep(Duration::from_millis(2500));
            b"{\"ok\":false,\"error\":{\"code\":\"server_busy\",\"message\":\"slow\"}}\n".to_vec()
        }
        FakeBehavior::SlowDrip => unreachable!("handled before payload"),
        FakeBehavior::TimeoutError => {
            let response = json!({
                "ok": false,
                "error": {"code": "timeout", "message": "request timed out"}
            });
            let mut bytes = serde_json::to_vec(&response).unwrap();
            bytes.push(b'\n');
            bytes
        }
        FakeBehavior::TotalMismatch { a_id, a_version } => {
            let response = json!({
                "ok": true,
                "library_id": library_id,
                "index_generation": generation,
                "results": [
                    {"asset_id": a_id, "version_id": a_version, "score": 100, "matched_terms": ["zephyr"]}
                ],
                "total_matched": 2,
                "truncated": false
            });
            let mut bytes = serde_json::to_vec(&response).unwrap();
            bytes.push(b'\n');
            bytes
        }
        FakeBehavior::StaleThenValid {
            a_id,
            a_version,
            calls,
        } => {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                let response = json!({
                    "ok": false,
                    "error": {"code": "snapshot_stale", "message": "snapshot does not match request"}
                });
                let mut bytes = serde_json::to_vec(&response).unwrap();
                bytes.push(b'\n');
                bytes
            } else {
                let terms: Vec<String> = request
                    .get("terms")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let has_candidate = request
                    .get("candidate_ids")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items.iter().any(|item| {
                            item.get("asset_id").and_then(Value::as_str) == Some(a_id.as_str())
                                && item.get("version_id").and_then(Value::as_str)
                                    == Some(a_version.as_str())
                        })
                    })
                    .unwrap_or(false);
                let results = if has_candidate {
                    json!([{
                        "asset_id": a_id,
                        "version_id": a_version,
                        "score": 100,
                        "matched_terms": [terms.first().cloned().unwrap_or_default()]
                    }])
                } else {
                    json!([])
                };
                let response = json!({
                    "ok": true,
                    "library_id": library_id,
                    "index_generation": generation,
                    "results": results,
                    "total_matched": if has_candidate { 1 } else { 0 },
                    "truncated": false
                });
                let mut bytes = serde_json::to_vec(&response).unwrap();
                bytes.push(b'\n');
                bytes
            }
        }
    };
    let _ = stream.write_all(&payload);
    let _ = stream.flush();
}

fn free_loopback_endpoint() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind free port");
    listener.local_addr().expect("addr").to_string()
}

fn single_structure() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    }
}

// ---------------------------------------------------------------------------
// 1. Admin configuration, validation, audit, idempotency, sync and backup
// ---------------------------------------------------------------------------

#[test]
fn search_service_admin_config_sync_idempotency_audit_and_backup_restore() {
    let mut ws = Workspace::start();
    let assets = ws.import_items(vec![
        samples::sample_manifest_item(SampleCode::A),
        samples::sample_manifest_item(SampleCode::B),
        samples::sample_manifest_item(SampleCode::C),
        samples::sample_manifest_item(SampleCode::D),
    ]);
    assert_eq!(assets.len(), 4);
    ws.wait_index_settled();

    let initial = ws.admin.admin_search_service_get().expect("get default");
    assert!(!initial.enabled);
    assert!(initial.endpoint.is_none());
    assert!(!initial.snapshot_exists);
    assert!(!initial.snapshot_valid);
    assert_eq!(initial.snapshot_document_count, 0);
    assert!(!initial.snapshot_in_sync);
    assert_eq!(initial.snapshot_path, ws.snapshot_path().to_string_lossy());
    assert_eq!(
        initial.current_index_generation,
        ws.admin.server_info().unwrap().index_generation
    );

    // Validation.
    let missing_endpoint = expect_api_error(ws.admin.admin_search_service_set(
        &SearchServiceSetParams {
            enabled: true,
            endpoint: None,
        },
        None,
    ));
    assert_eq!(missing_endpoint.code, ErrorCode::InvalidRequest);
    assert_eq!(missing_endpoint.details["field"], json!("endpoint"));
    assert_eq!(
        missing_endpoint.details["reason"],
        json!("endpoint_required")
    );
    for (endpoint, reason) in [
        ("http://127.0.0.1:8080", "invalid_endpoint"),
        ("127.0.0.1:0", "invalid_endpoint"),
        ("localhost:8080", "invalid_endpoint"),
        (" 127.0.0.1:8080", "invalid_endpoint"),
        ("192.0.2.10:9000", "non_loopback_endpoint"),
        ("0.0.0.0:9000", "non_loopback_endpoint"),
    ] {
        let error = expect_api_error(ws.admin.admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(endpoint.to_string()),
            },
            None,
        ));
        assert_eq!(
            error.code,
            ErrorCode::InvalidRequest,
            "{endpoint}: {error:?}"
        );
        assert_eq!(error.details["field"], json!("endpoint"));
        assert_eq!(error.details["reason"], json!(reason));
    }
    let unknown = expect_api_error(ws.admin.call_value(
        "admin.search_service.set",
        json!({"enabled": false, "extra": 1}),
        None,
    ));
    assert_eq!(unknown.details["reason"], json!("unknown_field"));

    // First set writes audit + event.
    let first = ws
        .admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some("127.0.0.1:19001".to_string()),
            },
            Some("search-set-1"),
        )
        .expect("set");
    assert!(first.enabled);
    assert_eq!(first.endpoint.as_deref(), Some("127.0.0.1:19001"));
    assert!(first.changed);
    let replay = ws
        .admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some("127.0.0.1:19001".to_string()),
            },
            Some("search-set-1"),
        )
        .expect("replay");
    assert_eq!(replay, first);
    let unchanged = ws
        .admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some("127.0.0.1:19001".to_string()),
            },
            None,
        )
        .expect("unchanged");
    assert!(!unchanged.changed);
    let conflict = expect_api_error(ws.admin.admin_search_service_set(
        &SearchServiceSetParams {
            enabled: false,
            endpoint: None,
        },
        Some("search-set-1"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.search_service.set".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(
        audit
            .events
            .iter()
            .filter(|event| event.result == AuditOutcome::Ok)
            .count(),
        1
    );
    let events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .expect("events");
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.event_type == "search_service.changed")
            .count(),
        1
    );

    // Data sessions cannot use admin search service methods.
    let (_sid, mut data) = ws.issue_session("search-service-agent", CapabilityTier::ReadOnly);
    for result in [
        data.admin_search_service_get().map(|_| ()),
        data.admin_search_service_set(
            &SearchServiceSetParams {
                enabled: false,
                endpoint: None,
            },
            None,
        )
        .map(|_| ()),
        data.admin_search_service_sync(None).map(|_| ()),
    ] {
        let error = expect_api_error(result);
        assert_eq!(error.code, ErrorCode::CapabilityRequired);
    }

    // Sync writes a private, valid snapshot with the active current versions.
    let sync = ws
        .admin
        .admin_search_service_sync(Some("search-sync-1"))
        .expect("sync");
    assert_eq!(
        sync.library_id,
        ws.admin.admin_server_info().unwrap().server.library_id
    );
    assert_eq!(
        sync.index_generation,
        ws.admin.server_info().unwrap().index_generation
    );
    assert_eq!(sync.document_count, 4);
    assert_eq!(sync.snapshot_sha256.len(), 64);
    assert_eq!(sync.snapshot_path, ws.snapshot_path().to_string_lossy());
    let sync_replay = ws
        .admin
        .admin_search_service_sync(Some("search-sync-1"))
        .expect("sync replay");
    assert_eq!(sync_replay, sync);
    let snapshot = load_snapshot_file(&ws.snapshot_path()).expect("snapshot");
    assert_eq!(snapshot.schema_version, SNAPSHOT_SCHEMA_VERSION);
    assert_eq!(snapshot.library_id, sync.library_id);
    assert_eq!(snapshot.index_generation, sync.index_generation);
    assert_eq!(snapshot.documents.len(), 4);
    let mut snapshot_pairs: Vec<(String, String)> = snapshot
        .documents
        .iter()
        .map(|doc| (doc.asset_id.clone(), doc.version_id.clone()))
        .collect();
    snapshot_pairs.sort();
    let mut imported_pairs = assets.clone();
    imported_pairs.sort();
    assert_eq!(snapshot_pairs, imported_pairs);
    let bytes = fs::read(ws.snapshot_path()).expect("snapshot bytes");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&bytes),
        sync.snapshot_sha256
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = fs::metadata(ws.snapshot_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        let dir_mode = fs::metadata(ws.snapshot_path().parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
    let status = ws.admin.admin_search_service_get().expect("status");
    assert!(status.enabled);
    assert!(status.snapshot_exists && status.snapshot_valid && status.snapshot_in_sync);
    assert_eq!(status.snapshot_document_count, 4);
    assert_eq!(
        status.snapshot_index_generation,
        Some(sync.index_generation)
    );
    assert_eq!(
        status.snapshot_sha256.as_deref(),
        Some(sync.snapshot_sha256.as_str())
    );

    // Backup and restore retain the service configuration, clear derived
    // state, and allow rebuilding the snapshot in the restored library.
    let backup_dir = ws._tmp.path().join("backup");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    let restored = ws._tmp.path().join("restored-library");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore");
    assert_eq!(restore.library_id, backup.library_id);
    assert!(restore.derived_cleared);
    assert!(
        !restored
            .join("derived")
            .join("search_service")
            .join("snapshot.json")
            .exists()
    );

    ws.stop();
    let restored_runtime = ws._tmp.path().join("restored-runtime");
    let restored_log = ws._tmp.path().join("restored-core.log");
    let envs = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
    ];
    let mut restored_proc = CoreProc::spawn(&restored, &restored_runtime, &restored_log, &envs);
    let mut restored_admin = restored_proc.wait_ready();
    let restored_status = restored_admin
        .admin_search_service_get()
        .expect("restored status");
    assert!(restored_status.enabled);
    assert_eq!(restored_status.endpoint.as_deref(), Some("127.0.0.1:19001"));
    assert!(!restored_status.snapshot_exists);
    wait_admin_index_settled(&mut restored_admin);
    let restored_sync = restored_admin
        .admin_search_service_sync(None)
        .expect("restored sync");
    wait_admin_index_settled(&mut restored_admin);
    assert_eq!(restored_sync.document_count, 4);
    assert_eq!(
        restored_sync.library_id,
        restored_admin
            .admin_server_info()
            .unwrap()
            .server
            .library_id
    );
    let restored_status = restored_admin
        .admin_search_service_get()
        .expect("restored synced status");
    assert!(restored_status.snapshot_valid && restored_status.snapshot_in_sync);
    restored_proc.stop();
}

// ---------------------------------------------------------------------------
// 2. Parity with in-process lexical search and scope/version invalidation
// ---------------------------------------------------------------------------

#[test]
fn search_service_matches_in_process_and_tracks_scope_and_versions() {
    let mut ws = Workspace::start();
    ws.write(
        "docs/quartz.md",
        b"# Quartz Notes\n\nPlain document mentioning quartz and river.\n",
    );
    let (a, _a_v) = ws.import_sample(
        SampleCode::A,
        "Quartz Alpha",
        "shared ember quartz",
        &["group-a"],
    );
    let (b, b_v) = ws.import_sample(
        SampleCode::B,
        "Cobalt Beta",
        "shared ember beta",
        &["group-b"],
    );
    let (c, _c_v) = ws.import_sample(SampleCode::C, "Willow Gamma", "quartz gamma", &["group-c"]);
    let (d, d_v) = ws.import_sample(SampleCode::D, "Delta Delta", "delta only", &["group-d"]);
    let (doc, _doc_v) =
        ws.import_document("docs/quartz.md", "Quartz Notes", "quartz document summary");
    ws.wait_index_settled();

    // Service disabled: baseline in-process results.
    let baseline_quartz = search_full(&mut ws.admin, "quartz");
    assert_eq!(baseline_quartz.retrieval.search_service, None);
    assert!(search_ids(&baseline_quartz).contains(&a));
    assert!(search_ids(&baseline_quartz).contains(&c));
    assert!(search_ids(&baseline_quartz).contains(&doc));
    assert!(!search_ids(&baseline_quartz).contains(&b));
    let baseline_shared = search_full(&mut ws.admin, "shared ember");
    let mut expected_shared = vec![a.clone(), b.clone()];
    expected_shared.sort();
    assert_eq!(search_ids(&baseline_shared), expected_shared);
    let baseline_page1 = search_paged(&mut ws.admin, "quartz", 1, None);
    let baseline_page2 = search_paged(
        &mut ws.admin,
        "quartz",
        1,
        baseline_page1.next_cursor.clone(),
    );
    let baseline_preview = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("quartz".to_string()),
            limit: Some(10),
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: None,
                inline: Some(false),
                columns: None,
                max_size: None,
            }),
            ..SearchParams::default()
        })
        .expect("preview search");
    let baseline_facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["tags".to_string(), "series".to_string()]),
        })
        .expect("facets");
    let baseline_facets_value = serde_json::to_value(&baseline_facets).unwrap();

    // Sync and start the real independent service.
    ws.admin.admin_search_service_sync(None).expect("sync");
    let ready = ws._tmp.path().join("search.ready");
    let (mut service, endpoint) = SearchProc::start(&ws.snapshot_path(), &ready);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&ready).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let text = fs::read_to_string(&ready).unwrap();
        assert_eq!(text.trim(), endpoint);
        assert!(text.ends_with('\n'));
    }
    ws.set_service(true, Some(&endpoint));
    let enabled_quartz = search_full(&mut ws.admin, "quartz");
    assert_eq!(search_ids(&enabled_quartz), search_ids(&baseline_quartz));
    assert_eq!(enabled_quartz.has_more, baseline_quartz.has_more);
    assert_eq!(enabled_quartz.truncated, baseline_quartz.truncated);
    assert_eq!(
        enabled_quartz.truncation_reasons,
        baseline_quartz.truncation_reasons
    );
    assert_eq!(
        enabled_quartz.index_generation,
        baseline_quartz.index_generation
    );
    assert_eq!(
        enabled_quartz.retrieval.coverage,
        baseline_quartz.retrieval.coverage
    );
    assert_service_used(&enabled_quartz);
    let evidence = enabled_quartz
        .items
        .iter()
        .flat_map(|card| card.reasons.iter())
        .find(|reason| reason.field == "search_service")
        .expect("service lexical evidence");
    assert!(evidence.detail.contains("quartz"), "{}", evidence.detail);
    let enabled_shared = search_full(&mut ws.admin, "shared ember");
    assert_eq!(search_ids(&enabled_shared), search_ids(&baseline_shared));
    assert_service_used(&enabled_shared);
    let enabled_page1 = search_paged(&mut ws.admin, "quartz", 1, None);
    assert_eq!(search_ids(&enabled_page1), search_ids(&baseline_page1));
    assert_eq!(enabled_page1.next_cursor, baseline_page1.next_cursor);
    let enabled_page2 = search_paged(
        &mut ws.admin,
        "quartz",
        1,
        enabled_page1.next_cursor.clone(),
    );
    assert_eq!(search_ids(&enabled_page2), search_ids(&baseline_page2));
    assert_eq!(enabled_page2.has_more, baseline_page2.has_more);
    assert_service_used(&enabled_page2);
    let enabled_preview = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("quartz".to_string()),
            limit: Some(10),
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: None,
                inline: Some(false),
                columns: None,
                max_size: None,
            }),
            ..SearchParams::default()
        })
        .expect("enabled preview search");
    assert_eq!(search_ids(&enabled_preview), search_ids(&baseline_preview));
    let preview_refs = |result: &SearchResult| -> Vec<(String, Value)> {
        result
            .items
            .iter()
            .map(|card| {
                (
                    card.asset_id.clone(),
                    serde_json::to_value(&card.preview_ref).unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(
        preview_refs(&enabled_preview),
        preview_refs(&baseline_preview)
    );
    let enabled_facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["tags".to_string(), "series".to_string()]),
        })
        .expect("facets with service");
    assert_eq!(
        serde_json::to_value(&enabled_facets).unwrap(),
        baseline_facets_value
    );

    // Metadata update changes the indexed document; both paths agree and the
    // service snapshot is synchronized on demand.
    let asset_c = ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: c.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get c");
    let c_revision = asset_c.items[0].asset.as_ref().unwrap().metadata_revision;
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: c.clone(),
                    expected_metadata_revision: c_revision,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Zephyr Gamma".to_string()),
                        summary: Some("zephyr gamma".to_string()),
                        description: Some("zephyr gamma description".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update metadata");
    ws.wait_index_settled();
    let after_metadata = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_metadata), vec![c.clone()]);
    assert_service_used(&after_metadata);
    let status = ws.admin.admin_search_service_get().expect("status");
    assert!(status.snapshot_in_sync);
    ws.set_service(false, Some(&endpoint));
    let local_after_metadata = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&local_after_metadata), vec![c.clone()]);
    let local_willow = search_full(&mut ws.admin, "willow");
    assert!(search_ids(&local_willow).is_empty());
    ws.set_service(true, Some(&endpoint));
    let service_willow = search_full(&mut ws.admin, "willow");
    assert!(search_ids(&service_willow).is_empty());
    assert_service_used(&service_willow);

    // Trash B: both paths drop it immediately (snapshot may still contain B
    // but the Core-provided candidate scope excludes it).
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
    ws.wait_index_settled();
    let service_shared = search_full(&mut ws.admin, "shared ember");
    assert_eq!(search_ids(&service_shared), vec![a.clone()]);
    assert_service_used(&service_shared);
    ws.set_service(false, Some(&endpoint));
    let local_shared = search_full(&mut ws.admin, "shared ember");
    assert_eq!(search_ids(&local_shared), vec![a.clone()]);
    ws.set_service(true, Some(&endpoint));

    // Replace content creates a new version; old versions never surface.
    let root_id = ws.root_id();
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: d.clone(),
                expected_version: d_v.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "d/upward_burst.png".to_string(),
                files: None,
                frame_structure: Some(single_structure()),
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace d");
    assert!(replaced.applied);
    let new_d_version = replaced.new_version_id.clone().expect("new version");
    assert_ne!(new_d_version, d_v);
    ws.wait_index_settled();
    let service_delta = search_full(&mut ws.admin, "delta");
    assert_eq!(search_ids(&service_delta), vec![d.clone()]);
    assert_eq!(service_delta.items[0].version_id, new_d_version);
    assert_service_used(&service_delta);
    ws.set_service(false, Some(&endpoint));
    let local_delta = search_full(&mut ws.admin, "delta");
    assert_eq!(search_ids(&local_delta), vec![d.clone()]);
    assert_eq!(local_delta.items[0].version_id, new_d_version);
    ws.set_service(true, Some(&endpoint));

    // Independent read access: a deny rule hides doc/C for the session; both
    // modes return the same visible set, and admin still sees everything.
    let (_sid, mut session) = ws.issue_session("scope-agent", CapabilityTier::ReadOnly);
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "scope-agent".to_string(),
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
        .expect("allow all rule");
    for hidden in [&c, &doc] {
        ws.admin
            .admin_access_rule_set(
                &AccessRuleSetParams {
                    rule_id: None,
                    expected_revision: None,
                    principal_kind: PrincipalKind::Ai,
                    principal_id: "scope-agent".to_string(),
                    effect: AccessEffect::Deny,
                    resource_scope: AccessResourceScope::AssetIds,
                    asset_ids: Some(vec![hidden.clone()]),
                    placement_prefix: None,
                    field_scope: AccessFieldScope::All,
                    fields: None,
                    collection_scope: AccessCollectionScope::All,
                    collection_ids: None,
                },
                None,
            )
            .expect("deny rule");
    }
    ws.wait_index_settled();
    let service_session = search_full(&mut session, "quartz");
    assert_eq!(search_ids(&service_session), vec![a.clone()]);
    assert_service_used(&service_session);
    ws.set_service(false, Some(&endpoint));
    let local_session = search_full(&mut session, "quartz");
    assert_eq!(search_ids(&local_session), vec![a.clone()]);
    ws.set_service(true, Some(&endpoint));
    let admin_quartz = search_full(&mut ws.admin, "quartz");
    assert!(search_ids(&admin_quartz).contains(&a));
    assert!(search_ids(&admin_quartz).contains(&doc));
    assert!(!search_ids(&admin_quartz).contains(&c));
    let admin_zephyr = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&admin_zephyr), vec![c.clone()]);

    // Revoking the session is enforced on the next call regardless of service.
    ws.admin
        .admin_session_revoke(&RevokeSessionParams { session_id: _sid }, None)
        .expect("revoke");
    let revoked = expect_api_error(session.assets_search(&SearchParams {
        query: Some("quartz".to_string()),
        ..SearchParams::default()
    }));
    assert_eq!(revoked.code, ErrorCode::Unauthenticated);
    assert_eq!(revoked.details["reason"], json!("session_revoked"));

    service.stop();
    assert!(!ready.exists(), "ready file must be cleaned on shutdown");
}

// ---------------------------------------------------------------------------
// 3. Security review against a hostile service
// ---------------------------------------------------------------------------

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
        started.elapsed() < Duration::from_secs(5),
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
        started.elapsed() < Duration::from_secs(4),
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

#[test]
fn search_service_auto_sync_corrupt_snapshot_rebuild_and_concurrency() {
    let mut ws = Workspace::start();
    let (a, _a_v) = ws.import_sample(SampleCode::A, "Zephyr Alpha", "zephyr alpha", &["group-a"]);
    let (b, _b_v) = ws.import_sample(SampleCode::B, "Zephyr Beta", "zephyr beta", &["group-b"]);
    ws.wait_index_settled();
    ws.admin
        .admin_search_service_sync(None)
        .expect("initial sync");
    let ready = ws._tmp.path().join("search-auto.ready");
    let (mut service, endpoint) = SearchProc::start(&ws.snapshot_path(), &ready);
    ws.set_service(true, Some(&endpoint));
    let initial = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&initial).len(), 2);
    assert_service_used(&initial);

    // Metadata update bumps the generation; the next query detects the stale
    // local snapshot and synchronizes outside the database lock.
    let asset_a = ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get a");
    let revision = asset_a.items[0].asset.as_ref().unwrap().metadata_revision;
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: revision,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Quartz Alpha".to_string()),
                        summary: Some("quartz alpha".to_string()),
                        description: Some("quartz alpha description".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update a");
    ws.wait_index_settled();
    let after_update = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_update), vec![b.clone()]);
    assert_service_used(&after_update);
    let quartz = search_full(&mut ws.admin, "quartz");
    assert_eq!(search_ids(&quartz), vec![a.clone()]);
    assert_service_used(&quartz);
    let status = ws.admin.admin_search_service_get().expect("status");
    assert!(status.snapshot_in_sync);
    assert_eq!(
        status.snapshot_index_generation,
        Some(after_update.index_generation)
    );

    // Index rebuild clears derived documents and bumps the generation; the
    // next query rebuilds the snapshot on demand and still serves results.
    ws.admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::Search),
            },
            None,
        )
        .expect("rebuild search index");
    ws.wait_index_settled();
    let after_rebuild = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_rebuild), vec![b.clone()]);
    assert_service_used(&after_rebuild);
    assert!(ws.snapshot_path().exists());

    // Deleting or corrupting the snapshot is repaired before the service call.
    fs::remove_file(ws.snapshot_path()).expect("delete snapshot");
    let after_delete = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_delete), vec![b.clone()]);
    assert_service_used(&after_delete);
    assert!(load_snapshot_file(&ws.snapshot_path()).is_ok());

    fs::write(ws.snapshot_path(), b"{not-valid-json").expect("corrupt snapshot");
    let after_corrupt = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&after_corrupt), vec![b.clone()]);
    assert_service_used(&after_corrupt);
    assert!(load_snapshot_file(&ws.snapshot_path()).is_ok());

    // Concurrent queries and admin sync calls use atomic snapshot replacement
    // and stay consistent.
    let mut handles = Vec::new();
    for _ in 0..4 {
        let runtime = ws.runtime.clone();
        let expected_b = b.clone();
        handles.push(std::thread::spawn(move || {
            let mut client = ApiClient::connect_admin(&runtime).expect("connect admin");
            for _ in 0..5 {
                let result = search_full(&mut client, "zephyr");
                assert_eq!(search_ids(&result), vec![expected_b.clone()]);
                assert_service_used(&result);
            }
        }));
    }
    let runtime = ws.runtime.clone();
    handles.push(std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime).expect("connect admin");
        for _ in 0..3 {
            let sync = client
                .admin_search_service_sync(None)
                .expect("concurrent sync");
            assert!(sync.document_count >= 2);
        }
    }));
    for handle in handles {
        handle.join().expect("join concurrent worker");
    }
    let snapshot = load_snapshot_file(&ws.snapshot_path()).expect("snapshot remains valid");
    assert_eq!(
        snapshot.library_id,
        ws.admin.admin_server_info().unwrap().server.library_id
    );
    service.stop();
    assert!(!ready.exists(), "ready file must be removed on shutdown");
}

// ---------------------------------------------------------------------------
// 5. Standalone `shiori-search` protocol, limits and deployment safety
// ---------------------------------------------------------------------------

#[test]
fn shiori_search_binary_is_isolated_deterministic_and_bounded() {
    let tmp = tempfile::tempdir().expect("tmp");
    let isolated = tmp.path().join("isolated");
    fs::create_dir_all(&isolated).expect("isolated dir");
    let snapshot_path = isolated.join("snapshot.json");

    let doc = |asset_id: &str, version_id: &str| SnapshotDocument {
        asset_id: asset_id.to_string(),
        version_id: version_id.to_string(),
        filename: "file.png".to_string(),
        title: String::new(),
        summary: String::new(),
        description: String::new(),
        tags: Vec::new(),
        aliases: Vec::new(),
        semantic_summary: String::new(),
        semantic_description: String::new(),
        semantic_tags: Vec::new(),
        semantic_scenes: Vec::new(),
        ocr: Vec::new(),
        content: Vec::new(),
        ocr_content: Vec::new(),
    };
    let mut d1 = doc("asset-a", "ver-1");
    d1.title = "Quartz".to_string();
    let mut d2 = doc("asset-b", "ver-2");
    d2.summary = "quartz quartz".to_string();
    let mut d3 = doc("asset-c", "ver-3");
    d3.description = "quartz description".to_string();
    let mut d4 = doc("asset-d", "ver-4");
    d4.content = vec!["quartz content".to_string()];
    let mut d5 = doc("asset-e", "ver-5");
    d5.ocr = vec!["quartz ocr".to_string()];
    let mut d6 = doc("asset-f", "ver-6");
    d6.tags = vec!["quartz".to_string()];
    let mut hidden = doc("asset-g", "ver-7");
    hidden.title = "Quartz Hidden".to_string();
    let snapshot = SnapshotFile {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        library_id: "isolated-lib".to_string(),
        index_generation: 3,
        generated_at: "2026-12-24T00:00:00Z".to_string(),
        documents: vec![d1, d2, d3, d4, d5, d6, hidden],
    };
    fs::write(&snapshot_path, serde_json::to_vec(&snapshot).unwrap()).expect("write snapshot");
    let ready = tmp.path().join("search.ready");
    let (mut service, endpoint) = SearchProc::start(&snapshot_path, &ready);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&ready).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(fs::read_to_string(&ready).unwrap(), format!("{endpoint}\n"));

    let request = |generation: u64, terms: &[&str], candidates: &[(&str, &str)], limit: u32| {
        json!({
            "library_id": "isolated-lib",
            "index_generation": generation,
            "terms": terms,
            "candidate_ids": candidates
                .iter()
                .map(|(asset_id, version_id)| json!({"asset_id": asset_id, "version_id": version_id}))
                .collect::<Vec<_>>(),
            "limit": limit
        })
    };
    let all_candidates = [
        ("asset-a", "ver-1"),
        ("asset-b", "ver-2"),
        ("asset-c", "ver-3"),
        ("asset-d", "ver-4"),
        ("asset-e", "ver-5"),
        ("asset-f", "ver-6"),
    ];
    let mut line = serde_json::to_vec(&request(3, &["quartz"], &all_candidates, 4)).unwrap();
    line.push(b'\n');
    let response = tcp_exchange(&endpoint, &line);
    assert_eq!(response["ok"], json!(true));
    assert_eq!(response["library_id"], json!("isolated-lib"));
    assert_eq!(response["index_generation"], json!(3));
    assert_eq!(response["total_matched"], json!(6));
    assert_eq!(response["truncated"], json!(true));
    let ids: Vec<String> = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["asset_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        ids,
        vec!["asset-a", "asset-f", "asset-e", "asset-b"],
        "deterministic score order"
    );
    assert!(response["results"].as_array().unwrap().iter().all(|row| {
        row["matched_terms"] == json!(["quartz"]) && row["score"].as_i64().unwrap() > 0
    }));

    // Case-insensitive normalization and duplicate candidates are stable.
    let mut dup = serde_json::to_vec(&request(
        3,
        &["QUARTZ", "quartz"],
        &[
            ("asset-a", "ver-1"),
            ("asset-a", "ver-1"),
            ("asset-b", "old"),
        ],
        20,
    ))
    .unwrap();
    dup.push(b'\n');
    let response = tcp_exchange(&endpoint, &dup);
    assert_eq!(response["total_matched"], json!(1));
    assert_eq!(response["results"][0]["asset_id"], json!("asset-a"));

    // Out-of-scope snapshot document (present in snapshot but absent from
    // candidate_ids) and wrong versions never match.
    let mut scope =
        serde_json::to_vec(&request(3, &["quartz"], &[("asset-a", "ver-2")], 20)).unwrap();
    scope.push(b'\n');
    let response = tcp_exchange(&endpoint, &scope);
    assert_eq!(response["results"], json!([]));
    assert_eq!(response["total_matched"], json!(0));

    // Field masks gate OCR and hidden metadata in service scoring.
    let masked_ocr = serde_json::to_vec(&json!({
        "library_id": "isolated-lib",
        "index_generation": 3,
        "terms": ["quartz"],
        "candidate_ids": [{
            "asset_id": "asset-e",
            "version_id": "ver-5",
            "fields_mask": shiori_core::search::search_service::ALL_FIELDS_MASK
                & !(shiori_core::search::search_service::FIELD_OCR
                    | shiori_core::search::search_service::FIELD_OCR_CONTENT)
        }],
        "limit": 10
    }))
    .unwrap();
    let mut masked_line = masked_ocr;
    masked_line.push(b'\n');
    let response = tcp_exchange(&endpoint, &masked_line);
    assert_eq!(response["results"], json!([]));
    assert_eq!(response["total_matched"], json!(0));
    let title_only = serde_json::to_vec(&json!({
        "library_id": "isolated-lib",
        "index_generation": 3,
        "terms": ["quartz"],
        "candidate_ids": [{
            "asset_id": "asset-a",
            "version_id": "ver-1",
            "fields_mask": shiori_core::search::search_service::ALL_FIELDS_MASK
                & !shiori_core::search::search_service::FIELD_TITLE
        }],
        "limit": 10
    }))
    .unwrap();
    let mut title_line = title_only;
    title_line.push(b'\n');
    let response = tcp_exchange(&endpoint, &title_line);
    assert_eq!(response["total_matched"], json!(0));

    // Library/generation mismatch, malformed JSON and invalid request fields.
    for (body, expected) in [
        (
            serde_json::to_vec(&json!({
                "library_id": "other-lib",
                "index_generation": 3,
                "terms": ["quartz"],
                "candidate_ids": [],
                "limit": 10
            }))
            .unwrap(),
            "snapshot_stale",
        ),
        (
            serde_json::to_vec(&request(2, &["quartz"], &all_candidates, 10)).unwrap(),
            "snapshot_stale",
        ),
        (b"not-json".to_vec(), "invalid_request"),
        (
            serde_json::to_vec(&json!({
                "library_id": "isolated-lib",
                "index_generation": 3,
                "terms": ["quartz"],
                "candidate_ids": [],
                "limit": 10,
                "extra": true
            }))
            .unwrap(),
            "invalid_request",
        ),
        (
            serde_json::to_vec(&request(3, &["quartz"], &all_candidates, 0)).unwrap(),
            "invalid_request",
        ),
        (
            {
                let long_term =
                    "x".repeat(shiori_core::search::search_service::MAX_SERVICE_TERM_CHARS + 1);
                serde_json::to_vec(&request(3, &[long_term.as_str()], &all_candidates, 10)).unwrap()
            },
            "invalid_request",
        ),
    ] {
        let mut line = body;
        line.push(b'\n');
        let response = tcp_exchange(&endpoint, &line);
        assert_eq!(response["ok"], json!(false), "{response:?}");
        assert_eq!(response["error"]["code"], json!(expected), "{response:?}");
    }

    // Oversized request lines are rejected without panicking or echoing data.
    let mut oversized =
        vec![b' '; shiori_core::search::search_service::MAX_SERVICE_REQUEST_BYTES + 32];
    oversized.push(b'\n');
    let response = tcp_exchange(&endpoint, &oversized);
    assert_eq!(response["ok"], json!(false));
    assert_eq!(response["error"]["code"], json!("request_too_large"));

    // The service only reads the snapshot path: removing it returns a stable
    // unavailable error; corrupt content is unavailable; replacement with a
    // new generation is picked up without restarting.
    fs::remove_file(&snapshot_path).expect("remove snapshot");
    let mut line = serde_json::to_vec(&request(3, &["quartz"], &all_candidates, 10)).unwrap();
    line.push(b'\n');
    let response = tcp_exchange(&endpoint, &line);
    assert_eq!(response["ok"], json!(false));
    assert_eq!(response["error"]["code"], json!("snapshot_unavailable"));
    fs::write(&snapshot_path, b"{broken").expect("corrupt snapshot");
    let response = tcp_exchange(&endpoint, &line);
    assert_eq!(response["error"]["code"], json!("snapshot_unavailable"));
    let mut updated = snapshot.clone();
    updated.index_generation = 4;
    updated.documents[0].title = "Quartz Updated Title".to_string();
    fs::write(&snapshot_path, serde_json::to_vec(&updated).unwrap()).expect("replace snapshot");
    let mut line_new = serde_json::to_vec(&request(4, &["quartz"], &all_candidates, 10)).unwrap();
    line_new.push(b'\n');
    let response = tcp_exchange(&endpoint, &line_new);
    assert_eq!(response["ok"], json!(true), "{response:?}");
    assert_eq!(response["index_generation"], json!(4));
    let mut line_old = serde_json::to_vec(&request(3, &["quartz"], &all_candidates, 10)).unwrap();
    line_old.push(b'\n');
    let response = tcp_exchange(&endpoint, &line_old);
    assert_eq!(response["error"]["code"], json!("snapshot_stale"));

    // No extra files are written next to the snapshot.
    let mut entries: Vec<String> = fs::read_dir(&isolated)
        .expect("read isolated dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, vec!["snapshot.json"]);
    assert!(!isolated.join("catalog.db").exists());
    assert!(!isolated.join("blobs").exists());

    // Slow request lines hit the per-request deadline, receive a stable
    // timeout error, and release their connection slot for later requests.
    let address: SocketAddr = endpoint.parse().unwrap();
    let mut slow = TcpStream::connect(address).expect("connect slow client");
    slow.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    slow.write_all(b"{").unwrap();
    slow.flush().unwrap();
    let started = Instant::now();
    let mut slow_buf = [0u8; 2048];
    let read = slow.read(&mut slow_buf).unwrap_or(0);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1500),
        "timed out too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "timed out too late: {elapsed:?}"
    );
    assert!(read > 0, "timeout response must be sent when possible");
    let timeout_response: Value =
        serde_json::from_slice(&slow_buf[..read]).expect("timeout response JSON");
    assert_eq!(timeout_response["ok"], json!(false));
    assert_eq!(timeout_response["error"]["code"], json!("timeout"));
    drop(slow);
    let mut line = serde_json::to_vec(&request(4, &["quartz"], &all_candidates, 10)).unwrap();
    line.push(b'\n');
    let after_timeout = tcp_exchange(&endpoint, &line);
    assert_eq!(after_timeout["ok"], json!(true), "{after_timeout:?}");

    // Fill all connection slots with stalled clients, observe server_busy,
    // then confirm slots recover after the deadline.
    let mut stalled = Vec::new();
    for _ in 0..shiori_core::search::search_service::MAX_CONCURRENT_CONNECTIONS {
        let mut stream = TcpStream::connect(address).expect("connect stalled");
        stream.write_all(b"{").unwrap();
        stream.flush().unwrap();
        stalled.push(stream);
    }
    std::thread::sleep(Duration::from_millis(100));
    let mut busy = TcpStream::connect(address).expect("connect busy probe");
    busy.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    busy.write_all(&line).unwrap();
    busy.flush().unwrap();
    let mut busy_reader = BufReader::new(busy);
    let mut busy_line = String::new();
    busy_reader
        .read_line(&mut busy_line)
        .expect("busy response");
    let busy_response: Value = serde_json::from_str(busy_line.trim()).expect("busy JSON");
    assert_eq!(busy_response["error"]["code"], json!("server_busy"));
    let recovery_deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let probe = tcp_exchange(&endpoint, &line);
        if probe["ok"] == json!(true) {
            break;
        }
        assert!(
            Instant::now() < recovery_deadline,
            "connection slots did not recover: {probe:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(stalled);

    service.stop();
    assert!(
        !ready.exists(),
        "ready file must be removed on graceful stop"
    );
    assert!(
        TcpStream::connect(&endpoint).is_err(),
        "service must not accept after shutdown"
    );

    // Startup validation: non-loopback bind, missing snapshot, corrupt snapshot.
    let other_ready = tmp.path().join("invalid.ready");
    let mut non_loopback = SearchProc::spawn(&snapshot_path, &other_ready, "0.0.0.0:0");
    let status = non_loopback.child.wait_timeout_hack(Duration::from_secs(5));
    assert!(status.is_some_and(|status| !status.success()));
    let log = fs::read_to_string(&non_loopback.log).unwrap_or_default();
    assert!(log.contains("loopback"), "{log}");
    assert!(!other_ready.exists());
    let missing = tmp.path().join("missing.json");
    let mut missing_proc =
        SearchProc::spawn(&missing, &tmp.path().join("missing.ready"), "127.0.0.1:0");
    assert!(
        missing_proc
            .child
            .wait_timeout_hack(Duration::from_secs(5))
            .is_some_and(|status| !status.success())
    );
    let corrupt_path = tmp.path().join("corrupt.json");
    fs::write(&corrupt_path, b"not json").unwrap();
    let mut corrupt_proc = SearchProc::spawn(
        &corrupt_path,
        &tmp.path().join("corrupt.ready"),
        "127.0.0.1:0",
    );
    assert!(
        corrupt_proc
            .child
            .wait_timeout_hack(Duration::from_secs(5))
            .is_some_and(|status| !status.success())
    );
}

#[test]
fn search_service_parity_aliases_phrases_filenames_and_field_acl() {
    let mut ws = Workspace::start();
    for name in [
        "docs/phrase_one.md",
        "docs/phrase_two.md",
        "docs/alias.md",
        "docs/literal.md",
        "docs/body.md",
        "docs/field.md",
    ] {
        ws.write(name, b"# Doc\n\nplain body.\n");
    }
    let mut import_doc = |source: &str,
                          title: &str,
                          summary: &str,
                          description: &str,
                          tags: Vec<String>|
     -> String {
        let item = ImportManifestItem {
            source: source.to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some(title.to_string()),
                summary: Some(summary.to_string()),
                description: Some(description.to_string()),
                tags,
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: None,
        };
        ws.import_items(vec![item]).remove(0).0
    };
    let phrase_one = import_doc("docs/phrase_one.md", "Shared", "other", "other", vec![]);
    let phrase_two = import_doc(
        "docs/phrase_two.md",
        "Other",
        "shared ember",
        "other",
        vec![],
    );
    let alias = import_doc(
        "docs/alias.md",
        "Neutral",
        "neutral summary",
        "neutral description",
        vec!["向上爆发".to_string()],
    );
    let literal_exact = import_doc("docs/literal.md", "Markdown", "plain", "plain", vec![]);
    let literal_body = import_doc(
        "docs/body.md",
        "literal.md literal.md literal.md",
        "literal.md",
        "plain",
        vec![],
    );
    let field_asset = import_doc(
        "docs/field.md",
        "SecretTitleToken",
        "visiblefield",
        "field description",
        vec!["group-field".to_string()],
    );
    ws.wait_index_settled();

    let baseline_phrase = search_full(&mut ws.admin, "shared ember");
    assert_eq!(
        search_ids(&baseline_phrase),
        vec![phrase_two.clone(), phrase_one.clone()]
    );
    let baseline_alias = search_full(&mut ws.admin, "upward burst");
    assert!(search_ids(&baseline_alias).contains(&alias));
    let baseline_filename = search_full(&mut ws.admin, "literal.md");
    assert_eq!(baseline_filename.items[0].asset_id, literal_exact);
    assert!(search_ids(&baseline_filename).contains(&literal_body));

    let (_sid, mut field_session) = ws.issue_session("field-acl-agent", CapabilityTier::ReadOnly);
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "field-acl-agent".to_string(),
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
        .expect("allow all fields");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "field-acl-agent".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["title".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny title");
    ws.wait_index_settled();
    let baseline_hidden = search_full(&mut field_session, "SecretTitleToken");
    assert!(search_ids(&baseline_hidden).is_empty());
    let baseline_visible = search_full(&mut field_session, "visiblefield");
    assert_eq!(search_ids(&baseline_visible), vec![field_asset.clone()]);

    ws.admin.admin_search_service_sync(None).expect("sync");
    let ready = ws._tmp.path().join("search-parity.ready");
    let (mut service, endpoint) = SearchProc::start(&ws.snapshot_path(), &ready);
    ws.set_service(true, Some(&endpoint));

    let phrase = search_full(&mut ws.admin, "shared ember");
    assert_eq!(search_ids(&phrase), search_ids(&baseline_phrase));
    assert_service_used(&phrase);
    let alias_result = search_full(&mut ws.admin, "upward burst");
    assert_eq!(search_ids(&alias_result), search_ids(&baseline_alias));
    assert_service_used(&alias_result);
    let filename = search_full(&mut ws.admin, "literal.md");
    assert_eq!(search_ids(&filename), search_ids(&baseline_filename));
    assert_eq!(filename.items[0].asset_id, literal_exact);
    assert_service_used(&filename);

    // Hidden title must not participate in service scoring either: the
    // service returns no match and stays on the used path.
    let hidden = search_full(&mut field_session, "SecretTitleToken");
    assert!(search_ids(&hidden).is_empty());
    assert_service_used(&hidden);
    let visible = search_full(&mut field_session, "visiblefield");
    assert_eq!(search_ids(&visible), vec![field_asset.clone()]);
    assert_service_used(&visible);
    let admin_hidden = search_full(&mut ws.admin, "SecretTitleToken");
    assert_eq!(search_ids(&admin_hidden), vec![field_asset]);
    assert_service_used(&admin_hidden);

    service.stop();
    assert!(!ready.exists(), "ready file must be cleaned on shutdown");
}

#[test]
fn search_service_large_result_truncation_falls_back_with_parity() {
    let mut ws = Workspace::start();
    // Keep derived consumption paused so importing 201 fixtures does not
    // spend the test budget on background preview/index work; lexical search
    // and snapshot materialization fall back to authoritative metadata.
    ws.admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let mut items = Vec::new();
    for index in 0..201 {
        let relative = format!("bulk/doc_{index:03}.bin");
        ws.write(&relative, b"opaque");
        items.push(ImportManifestItem {
            source: relative,
            files: None,
            metadata: Some(MetadataFields {
                title: Some(format!("Bulk {index}")),
                summary: Some("bulkneedle summary".to_string()),
                description: Some(format!("bulkneedle description {index}")),
                tags: vec!["bulk".to_string()],
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: None,
        });
    }
    for chunk in items.chunks(100) {
        ws.import_items(chunk.to_vec());
    }

    let baseline = search_full(&mut ws.admin, "bulkneedle");
    assert_eq!(baseline.items.len(), 50);

    ws.admin.admin_search_service_sync(None).expect("sync");
    let ready = ws._tmp.path().join("search-large.ready");
    let (mut service, endpoint) = SearchProc::start(&ws.snapshot_path(), &ready);
    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some(endpoint.clone()),
            },
            None,
        )
        .expect("enable service");
    let result = search_full(&mut ws.admin, "bulkneedle");
    assert_eq!(search_ids(&result), search_ids(&baseline));
    assert_eq!(result.has_more, baseline.has_more);
    assert_eq!(result.truncated, baseline.truncated);
    assert_eq!(result.truncation_reasons, baseline.truncation_reasons);
    assert_service_fallback(&result, Some("truncated"));

    service.stop();
    assert!(!ready.exists(), "ready file must be cleaned on shutdown");
}

#[test]
fn search_service_rechecks_non_loopback_endpoint_at_use_and_after_restore() {
    let mut ws = Workspace::start_with_envs(&[("SHIORI_ALLOW_REMOTE_SEARCH_SERVICE", "1")]);
    let (a, _a_v) = ws.import_sample(SampleCode::A, "Zephyr Alpha", "zephyr alpha", &["group-a"]);
    ws.wait_index_settled();
    let baseline = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&baseline), vec![a.clone()]);

    ws.admin
        .admin_search_service_set(
            &SearchServiceSetParams {
                enabled: true,
                endpoint: Some("192.0.2.10:9000".to_string()),
            },
            None,
        )
        .expect("set remote endpoint while allowed");
    // Restart Core without the explicit switch; the stored non-loopback
    // endpoint must be rejected before any connection attempt.
    ws.restart();
    let blocked = search_full(&mut ws.admin, "zephyr");
    assert_eq!(search_ids(&blocked), vec![a.clone()]);
    assert_service_fallback(&blocked, Some("endpoint_not_allowed"));
    let sync_error = expect_api_error(ws.admin.admin_search_service_sync(None));
    assert_eq!(sync_error.code, ErrorCode::InvalidRequest);
    assert_eq!(sync_error.details["reason"], json!("non_loopback_endpoint"));

    // The restored library keeps the setting but rechecks the current switch.
    let backup_dir = ws._tmp.path().join("remote-backup");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    let restored = ws._tmp.path().join("remote-restored");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore");
    assert_eq!(restore.library_id, backup.library_id);
    ws.stop();
    let restored_runtime = ws._tmp.path().join("remote-runtime");
    let restored_log = ws._tmp.path().join("remote-core.log");
    let envs = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
    ];
    let mut restored_proc = CoreProc::spawn(&restored, &restored_runtime, &restored_log, &envs);
    let mut restored_admin = restored_proc.wait_ready();
    wait_admin_index_settled(&mut restored_admin);
    let status = restored_admin
        .admin_search_service_get()
        .expect("restored status");
    assert!(status.enabled);
    assert_eq!(status.endpoint.as_deref(), Some("192.0.2.10:9000"));
    let restored_result = search_full(&mut restored_admin, "zephyr");
    assert_eq!(search_ids(&restored_result), vec![a]);
    assert_service_fallback(&restored_result, Some("endpoint_not_allowed"));
    let sync_error = expect_api_error(restored_admin.admin_search_service_sync(None));
    assert_eq!(sync_error.code, ErrorCode::InvalidRequest);
    assert_eq!(sync_error.details["reason"], json!("non_loopback_endpoint"));
    restored_proc.stop();
}

trait ChildWaitTimeout {
    fn wait_timeout_hack(&mut self, timeout: Duration) -> Option<std::process::ExitStatus>;
}

impl ChildWaitTimeout for Child {
    fn wait_timeout_hack(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.try_wait().expect("try_wait") {
                return Some(status);
            }
            if Instant::now() >= deadline {
                let _ = self.kill();
                let _ = self.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
