//! Phase 5.2B integration tests: schema v20, media index checkpoints,
//! subtitles/transcription/OCR units, timed search/find_similar, audition,
//! transcription locality/coverage/failures and version isolation.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::*;
use tempfile::TempDir;

const TEST_CLOCK: &str = "2026-12-24T12:00:00Z";
const FPS: u32 = 25;
const FRAMES: usize = 100;
const WIDTH: u32 = 16;
const HEIGHT: u32 = 16;
const AUDIO_MS: u64 = 4_000;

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
    fn start(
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
        let deadline = Instant::now() + Duration::from_secs(10);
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    root: PathBuf,
    envs: Vec<(String, String)>,
    proc: Option<CoreProc>,
    admin: ApiClient,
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
        let root = tmp.path().join("import-root");
        fs::create_dir_all(&root).expect("import root");
        let mut envs: Vec<(String, String)> = vec![
            ("SHIORI_ALLOW_TEST_FAULTS".to_string(), "1".to_string()),
            (
                "SHIORI_TEST_CLOCK_RFC3339".to_string(),
                TEST_CLOCK.to_string(),
            ),
        ];
        for (key, value) in extra_envs {
            envs.push(((*key).to_string(), (*value).to_string()));
        }
        let borrowed: Vec<(&str, &str)> = envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreProc::start(&library, &runtime, &log, &borrowed);
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            root,
            envs,
            proc: Some(proc),
            admin,
        }
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }

    fn restart(&mut self) {
        self.stop();
        let borrowed: Vec<(&str, &str)> = self
            .envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreProc::start(&self.library, &self.runtime, &self.log, &borrowed);
        self.proc = Some(proc);
        self.admin = admin;
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write root file");
    }

    fn add_root(&mut self) -> String {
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
                    label: Some("phase5_2b".to_string()),
                },
                None,
            )
            .expect("add root")
            .root
            .root_id
    }

    fn plan(&mut self, items: Vec<ImportManifestItem>) -> ImportPlanResult {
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

    fn commit_plan(&mut self, plan: &ImportPlanResult) -> JobView {
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id.clone(),
                },
                None,
            )
            .expect("commit");
        self.wait_job(&commit.job_id)
    }

    fn import_items(&mut self, items: Vec<ImportManifestItem>) -> Vec<(String, String)> {
        let plan = self.plan(items);
        assert_eq!(plan.failure_count, 0, "plan: {plan:?}");
        let job = self.commit_plan(&plan);
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
            panic!("expected import commit");
        };
        commit
            .items
            .iter()
            .map(|item| {
                (
                    item.asset_id.clone().expect("asset_id"),
                    item.version_id.clone().expect("version_id"),
                )
            })
            .collect()
    }

    fn wait_job(&mut self, job_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.to_string(),
                })
                .expect("job");
            if job.status.is_terminal() {
                return job;
            }
            if Instant::now() >= deadline {
                panic!("job {job_id} did not finish: {:?}", job.status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_media_index(&mut self, asset_id: &str, version_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let list = self
                .admin
                .jobs_list(&JobsListParams {
                    kind: Some(JobKind::MediaIndex),
                    limit: Some(50),
                    ..Default::default()
                })
                .expect("jobs list");
            for summary in &list.jobs {
                let job = self
                    .admin
                    .jobs_get(&GetJobParams {
                        job_id: summary.job_id.clone(),
                    })
                    .expect("jobs get");
                if let Some(JobResult::MediaIndex(result)) = &job.result
                    && result.asset_id == asset_id
                    && result.version_id == version_id
                    && job.status.is_terminal()
                {
                    return job;
                }
                if !job.status.is_terminal()
                    && let Some(JobResult::MediaIndex(_)) = &job.result
                {
                    continue;
                }
            }
            let inspect = self
                .admin
                .content_inspect(&ContentInspectParams {
                    asset_id: asset_id.to_string(),
                    version_id: Some(version_id.to_string()),
                    include_units: None,
                    units_limit: None,
                    units_cursor: None,
                })
                .expect("inspect for media index wait");
            if let Some(index) = &inspect.timed_index
                && index.version_id == version_id
                && matches!(index.status.as_str(), "done" | "partial" | "failed")
                && let Some(job_id) = &index.job_id
            {
                let job = self
                    .admin
                    .jobs_get(&GetJobParams {
                        job_id: job_id.clone(),
                    })
                    .expect("jobs get by state");
                if job.status.is_terminal() {
                    return job;
                }
            }
            if Instant::now() >= deadline {
                let log = fs::read_to_string(&self.log).unwrap_or_default();
                panic!("media index job for {asset_id} did not finish; log tail: {log}");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn configure_stub_provider(
        &mut self,
        stub: &ProviderStub,
        deployment: AnalysisProviderDeployment,
        local: Vec<TaskKind>,
    ) {
        self.admin
            .analysis_provider_set(
                &SetAnalysisProviderParams {
                    provider_id: "stub".to_string(),
                    kind: AnalysisProviderKind::HttpJson,
                    endpoint: stub.endpoint.clone(),
                    model: "stub-model".to_string(),
                    version: "v1".to_string(),
                    capabilities: vec![
                        TaskKind::Transcription,
                        TaskKind::VisualEmbedding,
                        TaskKind::Ocr,
                    ],
                    cost_cents_per_call: 0,
                    api_key_env: None,
                    enabled: Some(true),
                    deployment,
                    local_capabilities: local,
                    shared_image_text_space: false,
                },
                Some("provider-stub"),
            )
            .expect("set provider");
        for task in [
            TaskKind::Transcription,
            TaskKind::VisualEmbedding,
            TaskKind::Ocr,
        ] {
            self.admin
                .analysis_policy_set(
                    &AnalysisPolicy {
                        task_kind: task,
                        enabled: true,
                        trigger: AnalysisTrigger::Manual,
                        windows: None,
                        provider_id: Some("stub".to_string()),
                        outbound_authorized: true,
                    },
                    Some(&format!("policy-{}-{:?}", task.as_str(), deployment)),
                )
                .expect("set policy");
        }
    }

    fn run_batch(&mut self, task: TaskKind, asset_id: &str) -> JobView {
        let submit = self
            .admin
            .analysis_batch_submit(
                &AnalysisBatchParams {
                    task_kind: task,
                    asset_ids: Some(vec![asset_id.to_string()]),
                    asset_class: None,
                    collection_id: None,
                    retry_failed: None,
                },
                None,
            )
            .expect("submit batch");
        self.wait_job(&submit.job_id)
    }
}

fn item(source: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn which(name: &str) -> bool {
    let file_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(&file_name).is_file()))
        .unwrap_or(false)
}

fn ffmpeg_tools_available() -> bool {
    which("ffmpeg") && which("ffprobe")
}

fn require_ffmpeg_or_skip(context: &str) -> bool {
    if ffmpeg_tools_available() {
        return true;
    }
    if std::env::var("SHIORI_REQUIRE_FFMPEG_TESTS").ok().as_deref() == Some("1") {
        panic!("SHIORI_REQUIRE_FFMPEG_TESTS=1 but ffmpeg/ffprobe are unavailable: {context}");
    }
    eprintln!("SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable context={context}");
    false
}

// ---------------------------------------------------------------------------
// Synthetic media
// ---------------------------------------------------------------------------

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

fn frame_pixels(index: usize) -> Vec<u8> {
    let scene = (20..40).contains(&index) || (60..80).contains(&index);
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    if scene {
        for position in 0..(WIDTH * HEIGHT) {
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
        for _ in 0..(WIDTH * HEIGHT) {
            pixels.extend_from_slice(&color);
        }
    }
    pixels
}

fn generate_av_clip(video_path: &Path, audio_bursts: &[(u64, u64, f64)]) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = video_path.with_extension("raw");
    let wav_path = video_path.with_extension("wav");
    let mut raw = Vec::with_capacity(FRAMES * (WIDTH * HEIGHT * 4) as usize);
    for index in 0..FRAMES {
        raw.extend_from_slice(&frame_pixels(index));
    }
    fs::write(&raw_path, &raw).unwrap();
    write_wav(&wav_path, 16_000, AUDIO_MS, audio_bursts);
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
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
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
        .arg(format!("{:.3}", AUDIO_MS as f64 / 1000.0))
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode AV clip");
    let _ = fs::remove_file(&raw_path);
    let _ = fs::remove_file(&wav_path);
}

fn generate_silent_clip(video_path: &Path, frames: usize) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = video_path.with_extension("raw");
    let mut raw = Vec::with_capacity(frames * (WIDTH * HEIGHT * 4) as usize);
    for index in 0..frames {
        raw.extend_from_slice(&frame_pixels(index % FRAMES));
    }
    fs::write(&raw_path, &raw).unwrap();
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
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
        .arg("-i")
        .arg(&raw_path)
        .args(["-c:v", "ffv1", "-pix_fmt", "rgba"])
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode silent clip");
    let _ = fs::remove_file(&raw_path);
}

fn sidecar_srt(first: &str, second: &str) -> String {
    format!(
        "1\n00:00:00,500 --> 00:00:01,200\n{first}\n\n2\n00:00:02,500 --> 00:00:03,100\n{second}\n"
    )
}

// ---------------------------------------------------------------------------
// Provider stub
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum StubMode {
    Normal,
    Raw(Value),
    Status(u16),
    Slow(u64),
}

struct ProviderStub {
    endpoint: String,
    calls: Arc<Mutex<Vec<Value>>>,
    mode: Arc<Mutex<StubMode>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ProviderStub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mode = Arc::new(Mutex::new(StubMode::Normal));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_calls = Arc::clone(&calls);
        let thread_mode = Arc::clone(&mode);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let calls = Arc::clone(&thread_calls);
                        let mode = Arc::clone(&thread_mode);
                        std::thread::spawn(move || handle_provider_request(stream, &calls, &mode));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint: format!("http://{}", addr),
            calls,
            mode,
            stop,
            handle: Some(handle),
        }
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }

    fn set_mode(&self, mode: StubMode) {
        *self.mode.lock().unwrap() = mode;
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

fn handle_provider_request(
    mut stream: TcpStream,
    calls: &Arc<Mutex<Vec<Value>>>,
    mode: &Arc<Mutex<StubMode>>,
) {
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
    let current = mode.lock().unwrap().clone();
    match current {
        StubMode::Slow(ms) => {
            std::thread::sleep(Duration::from_millis(ms));
        }
        StubMode::Status(code) => {
            let _ = write_http(&mut stream, code, b"{}");
            return;
        }
        StubMode::Raw(value) => {
            let bytes = serde_json::to_vec(&value).unwrap();
            let _ = write_http(&mut stream, 200, &bytes);
            return;
        }
        StubMode::Normal => {}
    }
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
            "tags": ["stub"],
        }),
        _ => json!({"embedding": [1.0, 0.0, 0.0, 0.0]}),
    };
    let bytes = serde_json::to_vec(&response).unwrap();
    let _ = write_http(&mut stream, 200, &bytes);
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
    // Merge adjacent active windows into continuous spans.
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
// Helpers for tests
// ---------------------------------------------------------------------------

