//! Shared helpers for phase 7 historical-upgrade and joint acceptance tests.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use tempfile::TempDir;

pub const TEST_CLOCK: &str = "2026-12-24T12:00:00Z";
pub const SERIES: &str = "series-r7";
pub const AI_PRINCIPAL: &str = "ai-scout";
pub const TENANT_A: &str = "tenant-a";
pub const TENANT_B: &str = "tenant-b";

const MEDIA_FPS: u32 = 25;
const MEDIA_FRAMES: usize = 100;
const MEDIA_WIDTH: u32 = 16;
const MEDIA_HEIGHT: u32 = 16;
const MEDIA_AUDIO_MS: u64 = 4_000;

pub fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

pub fn base_envs() -> Vec<(String, String)> {
    vec![
        ("SHIORI_ALLOW_TEST_FAULTS".to_string(), "1".to_string()),
        (
            "SHIORI_TEST_CLOCK_RFC3339".to_string(),
            TEST_CLOCK.to_string(),
        ),
    ]
}

pub struct CoreProc {
    child: Child,
    pub runtime: PathBuf,
    pub log: PathBuf,
    finished: bool,
}

impl CoreProc {
    pub fn start(
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(String, String)],
    ) -> (Self, ApiClient) {
        let log_file = File::create(log).expect("create core log");
        let err_file = log_file.try_clone().expect("clone core log");
        let mut command = Command::new(core_bin());
        command
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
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
        let deadline = Instant::now() + Duration::from_secs(20);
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

    pub fn wait_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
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

    pub fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(12);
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

    pub fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finished = true;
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

pub struct Workspace {
    _tmp: Option<TempDir>,
    pub base_dir: PathBuf,
    pub library: PathBuf,
    pub runtime: PathBuf,
    pub log: PathBuf,
    pub root: PathBuf,
    pub envs: Vec<(String, String)>,
    pub proc: Option<CoreProc>,
    pub admin: ApiClient,
}

impl Workspace {
    pub fn start() -> Self {
        Self::start_env(&[])
    }

    pub fn start_env(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_dir = tmp.path().to_path_buf();
        let library = base_dir.join("library");
        let runtime = base_dir.join("runtime");
        let log = base_dir.join("core.log");
        let root = base_dir.join("import-root");
        fs::create_dir_all(&root).expect("import root");
        let mut envs = base_envs();
        for (key, value) in extra_envs {
            envs.push(((*key).to_string(), (*value).to_string()));
        }
        let (proc, admin) = CoreProc::start(&library, &runtime, &log, &envs);
        Self {
            _tmp: Some(tmp),
            base_dir,
            library,
            runtime,
            log,
            root,
            envs,
            proc: Some(proc),
            admin,
        }
    }

    /// Starts a Core on a library prepared by the test (for example a
    /// historical fixture). The caller keeps `tmp` alive while this workspace
    /// is in use.
    pub fn start_historical(
        tmp: TempDir,
        schema_version: u32,
    ) -> (Self, shiori_core::test_support::HistoricalLibrary) {
        let base_dir = tmp.path().to_path_buf();
        let library = base_dir.join("library");
        let seed = shiori_core::test_support::create_historical_library(&library, schema_version)
            .expect("create historical library");
        let runtime = base_dir.join("runtime");
        let log = base_dir.join("core.log");
        let root = base_dir.join("import-root");
        fs::create_dir_all(&root).expect("import root");
        let envs = base_envs();
        let (proc, admin) = CoreProc::start(&library, &runtime, &log, &envs);
        (
            Self {
                _tmp: Some(tmp),
                base_dir,
                library,
                runtime,
                log,
                root,
                envs,
                proc: Some(proc),
                admin,
            },
            seed,
        )
    }

    /// Attaches to an already-created library/runtime (for example a restored
    /// backup path). The caller owns any temporary directory holding the paths.
    pub fn attach(
        base_dir: &Path,
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(String, String)],
    ) -> Self {
        let root = base_dir.join("attached-root");
        fs::create_dir_all(&root).expect("attached root");
        let (proc, admin) = CoreProc::start(library, runtime, log, envs);
        Self {
            _tmp: None,
            base_dir: base_dir.to_path_buf(),
            library: library.to_path_buf(),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            root,
            envs: envs.to_vec(),
            proc: Some(proc),
            admin,
        }
    }

    pub fn tmp_path(&self, name: &str) -> PathBuf {
        self.base_dir.join(name)
    }

    pub fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write root file");
    }

    pub fn add_root(&mut self) -> String {
        let root_path = fs::canonicalize(&self.root)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| self.root.to_string_lossy().into_owned());
        let existing = self.admin.admin_import_root_list().expect("list roots");
        if let Some(root) = existing
            .roots
            .iter()
            .find(|root| root.path == root_path || root.path == self.root.to_string_lossy())
        {
            return root.root_id.clone();
        }
        self.admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.root.to_string_lossy().into_owned(),
                    label: Some("phase7".to_string()),
                },
                None,
            )
            .expect("add root")
            .root
            .root_id
    }

    pub fn plan(&mut self, items: Vec<ImportManifestItem>) -> ImportPlanResult {
        let root_id = self.add_root();
        self.admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest { items },
                    preview_options: None,
                },
                None,
            )
            .expect("plan")
    }

    pub fn commit_plan(&mut self, plan: &ImportPlanResult) -> JobView {
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id.clone(),
                },
                None,
            )
            .expect("commit");
        wait_job(&mut self.admin, &commit.job_id)
    }

    pub fn import_items(&mut self, items: Vec<ImportManifestItem>) -> Vec<(String, String)> {
        let plan = self.plan(items);
        assert_eq!(plan.failure_count, 0, "plan failures: {plan:?}");
        let job = self.commit_plan(&plan);
        assert_eq!(job.status, JobStatus::Succeeded, "commit job: {job:?}");
        let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
            panic!("expected import_commit result");
        };
        commit
            .items
            .iter()
            .map(|item| {
                (
                    item.asset_id.clone().expect("asset id"),
                    item.version_id.clone().expect("version id"),
                )
            })
            .collect()
    }

    pub fn import_one(&mut self, item: ImportManifestItem) -> (String, String) {
        self.import_items(vec![item])
            .into_iter()
            .next()
            .expect("one imported item")
    }

    pub fn get_asset(&mut self, asset_id: &str) -> AssetView {
        self.admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.to_string(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .expect("assets get")
            .items
            .into_iter()
            .next()
            .expect("item")
            .asset
            .expect("asset")
    }

    pub fn issue_session(
        &mut self,
        kind: PrincipalKind,
        principal_id: &str,
        tier: CapabilityTier,
        adapter: &str,
    ) -> (String, String, ApiClient) {
        issue_session(
            &mut self.admin,
            &self.runtime,
            kind,
            principal_id,
            tier,
            adapter,
        )
    }

    pub fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }

    pub fn kill(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.kill();
        }
    }

    pub fn restart(&mut self) {
        self.stop();
        let (proc, admin) = CoreProc::start(&self.library, &self.runtime, &self.log, &self.envs);
        self.proc = Some(proc);
        self.admin = admin;
    }

    pub fn set_env(&mut self, key: &str, value: Option<&str>) {
        self.envs.retain(|(existing, _)| existing != key);
        if let Some(value) = value {
            self.envs.push((key.to_string(), value.to_string()));
        }
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn issue_session(
    admin: &mut ApiClient,
    runtime: &Path,
    kind: PrincipalKind,
    principal_id: &str,
    tier: CapabilityTier,
    adapter: &str,
) -> (String, String, ApiClient) {
    let issued = admin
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
    let client = ApiClient::connect_data(runtime, issued.token.clone()).expect("data client");
    (issued.session.session_id, issued.token, client)
}

pub fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    wait_job_timeout(admin, job_id, Duration::from_secs(45))
}

