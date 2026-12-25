//! Shared helpers for the phase 4.2 model-switching integration tests.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

pub fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

pub struct CoreProc {
    child: Child,
    pub runtime: PathBuf,
    pub log: PathBuf,
    finished: bool,
}

impl CoreProc {
    pub fn start_env(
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
        for key_value in envs {
            command.env(key_value.0, key_value.1);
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
                    "core did not become ready in time; log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finished = true;
    }

    pub fn stop(mut self) {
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

#[derive(Clone, Debug)]
pub struct StubConfig {
    pub calls: Vec<Value>,
    pub fail_tasks: Vec<String>,
    pub fail_limit: usize,
    pub delay_ms: u64,
    pub embedding: Vec<f32>,
    pub fail_http_status: u16,
}

impl Default for StubConfig {
    fn default() -> Self {
        Self {
            calls: Vec::new(),
            fail_tasks: Vec::new(),
            fail_limit: 0,
            delay_ms: 0,
            embedding: vec![1.0, 0.0, 0.0, 0.0],
            fail_http_status: 500,
        }
    }
}

pub struct StubServer {
    pub endpoint: String,
    pub config: Arc<Mutex<StubConfig>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StubServer {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let config = Arc::new(Mutex::new(StubConfig::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let server_config = Arc::clone(&config);
        let server_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let config = Arc::clone(&server_config);
                        std::thread::spawn(move || handle_stub_connection(stream, &config));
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
            config,
            stop,
            handle: Some(handle),
        }
    }

    pub fn calls(&self) -> Vec<Value> {
        self.config.lock().unwrap().calls.clone()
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

    pub fn set_delay(&self, delay_ms: u64) {
        self.config.lock().unwrap().delay_ms = delay_ms;
    }
}

impl Drop for StubServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_stub_connection(mut stream: TcpStream, config: &Arc<Mutex<StubConfig>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    header_end = Some(end);
                    let text = String::from_utf8_lossy(&raw[..pos]);
                    for line in text.lines().skip(1) {
                        if let Some((name, value)) = line.split_once(':')
                            && name.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && raw.len() >= end + content_length
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let Some(end) = header_end else {
        return;
    };
    let body = &raw[end..(end + content_length).min(raw.len())];
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return;
    };
    let task_kind = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let (fail_now, delay_ms, embedding, fail_status) = {
        let mut state = config.lock().unwrap();
        state.calls.push(request.clone());
        let matches = state.fail_tasks.contains(&task_kind);
        let fail_now = matches && state.fail_limit > 0;
        if fail_now && state.fail_limit != usize::MAX {
            state.fail_limit -= 1;
        }
        (
            fail_now,
            state.delay_ms,
            state.embedding.clone(),
            state.fail_http_status,
        )
    };
    if delay_ms > 0 {
        std::thread::sleep(Duration::from_millis(delay_ms));
    }
    let validation = validate_request(&task_kind, &request);
    let (status, response) = if fail_now {
        (fail_status, json!({ "error": "stub failure" }))
    } else if let Err(reason) = validation {
        (400, json!({ "error": reason }))
    } else {
        match task_kind.as_str() {
            "text_embedding" | "visual_embedding" | "ocr" | "query_embedding" => (
                200,
                json!({
                    "embedding": embedding,
                }),
            ),
            "multimodal_rerank" => {
                let count = request["input"]["frames"]
                    .as_array()
                    .map(|frames| frames.len())
                    .unwrap_or(0);
                (200, json!({ "scores": vec![0.5f64; count] }))
            }
            "semantic_analysis" => {
                let keys: Vec<String> = request["input"]["frame_manifest"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| {
                                item.get("frame_key")
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                (
                    200,
                    json!({
                        "summary": "stub summary",
                        "description": "stub description",
                        "tags": [],
                        "applicable_scenes": [],
                        "confidence": 0.9,
                        "frames_seen": keys,
                    }),
                )
            }
            _ => (400, json!({ "error": "unknown task" })),
        }
    };
    let body_bytes = serde_json::to_vec(&response).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        if (200..300).contains(&status) {
            "OK"
        } else {
            "Error"
        },
        body_bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body_bytes);
    let _ = stream.flush();
}

fn validate_request(task_kind: &str, request: &Value) -> Result<(), String> {
    let unit = request
        .get("unit")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing unit".to_string())?;
    let input = request
        .get("input")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing input".to_string())?;
    let unit_digest = unit
        .get("input_digest")
        .and_then(Value::as_str)
        .filter(|value| value.len() == 64)
        .ok_or_else(|| "missing unit.input_digest".to_string())?;
    let input_digest = input
        .get("input_digest")
        .and_then(Value::as_str)
        .filter(|value| value.len() == 64)
        .ok_or_else(|| "missing input.input_digest".to_string())?;
    if unit_digest != input_digest {
        return Err("unit/input digest mismatch".to_string());
    }
    match task_kind {
        "text_embedding" => {
            if unit.get("unit_kind").and_then(Value::as_str) != Some("asset")
                || unit
                    .get("asset_id")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
                || unit
                    .get("version_id")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
                || !input.get("text").is_some_and(Value::is_string)
            {
                return Err("invalid text_embedding input".to_string());
            }
        }
        "visual_embedding" | "ocr" => {
            let frame_key = unit
                .get("frame_key")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "missing frame_key".to_string())?;
            if input.get("frame_key").and_then(Value::as_str) != Some(frame_key)
                || input
                    .get("image_base64")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
            {
                return Err("invalid frame input".to_string());
            }
        }
        "query_embedding" => {
            let modality = unit
                .get("modality")
                .and_then(Value::as_str)
                .filter(|value| matches!(*value, "text" | "visual"))
                .ok_or_else(|| "missing modality".to_string())?;
            if unit.get("unit_kind").and_then(Value::as_str) != Some("query")
                || input.get("modality").and_then(Value::as_str) != Some(modality)
                || input
                    .get("text")
                    .and_then(Value::as_str)
                    .is_none_or(|text| text.trim().is_empty())
            {
                return Err("invalid query_embedding input".to_string());
            }
        }
        "multimodal_rerank" => {
            if !input
                .get("frames")
                .and_then(Value::as_array)
                .is_some_and(|frames| (2..=5).contains(&frames.len()))
            {
                return Err("invalid rerank input".to_string());
            }
        }
        "semantic_analysis" => {
            if !input.get("frame_manifest").is_some_and(Value::is_array) {
                return Err("missing frame_manifest".to_string());
            }
        }
        _ => return Err("unknown task".to_string()),
    }
    Ok(())
}

pub struct Workspace {
    pub _tmp: TempDir,
    pub library: PathBuf,
    pub runtime: PathBuf,
    pub log: PathBuf,
    pub samples_root: PathBuf,
    pub proc: Option<CoreProc>,
    pub admin: ApiClient,
    root_id: Option<String>,
}

impl Workspace {
    pub fn start() -> Self {
        Self::start_env(&[])
    }

    pub fn start_env(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        fs::create_dir_all(&samples_root).expect("samples root");
        samples::write_sample_tree(&samples_root).expect("write sample tree");
        let mut envs = vec![("SHIORI_ALLOW_TEST_FAULTS", "1")];
        envs.extend_from_slice(extra_envs);
        let (proc, admin) = CoreProc::start_env(&library, &runtime, &log, &envs);
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            samples_root,
            proc: Some(proc),
            admin,
            root_id: None,
        }
    }

    pub fn start_core(&mut self, envs: &[(&str, &str)]) {
        let mut all_envs = vec![("SHIORI_ALLOW_TEST_FAULTS", "1")];
        all_envs.extend_from_slice(envs);
        let (proc, admin) = CoreProc::start_env(&self.library, &self.runtime, &self.log, &all_envs);
        self.proc = Some(proc);
        self.admin = admin;
    }

    pub fn restart(&mut self, envs: &[(&str, &str)]) {
        self.stop();
        self.start_core(envs);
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

    pub fn import_codes(&mut self, codes: &[SampleCode]) -> HashMap<SampleCode, ImportedAsset> {
        if self.root_id.is_none() {
            let root = self
                .admin
                .admin_import_root_add(
                    &AddImportRootParams {
                        path: self.samples_root.to_string_lossy().into_owned(),
                        label: Some("samples".to_string()),
                    },
                    None,
                )
                .expect("add root")
                .root
                .root_id;
            self.root_id = Some(root);
        }
        let root_id = self.root_id.clone().unwrap();
        let manifest = ImportManifest {
            items: codes
                .iter()
                .map(|code| ImportManifestItem {
                    source: code.relative_path().to_string(),
                    files: None,
                    metadata: Some(samples::sample_metadata(*code)),
                    frame_structure: Some(samples::sample_frame_structure(*code)),
                    placement: None,
                })
                .collect(),
        };
        let plan = self
            .admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    manifest,
                    upload_id: None,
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
        let job = wait_job(&mut self.admin, &commit.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "import failed: {job:?}");
        let JobResult::ImportCommit(result) = job.result.expect("job result") else {
            panic!("expected import_commit result");
        };
        codes
            .iter()
            .zip(result.items)
            .map(|(code, item)| {
                (
                    *code,
                    ImportedAsset {
                        asset_id: item.asset_id.unwrap(),
                        version_id: item.version_id.unwrap(),
                    },
                )
            })
            .collect()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Debug)]
pub struct ImportedAsset {
    pub asset_id: String,
    #[allow(dead_code)]
    pub version_id: String,
}

pub fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

pub fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let job = admin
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

pub fn open_db(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

#[allow(clippy::too_many_arguments)]
pub fn configure_provider(
    admin: &mut ApiClient,
    provider_id: &str,
    endpoint: &str,
    model: &str,
    version: &str,
    capabilities: Vec<TaskKind>,
    cost_cents_per_call: u64,
    enabled: bool,
    deployment: AnalysisProviderDeployment,
    local_capabilities: Vec<TaskKind>,
    shared_image_text_space: bool,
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
                enabled: Some(enabled),
                deployment,
                local_capabilities,
                shared_image_text_space,
            },
            None,
        )
        .expect("set provider");
}

pub fn set_policy(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    enabled: bool,
    trigger: AnalysisTrigger,
    windows: Option<Vec<AnalysisWindow>>,
    provider_id: Option<&str>,
    outbound_authorized: bool,
) {
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind,
                enabled,
                trigger,
                windows,
                provider_id: provider_id.map(str::to_string),
                outbound_authorized,
            },
            None,
        )
        .expect("set policy");
}

pub fn set_settings(
    admin: &mut ApiClient,
    timezone: &str,
    daily_budget_cents: u64,
    max_concurrency: u32,
) {
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some(timezone.to_string()),
                daily_budget_cents: Some(daily_budget_cents),
                max_concurrency: Some(max_concurrency),
            },
            None,
        )
        .expect("set settings");
}