fn asset_for_version<'a>(items: &'a [SearchCard], version_id: &str) -> Option<&'a SearchCard> {
    items.iter().find(|card| card.version_id == version_id)
}

fn ocr_active_units(inspect: &ContentInspectResult) -> u32 {
    inspect
        .units_summary
        .kinds
        .get("ocr_frame")
        .copied()
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn schema_v19_to_v20_preserves_analysis_and_adds_transcription() {
    let mut ws = Workspace::start();
    ws.admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::Ocr,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: None,
                outbound_authorized: true,
            },
            Some("ocr-policy-before"),
        )
        .expect("set ocr policy");
    let policies_before = ws.admin.analysis_policy_list().expect("policy list");
    assert!(
        policies_before
            .policies
            .iter()
            .any(|policy| policy.task_kind == TaskKind::Transcription)
    );
    ws.stop();

    // Simulate a v19 library: remove the v20 migration marker, derived media
    // index state and the new transcription policy row.
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute_batch(
            "INSERT INTO analysis_units(
                unit_id, task_kind, asset_id, version_id, input_digest, trigger, status,
                created_at, updated_at
             ) VALUES (50, 'text_embedding', 'a', 'v', 'digest', 'manual', 'queued', 't', 't');
             DELETE FROM analysis_units WHERE unit_id = 50;
             DROP TABLE IF EXISTS media_index_state;
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DELETE FROM schema_migrations WHERE version IN (20, 21, 22, 23);",
        )
        .unwrap();
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(19);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    ws.restart();
    let info = ws.admin.admin_server_info().expect("info after migration");
    assert_eq!(info.server.library_schema_version, 23);
    let policies = ws.admin.analysis_policy_list().expect("policies");
    let ocr = policies
        .policies
        .iter()
        .find(|policy| policy.task_kind == TaskKind::Ocr)
        .expect("ocr policy preserved");
    assert!(ocr.enabled);
    assert!(ocr.outbound_authorized);
    let transcription = policies
        .policies
        .iter()
        .find(|policy| policy.task_kind == TaskKind::Transcription)
        .expect("transcription policy seeded");
    assert!(!transcription.enabled);
    assert_eq!(transcription.trigger, AnalysisTrigger::Manual);
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v19-to-v23-")),
        "{backups:?}"
    );
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('media_index_state')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 9);
        let sequence: i64 = db
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM sqlite_sequence WHERE name = 'analysis_units'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            sequence >= 50,
            "analysis_units AUTOINCREMENT sequence was not preserved: {sequence}"
        );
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

    // Provider set accepts transcription and rejects unsupported switch tasks.
    let stub = ProviderStub::start();
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let switch_error = expect_api_error(ws.admin.analysis_switch_preview(&AnalysisSwitchParams {
        targets: vec![AnalysisSwitchTarget {
            task_kind: TaskKind::Transcription,
            provider_id: "stub".to_string(),
        }],
        asset_ids: None,
        asset_class: None,
        collection_id: None,
        retry_failed: None,
    }));
    assert_eq!(switch_error.code, ErrorCode::InvalidRequest);
    assert_eq!(switch_error.details["reason"], json!("unsupported_task"));
    let activate_error = expect_api_error(ws.admin.analysis_switch_activate(
        &AnalysisSwitchActivateParams {
            task_kind: TaskKind::Transcription,
            provider_id: "stub".to_string(),
            expected_generation: None,
            allow_partial: None,
        },
        Some("activate-transcription"),
    ));
    assert_eq!(activate_error.code, ErrorCode::InvalidRequest);
    assert_eq!(activate_error.details["reason"], json!("unsupported_task"));

    // Backup v20 validation and negative checks for the new table/policy.
    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("good").to_string_lossy().into_owned(),
            },
            Some("backup-v20"),
        )
        .expect("create backup");
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("verify");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.library_schema_version, Some(23));

    let missing_table = ws._tmp.path().join("bad-v20-table");
    copy_dir_recursive(Path::new(&backup.path), &missing_table);
    {
        let db = Connection::open(missing_table.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE media_index_state;").unwrap();
    }
    let verify_table = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_table.to_string_lossy().into_owned(),
        })
        .expect("verify missing table");
    assert!(!verify_table.valid);
    assert!(
        verify_table
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("schema v20")
                        && detail.contains("media_index_state"))),
        "{verify_table:?}"
    );

    let missing_policy = ws._tmp.path().join("bad-v20-policy");
    copy_dir_recursive(Path::new(&backup.path), &missing_policy);
    {
        let db = Connection::open(missing_policy.join("catalog.db")).unwrap();
        db.execute_batch("DELETE FROM analysis_policies WHERE task_kind = 'transcription';")
            .unwrap();
    }
    let verify_policy = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_policy.to_string_lossy().into_owned(),
        })
        .expect("verify missing policy");
    assert!(!verify_policy.valid);
    assert!(
        verify_policy
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("analysis_policies.transcription"))),
        "{verify_policy:?}"
    );

    let bad_restore = ws._tmp.path().join("bad-v20-restore");
    copy_dir_recursive(Path::new(&backup.path), &bad_restore);
    {
        let db = Connection::open(bad_restore.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE media_index_state;").unwrap();
    }
    let restore_error = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: bad_restore.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-v20-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-v20"),
        ),
    );
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("backup_path"));
    let reason = restore_error.details["reason"].as_str().unwrap_or("");
    assert!(
        reason == "backup_invalid" || reason == "backup_inconsistent",
        "{restore_error:?}"
    );
    let restore_detail = serde_json::to_string(&restore_error.details).unwrap_or_default();
    assert!(
        restore_detail.contains("schema v20") && restore_detail.contains("media_index_state"),
        "{restore_error:?}"
    );

    let restore_target = ws._tmp.path().join("restored-v20");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v20"),
        )
        .expect("restore");
    assert_eq!(restore.library_schema_version, 23);
    assert!(restore.derived_cleared);
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM media_index_state", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
        let policy: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'transcription'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(policy, 1);
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let dst_path = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path);
        } else {
            fs::copy(entry.path(), dst_path).unwrap();
        }
    }
}

fn timed_export_spec(start_ms: u64, end_ms: u64) -> ExportSpec {
    ExportSpec {
        mode: Some(ExportMode::TimedFrames),
        format: Some(ExportFormat::Png),
        selection: None,
        timed: Some(TimedSamplingSpec {
            track_id: None,
            start_ms,
            end_ms,
            sample_rate_hz: Rational::new(24, 1),
            playback_fps: None,
        }),
    }
}