pub fn wait_job_timeout(admin: &mut ApiClient, job_id: &str, timeout: Duration) -> JobView {
    let deadline = Instant::now() + timeout;
    loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            return job;
        }
        assert!(
            Instant::now() < deadline,
            "job {job_id} did not finish in time: {job:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn wait_until<T>(label: &str, timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "condition not reached: {label}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

pub fn open_db(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

pub fn metadata_fields(
    title: &str,
    summary: &str,
    description: &str,
    series: &str,
    tags: &[&str],
) -> MetadataFields {
    MetadataFields {
        title: Some(title.to_string()),
        summary: Some(summary.to_string()),
        description: Some(description.to_string()),
        category: Some("特效".to_string()),
        series: Some(series.to_string()),
        tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        ..MetadataFields::default()
    }
}

pub fn item(source: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

pub fn item_with(
    source: &str,
    placement: Option<&str>,
    metadata: Option<MetadataFields>,
    frame_structure: Option<FrameStructureSpec>,
    files: Option<Vec<FileSpec>>,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files,
        metadata,
        placement: placement.map(|path| Placement {
            path: path.to_string(),
        }),
        frame_structure,
    }
}

pub fn file_spec(role: FileRole, source: &str, name: Option<&str>) -> FileSpec {
    FileSpec {
        role,
        source: source.to_string(),
        name: name.map(str::to_string),
    }
}

pub fn grid_frame_structure(
    columns: u32,
    rows: u32,
    cell: [u32; 2],
    frames: Vec<&str>,
    fps: f64,
    loop_play: bool,
    empty_keys: Option<Vec<&str>>,
) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns,
            rows,
            origin: [0, 0],
            cell,
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: empty_keys.map(|keys| keys.into_iter().map(str::to_string).collect()),
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: frames.into_iter().map(str::to_string).collect(),
            fps: Some(fps),
            frame_durations_ms: None,
            loop_play,
            pivot: None,
        }]),
    }
}

