use super::*;

pub(crate) const TEST_CLOCK: &str = "2026-12-24T12:00:00Z";

pub(crate) struct SearchProc {
    pub(crate) child: Child,
    pub(crate) ready: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) finished: bool,
}

impl SearchProc {
    pub(crate) fn spawn(snapshot: &Path, ready: &Path, listen: &str) -> Self {
        let log = ready.with_extension("log");
        let file = File::create(&log).expect("create search log");
        let err_file = file.try_clone().expect("clone log");
        let child = Command::new(shiori_testkit::shiori_search_bin!())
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

    pub(crate) fn start(snapshot: &Path, ready: &Path) -> (Self, String) {
        let mut proc = Self::spawn(snapshot, ready, "127.0.0.1:0");
        let endpoint = proc.wait_ready();
        (proc, endpoint)
    }

    pub(crate) fn wait_ready(&mut self) -> String {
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

    pub(crate) fn stop(&mut self) {
        if self.finished {
            return;
        }
        // Closing stdin requests a cross-platform graceful shutdown and
        // ready-file cleanup; SIGTERM remains available on Unix.
        drop(self.child.stdin.take());
        let deadline = Instant::now() + shiori_testkit::wait::stop_timeout();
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

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) proc: Option<CoreServer>,
    pub(crate) admin: ApiClient,
}

impl Workspace {
    pub(crate) fn start() -> Self {
        Self::start_with_envs(&[])
    }

    pub(crate) fn start_with_envs(extra_envs: &[(&str, &str)]) -> Self {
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
        let mut proc = CoreServer::spawn(
            &shiori_testkit::shiori_core_bin!(),
            &library,
            &runtime,
            &log,
            &envs,
        );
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

    pub(crate) fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write import file");
    }

    pub(crate) fn snapshot_path(&self) -> PathBuf {
        self.library
            .join("derived")
            .join("search_service")
            .join("snapshot.json")
    }

    pub(crate) fn root_id(&mut self) -> String {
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

    pub(crate) fn wait_job(&mut self, job_id: &str) -> JobView {
        shiori_testkit::wait::wait_job_terminal(&mut self.admin, job_id)
    }

    pub(crate) fn import_items(&mut self, items: Vec<ImportManifestItem>) -> Vec<(String, String)> {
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

    pub(crate) fn import_sample(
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

    pub(crate) fn import_document(
        &mut self,
        source: &str,
        title: &str,
        summary: &str,
    ) -> (String, String) {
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
    pub(crate) fn wait_index_settled(&mut self) {
        self.wait_index_settled_for(Duration::from_secs(20));
    }

    pub(crate) fn wait_index_settled_for(&mut self, timeout: Duration) {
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

    pub(crate) fn issue_session(
        &mut self,
        principal_id: &str,
        tier: CapabilityTier,
    ) -> (String, ApiClient) {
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

    pub(crate) fn set_service(&mut self, enabled: bool, endpoint: Option<&str>) {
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

    pub(crate) fn stop(&mut self) {
        if let Some(proc) = self.proc.as_mut() {
            proc.stop();
        }
    }

    pub(crate) fn restart(&mut self) {
        self.stop();
        let log = self._tmp.path().join("core-restart.log");
        let envs = [
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
        ];
        let mut proc = CoreServer::spawn(
            &shiori_testkit::shiori_core_bin!(),
            &self.library,
            &self.runtime,
            &log,
            &envs,
        );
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

pub(crate) fn wait_admin_index_settled(admin: &mut ApiClient) {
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

pub(crate) fn search_full(client: &mut ApiClient, query: &str) -> SearchResult {
    client
        .assets_search(&SearchParams {
            query: Some(query.to_string()),
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("search")
}

pub(crate) fn search_paged(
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

pub(crate) fn search_ids(result: &SearchResult) -> Vec<String> {
    result
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect()
}

pub(crate) fn assert_service_used(result: &SearchResult) {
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

pub(crate) fn assert_service_fallback(result: &SearchResult, expected_reason: Option<&str>) {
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

pub(crate) fn tcp_exchange(endpoint: &str, request_line: &[u8]) -> Value {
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
pub(crate) enum FakeBehavior {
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

pub(crate) struct FakeService {
    pub(crate) endpoint: String,
    pub(crate) requests: Arc<Mutex<Vec<Value>>>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) handle: Option<std::thread::JoinHandle<()>>,
}

impl FakeService {
    pub(crate) fn start(behavior: FakeBehavior) -> Self {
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

    pub(crate) fn requests(&self) -> Vec<Value> {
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

pub(crate) fn handle_fake(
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

pub(crate) fn free_loopback_endpoint() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind free port");
    listener.local_addr().expect("addr").to_string()
}

pub(crate) fn single_structure() -> FrameStructureSpec {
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

pub(crate) trait ChildWaitTimeout {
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