#[test]
fn media_index_subtitles_transcription_ocr_search_audition_and_version_isolation() {
    if !require_ffmpeg_or_skip("phase5_2b media test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start();
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(0),
                max_concurrency: Some(4),
            },
            Some("settings-fast"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());

    let clip_path = ws.root.join("media/clip.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0), (1600, 2400, 660.0)]);
    ws.write(
        "media/clip.srt",
        sidecar_srt("lantern in the mist", "another lantern").as_bytes(),
    );
    let silent_path = ws.root.join("media/silent.mkv");
    generate_silent_clip(&silent_path, 25);
    let wav_path = ws.root.join("media/audio.wav");
    write_wav(
        &wav_path,
        16_000,
        2_000,
        &[(0, 600, 440.0), (1000, 1600, 660.0)],
    );

    let ids = ws.import_items(vec![
        ImportManifestItem {
            source: "media/clip.mkv".to_string(),
            files: Some(vec![FileSpec {
                role: FileRole::Subtitle,
                source: "media/clip.srt".to_string(),
                name: None,
            }]),
            metadata: None,
            placement: None,
            frame_structure: None,
        },
        item("media/silent.mkv"),
        item("media/audio.wav"),
    ]);
    let (asset_id, version_id) = ids[0].clone();
    let (silent_id, silent_version) = ids[1].clone();
    let (audio_id, _) = ids[2].clone();

    let index_job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(index_job.status, JobStatus::Succeeded, "{index_job:?}");
    let JobResult::MediaIndex(index_result) = index_job.result.expect("index result") else {
        panic!("expected media index result");
    };
    assert_eq!(index_result.status, "done", "{index_result:?}");
    assert!(!index_result.tool_missing);
    assert!(
        index_result
            .stages
            .iter()
            .any(|stage| stage.stage == "subtitles_sidecar")
    );
    assert!(
        index_result
            .stages
            .iter()
            .any(|stage| stage.stage == "frames")
    );
    assert!(!index_result.checkpoints.is_empty());

    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(50),
            units_cursor: None,
        })
        .expect("inspect clip");
    assert_eq!(inspect.timed_index.as_ref().unwrap().status, "done");
    assert_eq!(inspect.tracks.len(), 2);
    assert_eq!(inspect.units_summary.kinds.get("subtitle_cue"), Some(&2));
    let preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("timeline preview");
    let timeline = preview.timed.expect("timed timeline");
    assert_eq!(timeline.audition_via, "content.audition");
    assert!(timeline.timed_index.is_some());
    assert!(
        timeline
            .unit_counts
            .iter()
            .any(|count| count.kind == "subtitle_cue" && count.count == 2)
    );

    // Subtitle search returns two timed locations.
    let subtitle_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("subtitle search");
    let card = asset_for_version(&subtitle_search.items, &version_id).expect("video card");
    let subtitle_matches: Vec<&TimedMatch> = card
        .timed_matches
        .iter()
        .filter(|item| item.hit_basis == TimedHitBasis::Subtitle)
        .collect();
    assert!(subtitle_matches.len() >= 2, "{card:?}");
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
    let locations = card.content_locations.as_ref().expect("locations");
    assert!(
        locations
            .iter()
            .filter(|location| location.kind == "subtitle_cue")
            .count()
            >= 2
    );
    assert!(locations.iter().all(|location| location.start_ms.is_some()));

    // Transcription batch derives transcript_segment units from decoded audio.
    let transcription_job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(
        transcription_job.status,
        JobStatus::Succeeded,
        "{transcription_job:?}"
    );
    let JobResult::AnalysisBatch(batch) = transcription_job.result.expect("batch result") else {
        panic!("expected analysis batch");
    };
    assert_eq!(batch.task_kind, TaskKind::Transcription);
    assert!(
        batch.items.iter().all(|item| item.status == "succeeded"),
        "{batch:?}"
    );
    let transcription_calls: Vec<Value> = stub
        .calls()
        .into_iter()
        .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some("transcription"))
        .collect();
    assert_eq!(transcription_calls.len(), 1);
    let input = &transcription_calls[0]["input"];
    assert_eq!(input["track_id"], json!("a0"));
    assert_eq!(input["start_ms"], json!(0));
    assert_eq!(input["end_ms"], json!(AUDIO_MS));
    assert_eq!(input["duration_ms"], json!(AUDIO_MS));
    assert_eq!(input["mime"], json!("audio/wav"));
    assert!(!decode_base64(input, "audio_base64").is_empty());
    assert!(
        input["source_digest"]
            .as_str()
            .is_some_and(|sha| sha.len() == 64)
    );

    // OCR and visual embedding batches operate on sampled media frames.
    let ocr_job = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_job.status, JobStatus::Succeeded, "{ocr_job:?}");
    let visual_job = ws.run_batch(TaskKind::VisualEmbedding, &asset_id);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");

    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect after analysis");
    assert!(
        inspect
            .units_summary
            .kinds
            .get("transcript_segment")
            .copied()
            .unwrap_or(0)
            >= 2
    );
    assert!(ocr_active_units(&inspect) >= 2);
    let units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("transcript_segment".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("transcript units");
    assert!(
        units
            .items
            .iter()
            .any(|unit| unit.start_ms == Some(0) && unit.end_ms == Some(800))
    );
    assert!(
        units
            .items
            .iter()
            .any(|unit| unit.start_ms == Some(1600) && unit.end_ms == Some(2400))
    );
    let ocr_units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("ocr_frame".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("ocr units");
    assert!(
        ocr_units
            .items
            .iter()
            .all(|unit| unit.locator.get("frame_key").is_some())
    );
    let ocr_in_ranges = ocr_units.items.iter().any(|unit| {
        unit.start_ms
            .is_some_and(|start| (800..1600).contains(&start))
    }) && ocr_units.items.iter().any(|unit| {
        unit.start_ms
            .is_some_and(|start| (2400..3200).contains(&start))
    });
    assert!(ocr_in_ranges, "{ocr_units:?}");

    // Transcript search returns two timed segments from the decoded audio.
    let transcript_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("transcript search");
    let card = asset_for_version(&transcript_search.items, &version_id).expect("video card");
    let transcript_matches: Vec<&TimedMatch> = card
        .timed_matches
        .iter()
        .filter(|item| item.hit_basis == TimedHitBasis::Transcript)
        .collect();
    assert!(transcript_matches.len() >= 2, "{card:?}");
    assert!(
        transcript_matches
            .iter()
            .any(|item| item.track_id == "a0" && item.start_ms <= 100 && item.end_ms >= 700)
    );
    assert!(
        transcript_matches
            .iter()
            .any(|item| item.track_id == "a0" && item.start_ms >= 1550 && item.end_ms <= 2450)
    );

    // OCR search matches signboard frames in both scene intervals.
    let ocr_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("ocr search");
    let card = asset_for_version(&ocr_search.items, &version_id).expect("video card");
    let ocr_matches: Vec<&TimedMatch> = card
        .timed_matches
        .iter()
        .filter(|item| item.hit_basis == TimedHitBasis::Ocr)
        .collect();
    assert!(ocr_matches.len() >= 2, "{card:?}");
    assert!(ocr_matches.iter().any(|item| item.end_ms <= 1700));
    assert!(ocr_matches.iter().any(|item| item.start_ms >= 2400));

    // Audition clip generation, caching and bounds.
    let audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1500),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(true),
        })
        .expect("audition");
    assert_eq!(audition.track_id, "a0");
    assert_eq!(audition.format, "wav");
    assert_eq!(audition.mime, "audio/wav");
    assert_eq!(audition.start_ms, 0);
    assert_eq!(audition.end_ms, 1500);
    assert_eq!(audition.duration_ms, 1500);
    assert!(audition.byte_length > 44);
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(audition.data_base64.as_deref().expect("audition data"))
        .unwrap();
    assert_eq!(&decoded[0..4], b"RIFF");
    assert_eq!(decoded.len() as u64, audition.byte_length);
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&decoded),
        audition.sha256
    );
    let audition_again = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1500),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition cached");
    assert_eq!(audition_again.cache_key, audition.cache_key);
    assert_eq!(audition_again.sha256, audition.sha256);
    assert!(audition_again.data_base64.is_none());
    let out_of_range = expect_api_error(ws.admin.content_audition(&ContentAuditionParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        start_ms: 3_900,
        end_ms: Some(4_500),
        duration_ms: None,
        sample_rate_hz: None,
        channels: None,
        inline: None,
    }));
    assert_eq!(out_of_range.code, ErrorCode::InvalidRequest);
    assert_eq!(out_of_range.details["reason"], json!("out_of_range"));
    let silent_audition = expect_api_error(ws.admin.content_audition(&ContentAuditionParams {
        asset_id: silent_id.clone(),
        version_id: None,
        track_id: None,
        start_ms: 0,
        end_ms: Some(500),
        duration_ms: None,
        sample_rate_hz: None,
        channels: None,
        inline: None,
    }));
    assert_eq!(silent_audition.code, ErrorCode::UnsupportedType);
    assert_eq!(silent_audition.details["reason"], json!("no_audio_track"));

    // Pure audio asset: transcription and audition work without video.
    let audio_job = ws.run_batch(TaskKind::Transcription, &audio_id);
    assert_eq!(audio_job.status, JobStatus::Succeeded, "{audio_job:?}");
    let audio_audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: audio_id.clone(),
            version_id: None,
            track_id: None,
            start_ms: 0,
            end_ms: Some(1_000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audio audition");
    assert_eq!(audio_audition.track_id, "a0");
    assert_eq!(audio_audition.end_ms, 1000);

    // Timed export at 24 Hz over [500, 1000) yields 12 frames for the version.
    let export_target = ws._tmp.path().join("export-target");
    fs::create_dir_all(&export_target).unwrap();
    let export_submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("timed-range".to_string()),
                spec: Some(timed_export_spec(500, 1000)),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("export-timed-range"),
        )
        .expect("export submit");
    let export_job = ws.wait_job(&export_submit.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    let JobResult::ExportAssets(export_result) = export_job.result.expect("export result") else {
        panic!("expected export result");
    };
    assert_eq!(export_result.items[0].version_id, version_id);
    assert_eq!(export_result.items[0].output_count, 12);

    // find_similar with a timed reference at 1000 ms finds both scene ranges.
    let similar = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(asset_id.clone()),
                version_id: Some(version_id.clone()),
                sequence_name: None,
                frame_key: None,
                track_id: None,
                time_ms: Some(1000),
                candidate_set_id: None,
                index: None,
            },
            granularity: Some(FindSimilarGranularity::Frame),
            limit: Some(50),
            filters: Some(SearchFilters {
                asset_class: Some(AssetClass::TimedMedia),
                ..Default::default()
            }),
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: Some(false),
            cursor: None,
        })
        .expect("timed find_similar");
    assert_eq!(similar.reference.asset_id, asset_id);
    assert_eq!(similar.reference.track_id.as_deref(), Some("v0"));
    assert_eq!(similar.reference.frame_key.as_deref(), Some("f0025"));
    let similar_matches: Vec<&TimedMatch> = similar
        .items
        .iter()
        .filter_map(|card| card.timed_match.as_ref())
        .filter(|item| item.hit_basis == TimedHitBasis::Similar)
        .collect();
    assert!(
        similar_matches
            .iter()
            .any(|item| item.start_ms >= 2400 && item.end_ms <= 3200 && item.track_id == "v0"),
        "{similar:?}"
    );
    assert!(
        similar_matches
            .iter()
            .any(|item| item.start_ms >= 800 && item.end_ms <= 1600),
        "{similar:?}"
    );
    let silent_index = ws.wait_media_index(&silent_id, &silent_version);
    assert_eq!(
        silent_index.status,
        JobStatus::Succeeded,
        "{silent_index:?}"
    );
    let missing_vectors = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(silent_id.clone()),
            version_id: Some(silent_version.clone()),
            sequence_name: None,
            frame_key: None,
            track_id: None,
            time_ms: Some(0),
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(missing_vectors.code, ErrorCode::Conflict);
    assert_eq!(
        missing_vectors.details["reason"],
        json!("visual_index_missing")
    );
    let missing_reference = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(asset_id.clone()),
            version_id: Some(version_id.clone()),
            sequence_name: None,
            frame_key: None,
            track_id: None,
            time_ms: Some(99_000),
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(missing_reference.code, ErrorCode::InvalidRequest);
    assert_eq!(missing_reference.details["reason"], json!("out_of_range"));

    // Access field gate hides OCR units while leaving subtitles readable.
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "reader-field-gate".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "reader-field-gate".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("allow-all-resource"),
        )
        .expect("allow resources");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "reader-field-gate".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["ocr".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("deny-ocr-field"),
        )
        .expect("deny ocr field");
    let mut reader = ApiClient::connect_data(&ws.runtime, issued.token).expect("data client");
    let hidden_ocr = reader
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("reader ocr search");
    assert!(hidden_ocr.items.is_empty(), "{hidden_ocr:?}");
    let visible_subtitle = reader
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("reader subtitle search");
    assert!(!visible_subtitle.items.is_empty(), "{visible_subtitle:?}");
    let reader_inspect = reader
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("reader inspect");
    assert!(!reader_inspect.units_summary.kinds.contains_key("ocr_frame"));

    // Hidden asset: denied resource returns not_found for content/audition and
    // no search hit.
    let hidden_session = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "reader-hidden-asset".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue hidden session");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "reader-hidden-asset".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("hidden-allow-all"),
        )
        .expect("allow all");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "reader-hidden-asset".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("hidden-deny-video"),
        )
        .expect("deny asset");
    let mut hidden_reader =
        ApiClient::connect_data(&ws.runtime, hidden_session.token).expect("hidden data client");
    let hidden_search = hidden_reader
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("hidden search");
    assert!(
        hidden_search
            .items
            .iter()
            .all(|card| card.asset_id != asset_id)
    );
    let hidden_audition =
        expect_api_error(hidden_reader.content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            start_ms: 0,
            end_ms: Some(500),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: None,
        }));
    assert_eq!(hidden_audition.code, ErrorCode::NotFound);
    let hidden_units = expect_api_error(hidden_reader.content_units(&ContentUnitsParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: None,
        limit: Some(10),
        cursor: None,
    }));
    assert_eq!(hidden_units.code, ErrorCode::NotFound);

    // Replace content: new version media index/analysis isolated from old one.
    let clip2_path = ws.root.join("media/clip2.mkv");
    generate_av_clip(&clip2_path, &[(0, 900, 1500.0), (1800, 2600, 1700.0)]);
    ws.write(
        "media/clip2.srt",
        sidecar_srt("beacon rises", "beacon fades").as_bytes(),
    );
    let root_id = ws.add_root();
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: version_id.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "media/clip2.mkv".to_string(),
                files: Some(vec![FileSpec {
                    role: FileRole::Subtitle,
                    source: "media/clip2.srt".to_string(),
                    name: None,
                }]),
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-phase5-2b"),
        )
        .expect("replace content");
    let new_version_id = replaced.new_version_id.expect("new version");
    assert!(replaced.applied);
    let new_index = ws.wait_media_index(&asset_id, &new_version_id);
    assert_eq!(new_index.status, JobStatus::Succeeded, "{new_index:?}");
    let _ = ws.run_batch(TaskKind::Transcription, &asset_id);

    let old_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("old word search");
    assert!(
        old_search
            .items
            .iter()
            .all(|card| card.asset_id != asset_id),
        "old version subtitles must not leak into new version: {old_search:?}"
    );
    let old_transcript = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("old transcript search");
    assert!(
        old_transcript
            .items
            .iter()
            .all(|card| card.asset_id != asset_id),
        "old version transcripts must not leak into new version: {old_transcript:?}"
    );
    let new_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("beacon".to_string()),
            ..Default::default()
        })
        .expect("new word search");
    let new_card = asset_for_version(&new_search.items, &new_version_id).expect("new version card");
    assert_eq!(
        new_card
            .timed_matches
            .iter()
            .filter(|item| item.hit_basis == TimedHitBasis::Subtitle)
            .count(),
        2
    );
    let new_transcript = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signal".to_string()),
            ..Default::default()
        })
        .expect("new transcript search");
    let new_transcript_card =
        asset_for_version(&new_transcript.items, &new_version_id).expect("new transcript card");
    assert!(
        new_transcript_card
            .timed_matches
            .iter()
            .any(|item| { item.hit_basis == TimedHitBasis::Transcript && item.start_ms >= 1800 })
    );
    // Old version remains explicitly readable through preview.
    let old_preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 500,
            end_ms: 600,
            sample_rate_hz: Rational::new(24, 1),
            columns: None,
            background: None,
            inline: None,
        })
        .expect("old version preview");
    assert_eq!(old_preview.preview.version_id, version_id);
}