pub fn single_structure() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    }
}

pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width * height * 4) as usize);
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(rgba).expect("png data");
    }
    output
}

pub fn seeded_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for (index, chunk) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (index as u32) % width;
        let y = (index as u32) / width;
        let seed32 = u32::from(seed);
        chunk[0] = (x.wrapping_mul(17).wrapping_add(seed32) % 256) as u8;
        chunk[1] = (y.wrapping_mul(23).wrapping_add(seed32) % 256) as u8;
        chunk[2] = 128u8.wrapping_add(seed);
        chunk[3] = if (x + y + seed32).is_multiple_of(7) {
            0
        } else {
            255
        };
    }
    encode_png(width, height, &rgba)
}

pub fn texture_png(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for (index, chunk) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (index as u32) % width;
        let y = (index as u32) / width;
        chunk[0] = (x * 17 % 256) as u8;
        chunk[1] = (y * 23 % 256) as u8;
        chunk[2] = 128;
        chunk[3] = if (x + y).is_multiple_of(5) { 0 } else { 255 };
    }
    encode_png(width, height, &rgba)
}

// ---------------------------------------------------------------------------
// Provider stub
// ---------------------------------------------------------------------------

pub struct ProviderStub {
    pub endpoint: String,
    calls: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ProviderStub {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_calls = Arc::clone(&calls);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let calls = Arc::clone(&thread_calls);
                        std::thread::spawn(move || handle_provider_request(stream, &calls));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint: format!("http://{addr}"),
            calls,
            stop,
            handle: Some(handle),
        }
    }

    pub fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }

    pub fn calls_with_task(&self, task: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some(task))
            .count()
    }

    pub fn calls_with_task_model(&self, task: &str, model: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| {
                call.get("task_kind").and_then(Value::as_str) == Some(task)
                    && call.get("model").and_then(Value::as_str) == Some(model)
            })
            .count()
    }
}

impl Drop for ProviderStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn write_http(stream: &mut TcpStream, status: u16, body: &[u8]) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn handle_provider_request(mut stream: TcpStream, calls: &Arc<Mutex<Vec<Value>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                    header_end = position + 4;
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let header_text = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let content_length = header_text
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            if key.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while raw.len() < header_end + content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&chunk[..read]),
            Err(_) => return,
        }
    }
    let body = &raw[header_end..raw.len().min(header_end + content_length)];
    let request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    calls.lock().unwrap().push(request.clone());
    let task_kind = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let input = request.get("input").cloned().unwrap_or_else(|| json!({}));
    let response = match task_kind {
        "transcription" => transcription_response(&input),
        "ocr" => ocr_response(&input),
        "visual_embedding" => embedding_response(&input, 12),
        "text_embedding" | "query_embedding" => embedding_response(&input, 8),
        "semantic_analysis" => json!({
            "summary": "stub semantic summary",
            "description": "stub semantic description",
            "tags": ["stub"],
            "applicable_scenes": [],
            "confidence": 0.9,
        }),
        "multimodal_rerank" => {
            let count = input
                .get("frames")
                .and_then(Value::as_array)
                .map(|frames| frames.len())
                .unwrap_or(0);
            json!({ "scores": vec![0.5f64; count] })
        }
        _ => json!({ "embedding": [1.0, 0.0, 0.0, 0.0] }),
    };
    let bytes = serde_json::to_vec(&response).unwrap();
    let _ = write_http(&mut stream, 200, &bytes);
}

fn decode_base64(value: &Value, field: &str) -> Vec<u8> {
    value
        .get(field)
        .and_then(Value::as_str)
        .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
        .unwrap_or_default()
}

fn analyze_wav(bytes: &[u8]) -> (u32, Vec<i16>) {
    let mut sample_rate = 16_000u32;
    let mut offset = 12usize;
    let mut data = Vec::new();
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let payload = offset + 8;
        if id == b"fmt " && payload + 16 <= bytes.len() {
            sample_rate = u32::from_le_bytes([
                bytes[payload + 4],
                bytes[payload + 5],
                bytes[payload + 6],
                bytes[payload + 7],
            ]);
        } else if id == b"data" {
            let end = payload.saturating_add(size).min(bytes.len());
            data = bytes[payload..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|chunk| i16::from_le_bytes(*chunk))
                .collect();
            break;
        }
        offset = payload.saturating_add(size + (size % 2));
    }
    (sample_rate, data)
}