pub fn submit_batch(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    asset_ids: Vec<String>,
    retry_failed: bool,
) -> JobView {
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind,
                asset_ids: Some(asset_ids),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(retry_failed),
            },
            None,
        )
        .expect("batch submit");
    wait_job(admin, &submit.job_id)
}

pub fn switch_preview(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    provider_id: &str,
    asset_ids: Option<Vec<String>>,
) -> AnalysisSwitchPreviewResult {
    admin
        .analysis_switch_preview(&AnalysisSwitchParams {
            targets: vec![AnalysisSwitchTarget {
                task_kind,
                provider_id: provider_id.to_string(),
            }],
            asset_ids,
            asset_class: None,
            collection_id: None,
            retry_failed: None,
        })
        .expect("switch preview")
}

pub fn submit_switch(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    provider_id: &str,
    asset_ids: Option<Vec<String>>,
    retry_failed: bool,
    key: Option<&str>,
) -> AnalysisSwitchSubmitResult {
    admin
        .analysis_switch_submit(
            &AnalysisSwitchParams {
                targets: vec![AnalysisSwitchTarget {
                    task_kind,
                    provider_id: provider_id.to_string(),
                }],
                asset_ids,
                asset_class: None,
                collection_id: None,
                retry_failed: Some(retry_failed),
            },
            key,
        )
        .expect("switch submit")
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