#[test]
fn media_index_cancel_resume_and_tool_missing_degrade() {
    if !require_ffmpeg_or_skip("media index cancel test") {
        return;
    }
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_MEDIA_INDEX_DELAY_MS", "60")]);
    let clip_path = ws.root.join("media/cancel.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    let ids = ws.import_items(vec![item("media/cancel.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    // Find the queued/running media index job and cancel it mid-flight.
    let deadline = Instant::now() + Duration::from_secs(10);
    let job_id = loop {
        let list = ws
            .admin
            .jobs_list(&JobsListParams {
                kind: Some(JobKind::MediaIndex),
                limit: Some(10),
                ..Default::default()
            })
            .expect("jobs list");
        if let Some(job) = list
            .jobs
            .iter()
            .find(|job| matches!(job.status, JobStatus::Queued | JobStatus::Running))
        {
            break job.job_id.clone();
        }
        assert!(Instant::now() < deadline, "media index job not observed");
        std::thread::sleep(Duration::from_millis(10));
    };
    // Wait for the first frame checkpoint before requesting cancellation so
    // the partial checkpoint path is deterministic.
    let checkpoint_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let count: i64 = {
            let db = Connection::open(ws.library.join("catalog.db")).unwrap();
            db.query_row(
                "SELECT COUNT(*) FROM media_checkpoints WHERE version_id = ?1 AND stage = 'frames'",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap()
        };
        if count > 0 {
            break;
        }
        assert!(
            Instant::now() < checkpoint_deadline,
            "media index frame checkpoint not created"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let cancelled = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: job_id.clone(),
            reason: Some("phase5_2b cancel".to_string()),
        })
        .expect("cancel media index");
    assert_eq!(cancelled.kind, JobKind::MediaIndex);
    assert!(
        cancelled.cancelled
            || cancelled.status == JobStatus::Cancelled
            || cancelled.cancel_outcome == JobCancelOutcome::CancelRequested,
        "{cancelled:?}"
    );
    let final_job = ws.wait_job(&job_id);
    assert_eq!(final_job.status, JobStatus::Cancelled, "{final_job:?}");
    assert!(final_job.history.len() >= 2, "{final_job:?}");
    // Cancel keeps completed checkpoints and does not publish a done state.
    let index_state: (String, i64) = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let status: Option<String> = db
            .query_row(
                "SELECT status FROM media_index_state WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .ok();
        let checkpoints: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_checkpoints WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        (status.unwrap_or_else(|| "none".to_string()), checkpoints)
    };
    assert_ne!(index_state.0, "done", "{index_state:?}");
    assert!(index_state.1 > 0, "{index_state:?}");

    // Resubmit without force resumes from the checkpoint and finishes.
    let resumed = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(false),
            },
            Some("resume-media-index"),
        )
        .expect("resubmit media index");
    assert!(!resumed.reused);
    let resumed_job = ws.wait_job(&resumed.job_id);
    assert_eq!(resumed_job.status, JobStatus::Succeeded, "{resumed_job:?}");
    let index = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect resumed")
        .timed_index
        .expect("timed index");
    assert_eq!(index.status, "done", "{index:?}");
    let repeated = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(false),
            },
            Some("repeat-media-index"),
        )
        .expect("reuse done state");
    assert!(repeated.reused, "{repeated:?}");
    assert_eq!(repeated.job_id, resumed.job_id);
    ws.stop();

    // Tool-missing workspace: media remains readable and sidecar subtitles are
    // still indexed while derived media stages degrade with tool_missing.
    let mut missing = Workspace::start_env(&[("PATH", "/nonexistent-shiori-tools")]);
    missing.write("media/clip.mkv", b"not a real matroska container");
    missing.write(
        "media/clip.srt",
        sidecar_srt("lantern alpha", "lantern beta").as_bytes(),
    );
    let ids = missing.import_items(vec![ImportManifestItem {
        source: "media/clip.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/clip.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }]);
    let (asset_id, version_id) = ids[0].clone();
    let job = missing.wait_media_index(&asset_id, &version_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::MediaIndex(result) = job.result.expect("result") else {
        panic!("expected media index result");
    };
    assert!(result.tool_missing);
    assert_eq!(result.status, "partial");
    let inspect = missing
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect tool missing");
    assert_eq!(inspect.profile.parse_state, ContentParseState::ToolMissing);
    assert_eq!(inspect.units_summary.kinds.get("subtitle_cue"), Some(&2));
    assert!(inspect.timed_index.is_some());
    let search = missing
        .admin
        .assets_search(&SearchParams {
            query: Some("lantern".to_string()),
            ..Default::default()
        })
        .expect("search subtitles without tools");
    assert_eq!(search.items.len(), 1);
    let audition_error = expect_api_error(missing.admin.content_audition(&ContentAuditionParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        start_ms: 0,
        end_ms: Some(500),
        duration_ms: None,
        sample_rate_hz: None,
        channels: None,
        inline: None,
    }));
    assert_eq!(audition_error.details["reason"], json!("tool_missing"));
    // Source remains readable through content.read.
    let raw = missing
        .admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: None,
            file_role: Some(FileRole::Primary),
            ordinal: Some(0),
            offset: Some(0),
            max_bytes: Some(128),
        })
        .expect("read source without tools");
    assert_eq!(raw.mime, "video/x-matroska");
}