fn transcription_response(input: &Value) -> Value {
    let wav = decode_base64(input, "audio_base64");
    let (sample_rate, samples) = analyze_wav(&wav);
    let chunk_start = input.get("start_ms").and_then(Value::as_u64).unwrap_or(0);
    let chunk_end = input.get("end_ms").and_then(Value::as_u64).unwrap_or(0);
    let expected_duration = input
        .get("duration_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if expected_duration != chunk_end.saturating_sub(chunk_start) {
        return json!({"segments": []});
    }
    let window = (sample_rate as usize * 50 / 1000).max(1);
    let mut spans: Vec<(u64, u64, f64)> = Vec::new();
    let mut index = 0usize;
    while index < samples.len() {
        let end = (index + window).min(samples.len());
        let slice = &samples[index..end];
        let sum_sq: f64 = slice.iter().map(|value| f64::from(*value).powi(2)).sum();
        let rms = (sum_sq / slice.len().max(1) as f64).sqrt();
        if rms > 1000.0 {
            let mut crossings = 0usize;
            let mut previous = slice[0] >= 0;
            for sample in slice.iter().skip(1) {
                let positive = *sample >= 0;
                if positive != previous {
                    crossings += 1;
                }
                previous = positive;
            }
            let duration_s = slice.len() as f64 / f64::from(sample_rate);
            let freq = if duration_s > 0.0 {
                crossings as f64 / (2.0 * duration_s)
            } else {
                0.0
            };
            let start_ms = chunk_start + (index as u64 * 1000 / u64::from(sample_rate));
            let end_ms = chunk_start + (end as u64 * 1000 / u64::from(sample_rate));
            spans.push((start_ms, end_ms, freq));
        }
        index = end;
    }
    let mut merged: Vec<(u64, u64, f64)> = Vec::new();
    for (start, end, freq) in spans {
        if let Some(last) = merged.last_mut()
            && start <= last.1.saturating_add(60)
        {
            last.1 = last.1.max(end);
            last.2 = last.2.max(freq);
            continue;
        }
        merged.push((start, end, freq));
    }
    let segments: Vec<Value> = merged
        .into_iter()
        .filter(|(start, end, _)| end > start && *end <= chunk_end)
        .map(|(start, end, freq)| {
            let word = if (250.0..=1200.0).contains(&freq) {
                "orchid"
            } else {
                "signal"
            };
            json!({"start_ms": start, "end_ms": end, "text": word})
        })
        .collect();
    json!({"language": "en", "segments": segments})
}

fn decode_png_input(input: &Value) -> Option<shiori_core::preview::media::DecodedPixels> {
    let bytes = decode_base64(input, "image_base64");
    shiori_core::preview::media::decode_png_bytes(&bytes).ok()
}

fn ocr_response(input: &Value) -> Value {
    let frame_key = input.get("frame_key").and_then(Value::as_str).unwrap_or("");
    let regions = if let Some(pixels) = decode_png_input(input) {
        let first = &pixels.rgba[0..3];
        if first[0] < 50 && first[1] < 60 && first[2] > 200 {
            vec![json!({
                "text": "signboard",
                "region": {"x": 0, "y": 0, "width": pixels.width, "height": pixels.height},
                "confidence": 0.92,
            })]
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    json!({"frame_key": frame_key, "regions": regions})
}

fn embedding_response(input: &Value, dimensions: usize) -> Value {
    let mut vector = vec![0.0f64; dimensions];
    if let Some(pixels) = decode_png_input(input) {
        let idx = |x: u32, y: u32| -> [u8; 3] {
            let offset = ((y * pixels.width + x) * 4) as usize;
            [
                pixels.rgba[offset],
                pixels.rgba[offset + 1],
                pixels.rgba[offset + 2],
            ]
        };
        let first = idx(0, 0);
        let last = idx(
            pixels.width.saturating_sub(1),
            pixels.height.saturating_sub(1),
        );
        let center = idx(pixels.width / 2, pixels.height / 2);
        let values = [first, last, center, [128, 128, 128]];
        for (slot, point) in values.iter().enumerate() {
            if slot * 3 + 2 < dimensions {
                vector[slot * 3] = f64::from(point[0]) / 255.0;
                vector[slot * 3 + 1] = f64::from(point[1]) / 255.0;
                vector[slot * 3 + 2] = f64::from(point[2]) / 255.0;
            }
        }
    } else if let Some(text) = input.get("text").and_then(Value::as_str) {
        for (index, byte) in text.bytes().enumerate().take(dimensions) {
            vector[index] = f64::from(byte) / 255.0;
        }
    }
    json!({"embedding": vector})
}

// ---------------------------------------------------------------------------
// Synthetic timed media
// ---------------------------------------------------------------------------

pub fn which(name: &str) -> bool {
    let file_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(&file_name).is_file()))
        .unwrap_or(false)
}