#[test]
fn transcription_failures_local_locality_coverage_and_usage() {
    if !require_ffmpeg_or_skip("transcription locality test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_HTTP_TIMEOUT_MS", "250")]);
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            Some("settings-local"),
        )
        .expect("settings");
    // Local deployment: transcription runs locally, external call count is 0.
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::Local, Vec::new());
    let wav_path = ws.root.join("media/speech.wav");
    write_wav(&wav_path, 16_000, 2_000, &[(0, 700, 440.0)]);
    let ids = ws.import_items(vec![item("media/speech.wav")]);
    let (asset_id, _) = ids[0].clone();
    let job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let usage = ws
        .admin
        .analysis_usage(&AnalysisUsageParams { day: None })
        .expect("usage");
    assert_eq!(usage.external_calls, 0, "{usage:?}");
    assert!(usage.local_calls >= 1, "{usage:?}");
    let entries = usage
        .entries
        .iter()
        .filter(|entry| entry.task_kind == TaskKind::Transcription)
        .collect::<Vec<_>>();
    assert!(!entries.is_empty());
    assert!(entries.iter().all(|entry| !entry.external));
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let external_logs: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_outbound_log
                 WHERE task_kind = 'transcription' AND external = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(external_logs, 0);
    }
    let coverage = ws
        .admin
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: Some(vec![asset_id.clone()]),
            collection_id: None,
        })
        .expect("coverage");
    let task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Transcription)
        .expect("transcription coverage");
    assert_eq!(task.covered_assets, 1, "{task:?}");
    assert_eq!(task.units_succeeded, 1);
    let caps = ws
        .admin
        .analysis_capabilities(&AnalysisCapabilitiesParams::default())
        .expect("capabilities");
    assert!(caps.tasks.iter().any(|task| {
        task.task_kind == TaskKind::Transcription && task.local && !task.requires_outbound
    }));

    // Provider failure modes leave units failed without corrupting other data.
    let second_path = ws.root.join("media/speech2.wav");
    write_wav(&second_path, 16_000, 2_000, &[(0, 600, 660.0)]);
    let ids2 = ws.import_items(vec![item("media/speech2.wav")]);
    let (asset2, _) = ids2[0].clone();
    for (attempt, (mode, expected_reason)) in [
        (
            StubMode::Raw(json!({"segments": [{"start_ms": 0, "end_ms": 99999, "text": "bad"}]})),
            "provider_invalid_schema",
        ),
        (StubMode::Status(500), "provider_http_status"),
        (StubMode::Slow(800), "provider_timeout"),
    ]
    .into_iter()
    .enumerate()
    {
        stub.set_mode(mode);
        let submit = ws
            .admin
            .analysis_batch_submit(
                &AnalysisBatchParams {
                    task_kind: TaskKind::Transcription,
                    asset_ids: Some(vec![asset2.clone()]),
                    asset_class: None,
                    collection_id: None,
                    retry_failed: if attempt == 0 { None } else { Some(true) },
                },
                None,
            )
            .expect("submit failure batch");
        let job = ws.wait_job(&submit.job_id);
        assert!(
            matches!(job.status, JobStatus::Failed | JobStatus::Partial),
            "{expected_reason}: {job:?}"
        );
        let JobResult::AnalysisBatch(batch) = job.result.expect("batch result") else {
            panic!("expected batch");
        };
        let failed = batch
            .items
            .iter()
            .find(|item| item.status == "failed")
            .unwrap_or_else(|| panic!("expected failed item: {batch:?}"));
        assert_eq!(
            failed.error.as_ref().map(|error| error.reason.as_str()),
            Some(expected_reason),
            "{batch:?}"
        );
    }
    // Invalid provider response never wrote transcript segments for asset2.
    stub.set_mode(StubMode::Normal);
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            filters: SearchFilters {
                asset_class: Some(AssetClass::TimedMedia),
                ..Default::default()
            },
            ..Default::default()
        })
        .expect("search after failures");
    assert!(search.items.iter().all(|card| card.asset_id != asset2));
}

#[test]
fn media_index_restart_resumes_from_checkpoint() {
    if !require_ffmpeg_or_skip("media index restart test") {
        return;
    }
    let mut ws = Workspace::start_env(&[
        ("SHIORI_TEST_MEDIA_INDEX_DELAY_MS", "50"),
        ("SHIORI_TEST_FAULT_POINTS", "media_index.after_chunk"),
    ]);
    let clip_path = ws.root.join("media/restart.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    let ids = ws.import_items(vec![item("media/restart.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let exited = ws
            .proc
            .as_mut()
            .and_then(|proc| proc.child.try_wait().ok().flatten())
            .is_some();
        if exited {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "core did not abort at fault point"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    ws.envs.retain(|(key, _)| key != "SHIORI_TEST_FAULT_POINTS");
    ws.envs
        .retain(|(key, _)| key != "SHIORI_TEST_MEDIA_INDEX_DELAY_MS");
    ws.restart();
    let job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert!(
        job.history.iter().any(|entry| entry.kind == "retry"
            && entry.detail.get("reason").and_then(Value::as_str) == Some("interrupted")),
        "{job:?}"
    );
    let JobResult::MediaIndex(result) = job.result.expect("result") else {
        panic!("expected media index result");
    };
    assert_eq!(result.status, "done", "{result:?}");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect restarted");
    let index = inspect.timed_index.expect("timed index");
    assert_eq!(index.status, "done");
    assert!(
        index
            .checkpoints
            .iter()
            .any(|checkpoint| checkpoint.stage == "frames" && checkpoint.status == "done")
    );
}

#[test]
fn transcription_long_file_segments_and_audition_limits() {
    if !require_ffmpeg_or_skip("long transcription test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_HTTP_TIMEOUT_MS", "10000")]);
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(1000),
                max_concurrency: Some(2),
            },
            Some("settings-long"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::Local, Vec::new());
    let wav_path = ws.root.join("media/long.wav");
    write_wav(
        &wav_path,
        16_000,
        35_000,
        &[(0, 500, 440.0), (31_000, 31_500, 660.0)],
    );
    let ids = ws.import_items(vec![item("media/long.wav")]);
    let (asset_id, version_id) = ids[0].clone();
    let job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::AnalysisBatch(batch) = job.result.expect("batch result") else {
        panic!("expected batch");
    };
    assert_eq!(batch.items.len(), 2, "{batch:?}");
    assert!(
        batch.items.iter().all(|item| item.status == "succeeded"),
        "{batch:?}"
    );
    let mut calls: Vec<Value> = stub
        .calls()
        .into_iter()
        .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some("transcription"))
        .collect();
    calls.sort_by_key(|call| call["input"]["start_ms"].as_u64().unwrap_or(0));
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0]["input"]["start_ms"], json!(0));
    assert_eq!(calls[0]["input"]["end_ms"], json!(30_000));
    assert_eq!(calls[1]["input"]["start_ms"], json!(30_000));
    assert_eq!(calls[1]["input"]["end_ms"], json!(35_000));
    for call in &calls {
        let duration = call["input"]["duration_ms"].as_u64().unwrap();
        assert!(duration <= 30_000);
        let wav = decode_base64(&call["input"], "audio_base64");
        assert!(wav.len() < 2_000_000, "chunk audio must stay bounded");
    }
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect long");
    assert_eq!(inspect.timed_index.unwrap().status, "done");
    let units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("transcript_segment".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("long transcript units");
    assert!(units.items.iter().any(|unit| unit.start_ms == Some(0)));
    assert!(
        units
            .items
            .iter()
            .any(|unit| unit.start_ms.is_some_and(|start| start >= 30_000))
    );
    assert!(
        units
            .items
            .iter()
            .any(|unit| unit.start_ms.is_some_and(|start| start >= 31_000))
    );
    let coverage = ws
        .admin
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: Some(vec![asset_id.clone()]),
            collection_id: None,
        })
        .expect("long coverage");
    let task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Transcription)
        .unwrap();
    assert_eq!(task.covered_assets, 1);
    assert_eq!(task.units_succeeded, 2);
    let too_long = expect_api_error(ws.admin.content_audition(&ContentAuditionParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        start_ms: 0,
        end_ms: Some(35_000),
        duration_ms: None,
        sample_rate_hz: None,
        channels: None,
        inline: Some(false),
    }));
    assert_eq!(too_long.code, ErrorCode::InvalidRequest);
    assert_eq!(too_long.details["reason"], json!("clip_too_long"));
    let max_clip = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            start_ms: 0,
            end_ms: Some(30_000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("max audition");
    assert_eq!(max_clip.duration_ms, 30_000);
    assert!(max_clip.byte_length > 900_000);
}