pub fn ffmpeg_tools_available() -> bool {
    which("ffmpeg") && which("ffprobe")
}

pub fn require_ffmpeg_or_skip(context: &str) -> bool {
    if ffmpeg_tools_available() {
        return true;
    }
    if std::env::var("SHIORI_REQUIRE_FFMPEG_TESTS").ok().as_deref() == Some("1") {
        panic!("SHIORI_REQUIRE_FFMPEG_TESTS=1 but ffmpeg/ffprobe are unavailable: {context}");
    }
    eprintln!("SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable context={context}");
    false
}

fn write_wav(path: &Path, sample_rate: u32, duration_ms: u64, bursts: &[(u64, u64, f64)]) {
    let total = (u64::from(sample_rate) * duration_ms / 1000) as usize;
    let mut samples = Vec::with_capacity(total);
    for index in 0..total {
        let ms = index as f64 * 1000.0 / f64::from(sample_rate);
        let mut value = 0.0f64;
        for (start_ms, end_ms, freq) in bursts {
            if ms >= *start_ms as f64 && ms < *end_ms as f64 {
                let t = index as f64 / f64::from(sample_rate);
                value = (2.0 * std::f64::consts::PI * freq * t).sin() * 0.38;
            }
        }
        samples.push((value * 32767.0) as i16);
    }
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn media_frame_pixels(index: usize) -> Vec<u8> {
    let scene = (20..40).contains(&index) || (60..80).contains(&index);
    let mut pixels = Vec::with_capacity((MEDIA_WIDTH * MEDIA_HEIGHT * 4) as usize);
    if scene {
        for position in 0..(MEDIA_WIDTH * MEDIA_HEIGHT) {
            if position == 0 {
                pixels.extend_from_slice(&[10, 20, 250, 255]);
            } else {
                pixels.extend_from_slice(&[180, 40, 40, 255]);
            }
        }
    } else {
        let color = if index < 20 {
            [10u8, 10, 10, 255]
        } else if (40..60).contains(&index) {
            [10, 180, 10, 255]
        } else if (80..100).contains(&index) {
            [200, 200, 10, 255]
        } else {
            [30, 60, 90, 255]
        };
        for _ in 0..(MEDIA_WIDTH * MEDIA_HEIGHT) {
            pixels.extend_from_slice(&color);
        }
    }
    pixels
}

pub fn generate_av_clip(video_path: &Path, audio_bursts: &[(u64, u64, f64)]) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = video_path.with_extension("raw");
    let wav_path = video_path.with_extension("wav");
    let mut raw = Vec::with_capacity(MEDIA_FRAMES * (MEDIA_WIDTH * MEDIA_HEIGHT * 4) as usize);
    for index in 0..MEDIA_FRAMES {
        raw.extend_from_slice(&media_frame_pixels(index));
    }
    fs::write(&raw_path, &raw).unwrap();
    write_wav(&wav_path, 16_000, MEDIA_AUDIO_MS, audio_bursts);
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
        ])
        .arg(format!("{MEDIA_WIDTH}x{MEDIA_HEIGHT}"))
        .args(["-r"])
        .arg(MEDIA_FPS.to_string())
        .arg("-i")
        .arg(&raw_path)
        .arg("-i")
        .arg(&wav_path)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "ffv1",
            "-pix_fmt",
            "rgba",
            "-c:a",
            "pcm_s16le",
            "-t",
        ])
        .arg(format!("{:.3}", MEDIA_AUDIO_MS as f64 / 1000.0))
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode AV clip");
    let _ = fs::remove_file(&raw_path);
    let _ = fs::remove_file(&wav_path);
}

pub fn sidecar_srt(first: &str, second: &str) -> String {
    format!(
        "1\n00:00:00,500 --> 00:00:01,200\n{first}\n\n2\n00:00:02,500 --> 00:00:03,100\n{second}\n"
    )
}

pub const MEDIA_AUDIO_MS_TOTAL: u64 = MEDIA_AUDIO_MS;

// ---------------------------------------------------------------------------
// Model fixtures
// ---------------------------------------------------------------------------

pub fn gltf_json_fixture(texture_path: &str) -> String {
    let mut positions = Vec::new();
    for point in [
        [-1.0f32, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
    ] {
        for value in point {
            positions.extend_from_slice(&value.to_le_bytes());
        }
    }
    let mut indices = Vec::new();
    for index in [0u16, 1, 2, 0, 2, 3] {
        indices.extend_from_slice(&index.to_le_bytes());
    }
    let mut buffer = Vec::new();
    buffer.extend_from_slice(&positions);
    let indices_offset = buffer.len();
    buffer.extend_from_slice(&indices);
    let data_uri = format!(
        "data:application/octet-stream;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&buffer)
    );
    serde_json::to_string_pretty(&json!({
        "asset": {"version": "2.0", "generator": "shiori-test"},
        "scene": 0,
        "scenes": [{"name": "hero_scene", "nodes": [0, 1]}],
        "nodes": [
            {"name": "hero", "mesh": 0},
            {"name": "hero_copy", "mesh": 0, "translation": [2.0, 0.0, 0.0]}
        ],
        "meshes": [{
            "name": "hero_quad",
            "primitives": [{
                "attributes": {"POSITION": 0},
                "indices": 1,
                "material": 0,
                "mode": 4
            }]
        }],
        "materials": [{
            "name": "hero_mat",
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.9, 0.5, 0.2, 1.0],
                "baseColorTexture": {"index": 0}
            }
        }],
        "textures": [{"name": "hero_texture", "source": 0}],
        "images": [{"name": "hero_tex", "uri": texture_path}],
        "buffers": [{"uri": data_uri, "byteLength": buffer.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": positions.len()},
            {"buffer": 0, "byteOffset": indices_offset, "byteLength": indices.len()}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ]
    }))
    .unwrap()
}

pub fn spine_fixture_json() -> String {
    serde_json::to_string_pretty(&json!({
        "skeleton": {"hash": "spinehash123", "spine": "4.2.00"},
        "bones": [
            {"name": "root"},
            {"name": "hip", "parent": "root", "x": 0, "y": 0}
        ],
        "slots": [
            {"name": "body", "bone": "hip", "attachment": "body"},
            {"name": "cape", "bone": "hip", "attachment": "cape"}
        ],
        "skins": [
            {
                "name": "default",
                "attachments": {
                    "body": {"body": {"type": "region", "path": "body", "x": 0, "y": 0}},
                    "cape": {"cape": {"type": "region", "path": "cape"}}
                }
            },
            {
                "name": "alt",
                "attachments": {
                    "body": {"body": {"type": "region", "path": "body_alt"}}
                }
            }
        ],
        "animations": {
            "idle": {"bones": {"hip": {"rotate": [{"time": 0, "angle": 0}]}}},
            "walk": {
                "bones": {"hip": {"translate": [{"time": 0, "x": 0, "y": 0}]}},
                "slots": {"body": {"attachment": [{"time": 0, "name": "body"}]}}
            }
        }
    }))
    .unwrap()
}

pub const SPINE_ATLAS_FIXTURE: &str = "page1.png
size: 64, 32
format: RGBA8888
filter: Nearest, Nearest
repeat: none
body
  rotate: false
  xy: 0, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0
cape
  rotate: false
  xy: 32, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0

page2.png
size: 64, 32
format: RGBA8888
filter: Nearest, Nearest
repeat: none
cape
  rotate: false
  xy: 0, 0
  size: 16, 16
  orig: 16, 16
  offset: 0, 0
body_alt
  rotate: false
  xy: 16, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0
";

// ---------------------------------------------------------------------------
// Analysis, rights and access helpers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn configure_provider(
    admin: &mut ApiClient,
    provider_id: &str,
    endpoint: &str,
    model: &str,
    version: &str,
    capabilities: Vec<TaskKind>,
    cost_cents_per_call: u64,
    deployment: AnalysisProviderDeployment,
) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: provider_id.to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: endpoint.to_string(),
                model: model.to_string(),
                version: version.to_string(),
                capabilities,
                cost_cents_per_call,
                api_key_env: None,
                enabled: Some(true),
                deployment,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set analysis provider");
}

pub fn set_policy(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    provider_id: &str,
    outbound_authorized: bool,
) {
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some(provider_id.to_string()),
                outbound_authorized,
            },
            None,
        )
        .expect("set analysis policy");
}

pub fn submit_batch(admin: &mut ApiClient, task_kind: TaskKind, asset_ids: Vec<String>) -> String {
    admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind,
                asset_ids: Some(asset_ids),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(false),
            },
            None,
        )
        .expect("batch submit")
        .job_id
}