#[test]
fn vfr_frame_time_range_and_at_time_helpers() {
    use shiori_api::{Rational, TimedTrackKind, TimedTrackView};
    use shiori_core::timed::{StoredMediaFrame, media_frame_at_time, media_frame_time_range};
    let track = TimedTrackView {
        track_id: "v0".to_string(),
        stream_index: 0,
        kind: TimedTrackKind::Video,
        codec: "ffv1".to_string(),
        codec_tag: None,
        time_base: Rational::new(1, 1000),
        start_pts: 500,
        duration_pts: Some(2000),
        duration_ms: Some(2000),
        frame_rate: Some(Rational::new(25, 1)),
        width: Some(16),
        height: Some(16),
        sar: None,
        rotation: None,
        display_width: Some(16),
        display_height: Some(16),
        language: None,
        metadata: json!({}),
    };
    let frames = vec![
        StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: "f0000".to_string(),
            decode_index: 0,
            source_pts_ticks: 500,
            duration_ticks: Some(80),
            keyframe: true,
            sample_roles: vec![],
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: None,
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        },
        StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: "f0001".to_string(),
            decode_index: 1,
            source_pts_ticks: 640,
            duration_ticks: Some(20),
            keyframe: false,
            sample_roles: vec![],
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: None,
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        },
        StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: "f0002".to_string(),
            decode_index: 2,
            source_pts_ticks: 900,
            duration_ticks: Some(1600),
            keyframe: false,
            sample_roles: vec![],
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: None,
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        },
    ];
    assert_eq!(
        media_frame_time_range(&track, &frames, &frames[0]),
        (0, 140)
    );
    assert_eq!(
        media_frame_time_range(&track, &frames, &frames[1]),
        (140, 400)
    );
    assert_eq!(
        media_frame_time_range(&track, &frames, &frames[2]),
        (400, 2000)
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 0).unwrap().frame_key,
        "f0000"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 139).unwrap().frame_key,
        "f0000"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 140).unwrap().frame_key,
        "f0001"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 399).unwrap().frame_key,
        "f0001"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 400).unwrap().frame_key,
        "f0002"
    );
    assert_eq!(
        media_frame_at_time(&track, &frames, 1999)
            .unwrap()
            .frame_key,
        "f0002"
    );
}

// ---------------------------------------------------------------------------
// Regression tests: multi-track isolation, force/cancel, audio offset,
// rebuild/cache consistency and deterministic units
// ---------------------------------------------------------------------------

fn generate_two_video_clip(video_path: &Path) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw0 = vector_path(video_path, "track0.raw");
    let raw1 = vector_path(video_path, "track1.raw");
    let mut pixels0 = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for _ in 0..(WIDTH * HEIGHT) {
        pixels0.extend_from_slice(&[10, 20, 250, 255]);
    }
    let mut pixels1 = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for _ in 0..(WIDTH * HEIGHT) {
        pixels1.extend_from_slice(&[10, 200, 10, 255]);
    }
    let mut raw_bytes0 = Vec::with_capacity(FRAMES * pixels0.len());
    let mut raw_bytes1 = Vec::with_capacity(FRAMES * pixels1.len());
    for _ in 0..FRAMES {
        raw_bytes0.extend_from_slice(&pixels0);
        raw_bytes1.extend_from_slice(&pixels1);
    }
    fs::write(&raw0, raw_bytes0).unwrap();
    fs::write(&raw1, raw_bytes1).unwrap();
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
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
        .arg("-i")
        .arg(&raw0)
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-s"])
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
        .arg("-i")
        .arg(&raw1)
        .args([
            "-map", "0:v", "-map", "1:v", "-c:v", "ffv1", "-pix_fmt", "rgba",
        ])
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode two-video clip");
    let _ = fs::remove_file(&raw0);
    let _ = fs::remove_file(&raw1);
}

fn vector_path(base: &Path, suffix: &str) -> PathBuf {
    base.parent().unwrap().join(format!(
        "{}.{suffix}",
        base.file_stem().unwrap().to_string_lossy()
    ))
}

fn generate_audio_offset_clip(video_path: &Path) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = vector_path(video_path, "raw");
    let wav_path = vector_path(video_path, "wav");
    let mut raw = Vec::with_capacity(50 * (WIDTH * HEIGHT * 4) as usize);
    for index in 0..50 {
        raw.extend_from_slice(&frame_pixels(index));
    }
    fs::write(&raw_path, &raw).unwrap();
    write_wav(&wav_path, 16_000, 1_000, &[(0, 600, 440.0)]);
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
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
        .arg("-i")
        .arg(&raw_path)
        .args(["-itsoffset", "1.0", "-i"])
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
            "2.0",
        ])
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(
        status.success(),
        "ffmpeg failed to encode offset audio clip"
    );
    let _ = fs::remove_file(&raw_path);
    let _ = fs::remove_file(&wav_path);
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn active_media_index_jobs(library: &Path, asset_id: &str, version_id: &str) -> i64 {
    let db = Connection::open(library.join("catalog.db")).unwrap();
    db.query_row(
        "SELECT COUNT(*) FROM jobs
         WHERE kind = 'media_index' AND status IN ('queued', 'running')
           AND json_extract(payload_json, '$.asset_id') = ?1
           AND json_extract(payload_json, '$.version_id') = ?2",
        params![asset_id, version_id],
        |row| row.get(0),
    )
    .unwrap()
}

fn subtitle_unit_snapshot(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: &str,
) -> Vec<(String, u32)> {
    ws.admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.to_string(),
            version_id: Some(version_id.to_string()),
            kind: Some("subtitle_cue".to_string()),
            limit: Some(200),
            cursor: None,
        })
        .expect("subtitle units")
        .items
        .into_iter()
        .map(|unit| (unit.unit_id, unit.order_index))
        .collect()
}

#[test]
fn two_video_tracks_isolate_analysis_search_similar_and_frame_results() {
    if !require_ffmpeg_or_skip("phase5_2b multi-track test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start();
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let clip_path = ws.root.join("media/two-tracks.mkv");
    generate_two_video_clip(&clip_path);
    let ids = ws.import_items(vec![item("media/two-tracks.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    let index_job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(index_job.status, JobStatus::Succeeded, "{index_job:?}");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect multi-track");
    let video_tracks: Vec<_> = inspect
        .tracks
        .iter()
        .filter(|track| track.kind == TimedTrackKind::Video)
        .collect();
    assert_eq!(video_tracks.len(), 2, "{:?}", inspect.tracks);
    let track_ids: Vec<String> = video_tracks
        .iter()
        .map(|track| track.track_id.clone())
        .collect();
    assert_eq!(track_ids, vec!["v0".to_string(), "v1".to_string()]);

    let ocr_job = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_job.status, JobStatus::Succeeded, "{ocr_job:?}");
    let visual_job = ws.run_batch(TaskKind::VisualEmbedding, &asset_id);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");

    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let mut statement = db
            .prepare(
                "SELECT frame_key, status FROM analysis_units
                 WHERE task_kind = 'visual_embedding' AND asset_id = ?1 AND version_id = ?2
                   AND status = 'succeeded' ORDER BY frame_key",
            )
            .unwrap();
        let keys: Vec<String> = statement
            .query_map(params![asset_id, version_id], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            keys.iter().any(|key| key == "v0:f0000"),
            "track 0 frame missing: {keys:?}"
        );
        assert!(
            keys.iter().any(|key| key == "v1:f0000"),
            "track 1 frame missing (units merged?): {keys:?}"
        );
        assert!(
            keys.iter()
                .all(|key| key.starts_with("v0:") || key.starts_with("v1:")),
            "unexpected unqualified timed frame keys: {keys:?}"
        );
    }

    let ocr_units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("ocr_frame".to_string()),
            limit: Some(200),
            cursor: None,
        })
        .expect("ocr units");
    assert!(!ocr_units.items.is_empty());
    assert!(
        ocr_units
            .items
            .iter()
            .all(|unit| unit.track_id.as_deref() == Some("v0")),
        "{:?}",
        ocr_units.items
    );

    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("asset search");
    let card = asset_for_version(&search.items, &version_id).expect("timed card");
    let ocr_matches: Vec<&TimedMatch> = card
        .timed_matches
        .iter()
        .filter(|item| item.hit_basis == TimedHitBasis::Ocr)
        .collect();
    assert!(!ocr_matches.is_empty(), "{card:?}");
    assert!(
        ocr_matches.iter().all(|item| item.track_id == "v0"),
        "OCR matched wrong track: {ocr_matches:?}"
    );

    let frame_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            result_level: Some(SearchResultLevel::Frame),
            limit: Some(50),
            ..Default::default()
        })
        .expect("frame search");
    let target_frames: Vec<&SearchCard> = frame_search
        .items
        .iter()
        .filter(|card| card.version_id == version_id)
        .collect();
    assert!(!target_frames.is_empty(), "{frame_search:?}");
    let mut ocr_frame_cards = 0usize;
    for card in &target_frames {
        assert_eq!(card.result_level, Some(SearchResultLevel::Frame));
        let timed = card.timed_match.as_ref().expect("timed frame match");
        assert_eq!(timed.frame_key, card.frame_key);
        assert!(card.time_ms.is_some());
        assert!(matches!(timed.track_id.as_str(), "v0" | "v1"));
        if timed.hit_basis == TimedHitBasis::Ocr {
            ocr_frame_cards += 1;
            assert_eq!(timed.track_id, "v0", "{card:?}");
        }
    }
    assert!(
        ocr_frame_cards > 0,
        "frame search returned no OCR frames: {frame_search:?}"
    );

    let similar = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(asset_id.clone()),
                version_id: Some(version_id.clone()),
                sequence_name: None,
                frame_key: None,
                track_id: Some("v1".to_string()),
                time_ms: Some(500),
                candidate_set_id: None,
                index: None,
            },
            granularity: Some(FindSimilarGranularity::Frame),
            limit: Some(50),
            filters: Some(SearchFilters {
                asset_class: Some(AssetClass::TimedMedia),
                ..Default::default()
            }),
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: Some(true),
            cursor: None,
        })
        .expect("timed find_similar");
    assert_eq!(similar.reference.track_id.as_deref(), Some("v1"));
    assert_eq!(similar.reference.time_ms, Some(500));
    assert!(similar.reference.start_ms.is_some_and(|start| start <= 500));
    let similar_track1: Vec<&TimedMatch> = similar
        .items
        .iter()
        .filter_map(|card| card.timed_match.as_ref())
        .filter(|item| item.hit_basis == TimedHitBasis::Similar && item.track_id == "v1")
        .collect();
    assert!(
        similar_track1
            .iter()
            .any(|item| item.similarity.is_some_and(|similarity| similarity > 0.99)),
        "track 1 self-similarity missing: {similar:?}"
    );
}

#[test]
fn media_index_force_reuses_active_job_and_keeps_deterministic_units() {
    if !require_ffmpeg_or_skip("phase5_2b force reuse test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_MEDIA_INDEX_DELAY_MS", "80")]);
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(0),
                max_concurrency: Some(4),
            },
            Some("force-settings"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let clip_path = ws.root.join("media/force.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    ws.write(
        "media/force.srt",
        sidecar_srt("force first cue", "force second cue").as_bytes(),
    );
    let ids = ws.import_items(vec![ImportManifestItem {
        source: "media/force.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/force.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }]);
    let (asset_id, version_id) = ids[0].clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    let active_job_id = loop {
        let list = ws
            .admin
            .jobs_list(&JobsListParams {
                kind: Some(JobKind::MediaIndex),
                limit: Some(10),
                ..Default::default()
            })
            .expect("jobs list");
        if let Some(job) = list
            .jobs
            .iter()
            .find(|job| matches!(job.status, JobStatus::Queued | JobStatus::Running))
        {
            break job.job_id.clone();
        }
        assert!(Instant::now() < deadline, "media index job not observed");
        std::thread::sleep(Duration::from_millis(5));
    };
    let forced = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(true),
            },
            Some("force-while-active"),
        )
        .expect("force submit");
    assert!(forced.reused, "{forced:?}");
    assert_eq!(forced.job_id, active_job_id);
    assert_eq!(
        active_media_index_jobs(&ws.library, &asset_id, &version_id),
        1
    );
    let first_job = ws.wait_job(&forced.job_id);
    assert_eq!(first_job.status, JobStatus::Succeeded, "{first_job:?}");
    let _ = ws.wait_media_index(&asset_id, &version_id);

    let ocr_job = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_job.status, JobStatus::Succeeded, "{ocr_job:?}");
    let before = subtitle_unit_snapshot(&mut ws, &asset_id, &version_id);
    assert_eq!(before.len(), 2, "{before:?}");
    let forced_rerun = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(true),
            },
            Some("force-after-done"),
        )
        .expect("force rerun");
    assert!(!forced_rerun.reused);
    let rerun_job = ws.wait_job(&forced_rerun.job_id);
    assert_eq!(rerun_job.status, JobStatus::Succeeded, "{rerun_job:?}");
    let _ = ws.wait_media_index(&asset_id, &version_id);
    let after = subtitle_unit_snapshot(&mut ws, &asset_id, &version_id);
    assert_eq!(before, after, "forced rerun changed subtitle units");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after rerun")
        .timed_index
        .expect("timed index");
    assert_eq!(inspect.status, "done");
}

#[test]
fn media_index_cancel_after_final_audio_stage_does_not_mark_done() {
    if !require_ffmpeg_or_skip("phase5_2b final audio cancel test") {
        return;
    }
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_MEDIA_INDEX_AUDIO_DELAY_MS", "1200")]);
    let clip_path = ws.root.join("media/audio-cancel.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    let ids = ws.import_items(vec![item("media/audio-cancel.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    let job_id = {
        let list = ws
            .admin
            .jobs_list(&JobsListParams {
                kind: Some(JobKind::MediaIndex),
                limit: Some(10),
                ..Default::default()
            })
            .expect("jobs list");
        list.jobs
            .iter()
            .find(|job| matches!(job.status, JobStatus::Queued | JobStatus::Running))
            .map(|job| job.job_id.clone())
            .expect("active media index job")
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let audio_done: i64 = {
            let db = Connection::open(ws.library.join("catalog.db")).unwrap();
            db.query_row(
                "SELECT COUNT(*) FROM media_checkpoints
                 WHERE version_id = ?1 AND stage = 'audio_waveform' AND status = 'done'",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap()
        };
        if audio_done > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "audio checkpoint not observed");
        std::thread::sleep(Duration::from_millis(5));
    }
    let cancelled = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: job_id.clone(),
            reason: Some("final audio stage".to_string()),
        })
        .expect("cancel after audio");
    assert!(
        cancelled.cancelled
            || cancelled.cancel_outcome == JobCancelOutcome::CancelRequested
            || cancelled.cancel_outcome == JobCancelOutcome::Cancelled,
        "{cancelled:?}"
    );
    let final_job = ws.wait_job(&job_id);
    assert_eq!(final_job.status, JobStatus::Cancelled, "{final_job:?}");
    let state: Option<String> = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row(
            "SELECT status FROM media_index_state WHERE version_id = ?1",
            params![version_id],
            |row| row.get(0),
        )
        .ok()
    };
    assert_ne!(state.as_deref(), Some("done"), "{state:?}");
    let resumed = ws
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                force: Some(false),
            },
            Some("resume-after-audio-cancel"),
        )
        .expect("resume media index");
    assert!(!resumed.reused);
    let resumed_job = ws.wait_job(&resumed.job_id);
    assert_eq!(resumed_job.status, JobStatus::Succeeded, "{resumed_job:?}");
    let _ = ws.wait_media_index(&asset_id, &version_id);
}

#[test]
fn audio_offset_clip_uses_start_pts_for_audition_and_transcription() {
    if !require_ffmpeg_or_skip("phase5_2b audio offset test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start();
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(0),
                max_concurrency: Some(2),
            },
            Some("offset-settings"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let clip_path = ws.root.join("media/offset.mkv");
    generate_audio_offset_clip(&clip_path);
    let ids = ws.import_items(vec![item("media/offset.mkv")]);
    let (asset_id, version_id) = ids[0].clone();
    let index_job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(index_job.status, JobStatus::Succeeded, "{index_job:?}");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect offset");
    let audio_track = inspect
        .tracks
        .iter()
        .find(|track| track.kind == TimedTrackKind::Audio)
        .expect("audio track");
    assert_ne!(audio_track.start_pts, 0, "{audio_track:?}");

    let audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(600),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(true),
        })
        .expect("offset audition");
    let wav = base64::engine::general_purpose::STANDARD
        .decode(audition.data_base64.as_deref().expect("inline audition"))
        .unwrap();
    assert!(wav.len() > 44, "audition clip was empty");
    let (_, samples) = analyze_wav(&wav);
    assert!(!samples.is_empty());
    let rms = (samples
        .iter()
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>()
        / samples.len() as f64)
        .sqrt();
    assert!(rms > 100.0, "offset audition produced silence (rms={rms})");

    let transcription_job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(
        transcription_job.status,
        JobStatus::Succeeded,
        "{transcription_job:?}"
    );
    let units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("transcript_segment".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("transcript units");
    assert!(
        units.items.iter().any(|unit| {
            unit.track_id.as_deref() == Some(audio_track.track_id.as_str())
                && unit.start_ms.is_some_and(|start| start <= 100)
        }),
        "{:?}",
        units.items
    );
}