pub fn rights_update(known: bool, value: Option<&str>) -> RightsFieldUpdate {
    RightsFieldUpdate {
        known,
        value: value.map(str::to_string),
    }
}

pub fn revise_rights(
    admin: &mut ApiClient,
    asset_id: &str,
    expected_revision: u64,
    updates: &[(&str, RightsFieldUpdate)],
) -> RightsView {
    let mut map = BTreeMap::new();
    for (field, update) in updates {
        map.insert((*field).to_string(), update.clone());
    }
    admin
        .admin_rights_revise(
            &AdminRightsReviseParams {
                asset_id: asset_id.to_string(),
                expected_revision,
                updates: map,
                reason: Some("phase7".to_string()),
            },
            None,
        )
        .expect("rights revise")
}

#[allow(clippy::too_many_arguments)]
pub fn access_rule_params(
    principal_kind: PrincipalKind,
    principal_id: &str,
    effect: AccessEffect,
    resource_scope: AccessResourceScope,
    asset_ids: Option<&[String]>,
    field_scope: AccessFieldScope,
    fields: Option<&[&str]>,
    collection_scope: AccessCollectionScope,
    collection_ids: Option<&[String]>,
) -> AccessRuleSetParams {
    AccessRuleSetParams {
        rule_id: None,
        expected_revision: None,
        principal_kind,
        principal_id: principal_id.to_string(),
        effect,
        resource_scope,
        asset_ids: asset_ids.map(|items| items.to_vec()),
        placement_prefix: None,
        field_scope,
        fields: fields.map(|items| items.iter().map(|item| (*item).to_string()).collect()),
        collection_scope,
        collection_ids: collection_ids.map(|items| items.to_vec()),
    }
}

pub fn allow_assets_with_fields(
    admin: &mut ApiClient,
    principal_id: &str,
    asset_ids: &[String],
    fields: &[&str],
) -> AccessRuleSetResult {
    admin
        .admin_access_rule_set(
            &access_rule_params(
                PrincipalKind::Ai,
                principal_id,
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(asset_ids),
                AccessFieldScope::Names,
                Some(fields),
                AccessCollectionScope::All,
                None,
            ),
            None,
        )
        .expect("set access rule")
}

pub fn wait_search(admin: &mut ApiClient, query: &str, filters: SearchFilters) -> SearchResult {
    wait_until("search results", Duration::from_secs(20), || {
        let result = admin
            .assets_search(&SearchParams {
                query: Some(query.to_string()),
                filters: filters.clone(),
                limit: Some(50),
                cursor: None,
                preview: None,
                result_level: None,
            })
            .ok()?;
        if result.items.is_empty() {
            None
        } else {
            Some(result)
        }
    })
}

pub fn wait_search_ids(
    admin: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    expected: &[&str],
) -> SearchResult {
    wait_until(
        "search contains expected assets",
        Duration::from_secs(20),
        || {
            let result = match admin.assets_search(&SearchParams {
                query: query.map(str::to_string),
                filters: filters.clone(),
                limit: Some(50),
                cursor: None,
                preview: None,
                result_level: None,
            }) {
                Ok(result) => result,
                Err(error) => {
                    panic!("search failed while waiting: {error:?}");
                }
            };
            let ids: Vec<&str> = result
                .items
                .iter()
                .map(|card| card.asset_id.as_str())
                .collect();
            if expected.iter().all(|id| ids.contains(id)) {
                Some(result)
            } else {
                None
            }
        },
    )
}

pub fn wait_media_index(
    admin: &mut ApiClient,
    asset_id: &str,
    version_id: &str,
    timeout: Duration,
) -> JobView {
    wait_until("media index job", timeout, || {
        let inspect = admin
            .content_inspect(&ContentInspectParams {
                asset_id: asset_id.to_string(),
                version_id: Some(version_id.to_string()),
                include_units: None,
                units_limit: None,
                units_cursor: None,
            })
            .ok()?;
        if let Some(index) = &inspect.timed_index
            && index.version_id == version_id
            && matches!(index.status.as_str(), "done" | "partial" | "failed")
            && let Some(job_id) = &index.job_id
        {
            let job = admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.clone(),
                })
                .ok()?;
            if job.status.is_terminal() {
                return Some(job);
            }
        }
        None
    })
}

pub fn content_units_for(
    admin: &mut ApiClient,
    asset_id: &str,
    kind: Option<&str>,
) -> Vec<ContentUnitView> {
    let mut items = Vec::new();
    let mut cursor = None;
    loop {
        let page = admin
            .content_units(&ContentUnitsParams {
                asset_id: asset_id.to_string(),
                version_id: None,
                kind: kind.map(str::to_string),
                limit: Some(200),
                cursor,
            })
            .expect("content units");
        items.extend(page.items);
        if !page.has_more {
            return items;
        }
        cursor = page.next_cursor;
    }
}