#[test]
fn rebuild_index_clears_media_derived_and_gc_covers_media_cache() {
    if !require_ffmpeg_or_skip("phase5_2b rebuild media test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start();
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(0),
                max_concurrency: Some(4),
            },
            Some("rebuild-settings"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let clip_path = ws.root.join("media/rebuild.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0), (1600, 2400, 660.0)]);
    ws.write(
        "media/rebuild.srt",
        sidecar_srt("lantern rebuild", "second lantern").as_bytes(),
    );
    let ids = ws.import_items(vec![ImportManifestItem {
        source: "media/rebuild.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/rebuild.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }]);
    let (asset_id, version_id) = ids[0].clone();
    let index_job = ws.wait_media_index(&asset_id, &version_id);
    assert_eq!(index_job.status, JobStatus::Succeeded, "{index_job:?}");
    let ocr_job = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_job.status, JobStatus::Succeeded, "{ocr_job:?}");
    let transcript_job = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(
        transcript_job.status,
        JobStatus::Succeeded,
        "{transcript_job:?}"
    );
    let before_ocr = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("search before rebuild");
    assert!(asset_for_version(&before_ocr.items, &version_id).is_some());
    let before_transcript = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("search transcript before rebuild");
    assert!(asset_for_version(&before_transcript.items, &version_id).is_some());

    let audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition before rebuild");
    let audition_path = ws
        .library
        .join("derived")
        .join("audition")
        .join(format!("{}.wav", audition.cache_key));
    assert!(audition_path.is_file());
    let mut blob_files = Vec::new();
    collect_files_recursive(&ws.library.join("blobs"), &mut blob_files);
    assert!(!blob_files.is_empty());

    let rebuilt = ws
        .admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::All),
            },
            Some("rebuild-media-all"),
        )
        .expect("rebuild all");
    assert_eq!(rebuilt.scope, "all");
    assert!(
        !audition_path.exists(),
        "audition cache file was not removed"
    );
    assert!(
        blob_files.iter().all(|path| path.is_file()),
        "rebuild touched source blobs"
    );
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let ocr_units: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM content_units WHERE version_id = ?1 AND unit_kind = 'ocr_frame'",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        let transcript_units: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM content_units WHERE version_id = ?1 AND unit_kind = 'transcript_segment'",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(ocr_units, 0);
        assert_eq!(transcript_units, 0);
        let media_frames: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_frames WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(media_frames, 0);
        let media_state: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_index_state WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(media_state, 0);
    }
    let after_ocr_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("search after rebuild");
    assert!(
        asset_for_version(&after_ocr_search.items, &version_id).is_none(),
        "old OCR remained searchable after rebuild: {after_ocr_search:?}"
    );
    let after_transcript_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("search transcript after rebuild");
    assert!(
        asset_for_version(&after_transcript_search.items, &version_id).is_none(),
        "old transcript remained searchable after rebuild: {after_transcript_search:?}"
    );

    let repair_deadline = Instant::now() + Duration::from_secs(30);
    let inspect = loop {
        let inspect = ws
            .admin
            .content_inspect(&ContentInspectParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                include_units: Some(true),
                units_limit: Some(200),
                units_cursor: None,
            })
            .expect("inspect after repair");
        if inspect
            .timed_index
            .as_ref()
            .is_some_and(|index| index.status == "done")
        {
            break inspect;
        }
        assert!(
            Instant::now() < repair_deadline,
            "media index repair did not finish: {inspect:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        inspect
            .timed_index
            .as_ref()
            .map(|index| index.status.as_str()),
        Some("done")
    );
    assert_eq!(
        subtitle_unit_snapshot(&mut ws, &asset_id, &version_id).len(),
        2,
        "sidecar subtitles should be restored by repair"
    );

    // Audition cache file missing -> rebuilt; derived_outputs cleared -> filled on hit.
    let rebuilt_audition = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition after rebuild");
    assert!(audition_path.is_file());
    assert!(
        ws.library
            .join("derived/audition")
            .join(format!("{}.wav", rebuilt_audition.cache_key))
            .is_file()
    );
    fs::remove_file(&audition_path).unwrap();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute(
            "DELETE FROM derived_outputs WHERE cache_key = ?1",
            params![rebuilt_audition.cache_key],
        )
        .unwrap();
    }
    let regenerated = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition file missing rebuild");
    assert!(audition_path.is_file());
    assert_eq!(regenerated.sha256, rebuilt_audition.sha256);
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let row: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE cache_key = ?1 AND output_kind = 'audition'",
                params![regenerated.cache_key],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(row, 1);
        db.execute(
            "DELETE FROM derived_outputs WHERE cache_key = ?1",
            params![regenerated.cache_key],
        )
        .unwrap();
    }
    let cached_hit = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition cache hit refills derived_outputs");
    assert_eq!(cached_hit.sha256, regenerated.sha256);
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let row: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE cache_key = ?1 AND output_kind = 'audition'",
                params![cached_hit.cache_key],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(row, 1);
    }
    // Corrupted cache files that still carry a RIFF prefix must be rejected
    // against the derived hash and rebuilt from the source.
    let original_wav = fs::read(&audition_path).unwrap();
    let mut corrupted = original_wav.clone();
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    fs::write(&audition_path, &corrupted).unwrap();
    let repaired_from_corruption = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition corrupted cache repaired");
    assert_eq!(repaired_from_corruption.sha256, cached_hit.sha256);
    assert_eq!(fs::read(&audition_path).unwrap(), original_wav);
    fs::write(&audition_path, &original_wav[..45]).unwrap();
    let repaired_from_truncation = ws
        .admin
        .content_audition(&ContentAuditionParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            start_ms: 0,
            end_ms: Some(1000),
            duration_ms: None,
            sample_rate_hz: None,
            channels: None,
            inline: Some(false),
        })
        .expect("audition truncated cache repaired");
    assert_eq!(repaired_from_truncation.sha256, cached_hit.sha256);
    assert_eq!(fs::read(&audition_path).unwrap(), original_wav);

    // GC removes orphaned media cache files without touching referenced or source files.
    let orphan_dir = ws.library.join("derived/media_frames/orphan/v9");
    fs::create_dir_all(&orphan_dir).unwrap();
    let orphan_path = orphan_dir.join("f9999.png");
    fs::write(&orphan_path, b"orphan").unwrap();
    ws.admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            Some("gc-media-cache"),
        )
        .expect("gc media cache");
    assert!(!orphan_path.exists(), "orphan media cache was not removed");
    assert!(audition_path.is_file(), "referenced audition cache removed");
    assert!(
        blob_files.iter().all(|path| path.is_file()),
        "gc touched source blobs"
    );

    // Re-running analysis restores OCR/transcript search after repair.
    let ocr_again = ws.run_batch(TaskKind::Ocr, &asset_id);
    assert_eq!(ocr_again.status, JobStatus::Succeeded, "{ocr_again:?}");
    let transcript_again = ws.run_batch(TaskKind::Transcription, &asset_id);
    assert_eq!(
        transcript_again.status,
        JobStatus::Succeeded,
        "{transcript_again:?}"
    );
    let restored_ocr = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("signboard".to_string()),
            ..Default::default()
        })
        .expect("search OCR after repair");
    assert!(asset_for_version(&restored_ocr.items, &version_id).is_some());
    let restored_transcript = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("orchid".to_string()),
            ..Default::default()
        })
        .expect("search transcript after repair");
    assert!(asset_for_version(&restored_transcript.items, &version_id).is_some());
}

#[test]
fn content_preview_timed_filters_by_unit_and_time_and_capabilities_omit_transcription_space() {
    if !require_ffmpeg_or_skip("phase5_2b preview/capabilities test") {
        return;
    }
    let stub = ProviderStub::start();
    let mut ws = Workspace::start();
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(0),
                max_concurrency: Some(2),
            },
            Some("preview-settings"),
        )
        .expect("settings");
    ws.configure_stub_provider(&stub, AnalysisProviderDeployment::External, Vec::new());
    let capabilities = ws
        .admin
        .analysis_capabilities(&AnalysisCapabilitiesParams {})
        .expect("capabilities");
    let stub_view = capabilities
        .providers
        .iter()
        .find(|provider| provider.provider_id == "stub")
        .expect("stub provider");
    let transcription = stub_view
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Transcription)
        .expect("transcription capability");
    assert!(transcription.space_id.is_none(), "{transcription:?}");
    assert!(transcription.dimensions.is_empty());
    assert_eq!(capabilities.tasks.len(), 5);
    let transcription_task = capabilities
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Transcription)
        .expect("transcription task");
    assert!(transcription_task.active_space_id.is_none());
    let status = ws
        .admin
        .analysis_index_status(&AnalysisIndexStatusParams { task_kind: None })
        .expect("index status");
    assert_eq!(status.heads.len(), 5);
    assert!(
        status
            .heads
            .iter()
            .all(|head| head.task_kind != TaskKind::Transcription
                || (head.head.is_none() && head.coverage.is_none()))
    );

    let clip_path = ws.root.join("media/preview.mkv");
    generate_av_clip(&clip_path, &[(0, 800, 440.0)]);
    ws.write(
        "media/preview.srt",
        sidecar_srt("lantern preview", "second lantern").as_bytes(),
    );
    let ids = ws.import_items(vec![ImportManifestItem {
        source: "media/preview.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/preview.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }]);
    let (asset_id, version_id) = ids[0].clone();
    let _ = ws.wait_media_index(&asset_id, &version_id);
    let units = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: Some("subtitle_cue".to_string()),
            limit: Some(50),
            cursor: None,
        })
        .expect("subtitle units");
    let first = units
        .items
        .iter()
        .min_by_key(|unit| unit.order_index)
        .expect("first cue");
    assert_eq!(first.track_id.as_deref(), Some("sub0"));
    assert_eq!(
        first.locator.get("relative_path").and_then(Value::as_str),
        Some("media/preview.srt")
    );
    let preview_unit = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            unit_id: Some(first.unit_id.clone()),
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("preview by unit");
    assert_eq!(preview_unit.blocks.len(), 1, "{:?}", preview_unit.blocks);
    assert_eq!(
        preview_unit.blocks[0].unit_id.as_deref(),
        Some(first.unit_id.as_str())
    );
    assert!(preview_unit.blocks[0].text.contains("lantern"));
    assert!(preview_unit.timed.is_some());
    let preview_time = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            unit_id: None,
            page: None,
            time_ms: Some(700),
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("preview by time");
    let timed_blocks: Vec<_> = preview_time
        .blocks
        .iter()
        .filter(|block| {
            block.kind == "subtitle_cue"
                && block.locator.get("start_ms").and_then(Value::as_u64) == Some(500)
        })
        .collect();
    assert!(!timed_blocks.is_empty(), "{:?}", preview_time.blocks);
    let preview_gap = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            unit_id: None,
            page: None,
            time_ms: Some(1500),
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("preview gap");
    assert!(preview_gap.blocks.is_empty(), "{:?}", preview_gap.blocks);
    let missing_unit = expect_api_error(ws.admin.content_preview(&ContentPreviewParams {
        asset_id: asset_id.clone(),
        version_id: Some(version_id.clone()),
        unit_id: Some("cu_missing".to_string()),
        page: None,
        time_ms: None,
        max_chars: None,
        limit: None,
        ..Default::default()
    }));
    assert_eq!(missing_unit.code, ErrorCode::NotFound);

    // Non-timed assets must reject timed-only reference fields explicitly.
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
        .unwrap();
    fs::write(ws.root.join("media/frame.png"), png_bytes).unwrap();
    let png_ids = ws.import_items(vec![item("media/frame.png")]);
    let (png_id, png_version) = png_ids[0].clone();
    let track_error = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(png_id.clone()),
            version_id: Some(png_version.clone()),
            sequence_name: None,
            frame_key: None,
            track_id: Some("v0".to_string()),
            time_ms: None,
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(track_error.code, ErrorCode::InvalidRequest);
    assert_eq!(track_error.details["field"], json!("reference.track_id"));
    assert_eq!(
        track_error.details["reason"],
        json!("unsupported_asset_class")
    );
    let time_error = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(png_id),
            version_id: Some(png_version),
            sequence_name: None,
            frame_key: None,
            track_id: None,
            time_ms: Some(100),
            candidate_set_id: None,
            index: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(time_error.code, ErrorCode::InvalidRequest);
    assert_eq!(time_error.details["field"], json!("reference.time_ms"));
    assert_eq!(
        time_error.details["reason"],
        json!("unsupported_asset_class")
    );
}