pub fn approval_free_metadata_patch(summary: &str) -> MetadataPatch {
    MetadataPatch {
        summary: Some(summary.to_string()),
        ..MetadataPatch::default()
    }
}

pub fn read_events(client: &mut ApiClient, after_seq: u64) -> (Vec<Event>, u64, u64, u64, bool) {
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
        let epoch = page.stream_epoch;
        let gap = page.gap;
        let next = page.next_seq;
        let has_more = page.has_more;
        all.extend(page.events);
        cursor = next;
        if !has_more {
            return (all, cursor, latest, epoch, gap);
        }
    }
}

pub fn latest_event_seq(client: &mut ApiClient) -> u64 {
    client
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("events bounds")
        .latest_seq
}

pub fn authority_fingerprint(conn: &Connection, asset_ids: &[String]) -> Value {
    let mut assets = Vec::new();
    let mut versions = Vec::new();
    let mut file_refs = Vec::new();
    for asset_id in asset_ids {
        let row: Value = conn
            .query_row(
                "SELECT asset_id, lifecycle, current_version_id, metadata_revision,
                        title, summary, description, category, series,
                        applicable_scenes_json, avoid_scenes_json, notes, tags_json
                 FROM assets WHERE asset_id = ?1",
                rusqlite::params![asset_id],
                |row| {
                    Ok(json!({
                        "asset_id": row.get::<_, String>(0)?,
                        "lifecycle": row.get::<_, String>(1)?,
                        "current_version_id": row.get::<_, Option<String>>(2)?,
                        "metadata_revision": row.get::<_, i64>(3)?,
                        "title": row.get::<_, Option<String>>(4)?,
                        "summary": row.get::<_, Option<String>>(5)?,
                        "description": row.get::<_, Option<String>>(6)?,
                        "category": row.get::<_, Option<String>>(7)?,
                        "series": row.get::<_, Option<String>>(8)?,
                        "applicable_scenes_json": row.get::<_, String>(9)?,
                        "avoid_scenes_json": row.get::<_, String>(10)?,
                        "notes": row.get::<_, Option<String>>(11)?,
                        "tags_json": row.get::<_, String>(12)?,
                    }))
                },
            )
            .expect("asset fingerprint");
        assets.push(row);
        let version_rows: Vec<Value> = {
            let mut statement = conn
                .prepare(
                    "SELECT version_id, version_number, origin, technical_facts_json,
                            frame_map_json, sequences_json, default_sequence,
                            frame_structure_summary_json
                     FROM asset_versions WHERE asset_id = ?1 ORDER BY version_number",
                )
                .expect("prepare versions");
            statement
                .query_map(rusqlite::params![asset_id], |row| {
                    Ok(json!({
                        "version_id": row.get::<_, String>(0)?,
                        "version_number": row.get::<_, i64>(1)?,
                        "origin": row.get::<_, String>(2)?,
                        "technical_facts_json": row.get::<_, String>(3)?,
                        "frame_map_json": row.get::<_, String>(4)?,
                        "sequences_json": row.get::<_, String>(5)?,
                        "default_sequence": row.get::<_, Option<String>>(6)?,
                        "frame_structure_summary_json": row.get::<_, String>(7)?,
                    }))
                })
                .expect("version query")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("versions")
        };
        versions.extend(version_rows);
        let refs: Vec<Value> = {
            let mut statement = conn
                .prepare(
                    "SELECT r.version_id, r.role, r.ordinal, r.position, r.name, r.mime,
                            r.blob_sha256, r.size_bytes
                     FROM version_file_refs r
                     JOIN asset_versions v ON v.version_id = r.version_id
                     WHERE v.asset_id = ?1 ORDER BY r.version_id, r.role, r.ordinal",
                )
                .expect("prepare refs");
            statement
                .query_map(rusqlite::params![asset_id], |row| {
                    Ok(json!({
                        "version_id": row.get::<_, String>(0)?,
                        "role": row.get::<_, String>(1)?,
                        "ordinal": row.get::<_, i64>(2)?,
                        "position": row.get::<_, i64>(3)?,
                        "name": row.get::<_, String>(4)?,
                        "mime": row.get::<_, String>(5)?,
                        "blob_sha256": row.get::<_, String>(6)?,
                        "size_bytes": row.get::<_, i64>(7)?,
                    }))
                })
                .expect("refs query")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("refs")
        };
        file_refs.extend(refs);
    }
    json!({
        "assets": assets,
        "versions": versions,
        "file_refs": file_refs,
    })
}
