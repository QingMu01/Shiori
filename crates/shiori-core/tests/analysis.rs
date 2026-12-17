use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
        Self {
            child: command.spawn().expect("spawn shiori-core"),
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

    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
        Self::start_env(library, runtime, log, &[])
    }

    fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(8);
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
                    "core did not become ready in time; log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finished = true;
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

#[derive(Default)]
struct StubConfig {
    calls: Vec<Value>,
    active: usize,
    max_active: usize,
    fail_tasks: Vec<String>,
    fail_frames: Vec<String>,
    fail_limit: usize,
    delay_ms: u64,
}

struct StubServer {
    endpoint: String,
    config: Arc<Mutex<StubConfig>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    calls: Arc<AtomicUsize>,
}

impl StubServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let config = Arc::new(Mutex::new(StubConfig::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let server_config = Arc::clone(&config);
        let server_stop = Arc::clone(&stop);
        let server_calls = Arc::clone(&calls);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let config = Arc::clone(&server_config);
                        let calls = Arc::clone(&server_calls);
                        std::thread::spawn(move || {
                            handle_stub_connection(stream, &config, &calls);
                        });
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
            calls,
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn calls(&self) -> Vec<Value> {
        self.config.lock().unwrap().calls.clone()
    }

    fn max_active(&self) -> usize {
        self.config.lock().unwrap().max_active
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

fn handle_stub_connection(
    mut stream: TcpStream,
    config: &Arc<Mutex<StubConfig>>,
    calls: &Arc<AtomicUsize>,
) {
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
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    header_end = Some(end);
                    let text = String::from_utf8_lossy(&raw[..pos]);
                    for line in text.lines() {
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
    let body = &raw[end..end + content_length.min(raw.len().saturating_sub(end))];
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return;
    };
    let task_kind = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let frame_key = request
        .pointer("/unit/frame_key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    calls.fetch_add(1, Ordering::SeqCst);
    let (fail_now, sleep_ms, frame_keys) = {
        let mut state = config.lock().unwrap();
        state.calls.push(request.clone());
        state.active += 1;
        state.max_active = state.max_active.max(state.active);
        let matches = state.fail_tasks.contains(&task_kind)
            || (!frame_key.is_empty() && state.fail_frames.contains(&frame_key));
        let fail_now = matches && state.fail_limit > 0;
        if fail_now && state.fail_limit != usize::MAX {
            state.fail_limit -= 1;
        }
        let frame_keys = request["input"]["frame_manifest"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        item.get("frame_key")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        (fail_now, state.delay_ms, frame_keys)
    };
    if sleep_ms > 0 {
        std::thread::sleep(Duration::from_millis(sleep_ms));
    }
    let response = if fail_now {
        (500, json!({ "error": "stub failure" }))
    } else {
        match task_kind.as_str() {
            "semantic_analysis" => (
                200,
                json!({
                    "summary": "stub semantic summary",
                    "description": "stub semantic description",
                    "tags": ["向上爆发", "灰白"],
                    "applicable_scenes": ["角色脚下"],
                    "confidence": 0.87,
                    "frames_seen": frame_keys
                }),
            ),
            "text_embedding" => (200, json!({ "embedding": [0.1, 0.2, 0.3, 0.4] })),
            "visual_embedding" => (200, json!({ "embedding": [0.5, 0.6, 0.7] })),
            _ => (400, json!({ "error": "unknown task" })),
        }
    };
    {
        let mut state = config.lock().unwrap();
        state.active = state.active.saturating_sub(1);
    }
    let body_bytes = serde_json::to_vec(&response.1).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.0,
        if response.0 == 200 { "OK" } else { "Error" },
        body_bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body_bytes);
    let _ = stream.flush();
}

fn make_workspace() -> (TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    (tmp, library, runtime, log, samples_root)
}

fn import_samples(
    admin: &mut ApiClient,
    samples_root: &Path,
) -> HashMap<SampleCode, ImportedAsset> {
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add root")
        .root
        .root_id;
    let manifest = ImportManifest {
        items: SampleCode::ALL
            .iter()
            .map(|code| ImportManifestItem {
                source: code.relative_path().to_string(),
                files: None,
                metadata: Some(samples::sample_metadata(*code)),
                frame_structure: Some(samples::sample_frame_structure(*code)),
            })
            .collect(),
    };
    let plan = admin
        .assets_import_plan(&ImportPlanParams { root_id, manifest }, None)
        .expect("plan");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "import failed: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    SampleCode::ALL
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

#[derive(Clone, Debug)]
struct ImportedAsset {
    asset_id: String,
    #[allow(dead_code)]
    version_id: String,
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    let deadline = Instant::now() + Duration::from_secs(20);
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

fn configure_provider(
    admin: &mut ApiClient,
    server: &StubServer,
    cost: u64,
    capabilities: Vec<TaskKind>,
) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities,
                cost_cents_per_call: cost,
                api_key_env: None,
                enabled: Some(true),
            },
            None,
        )
        .expect("set provider");
}

#[test]
fn manual_semantic_batch_and_coverage_smoke() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let assets = import_samples(&mut admin, &samples_root);
    assert_eq!(server.call_count(), 0);

    // Default library: manual semantic preview is restricted, no calls.
    let semantic = AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: Some(vec![
            assets[&SampleCode::A].asset_id.clone(),
            assets[&SampleCode::B].asset_id.clone(),
            assets[&SampleCode::C].asset_id.clone(),
        ]),
        retry_failed: Some(false),
    };
    let preview = admin.analysis_batch_preview(&semantic).expect("preview");
    assert_eq!(preview.eligible_assets, 3);
    assert_eq!(preview.pending_units, 0);
    assert_eq!(preview.restricted_units, 3);
    assert_eq!(preview.estimated_calls, 0);
    assert_eq!(
        preview.wait_reason.as_deref(),
        Some("outbound_not_authorized")
    );

    configure_provider(&mut admin, &server, 2, vec![TaskKind::SemanticAnalysis]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::SemanticAnalysis,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: true,
            },
            None,
        )
        .expect("policy");

    let preview = admin.analysis_batch_preview(&semantic).expect("preview2");
    assert_eq!(preview.pending_units, 3);
    assert_eq!(preview.restricted_units, 0);
    assert_eq!(preview.estimated_calls, 3);
    assert_eq!(preview.estimated_cost_cents, 6);
    assert_eq!(preview.wait_reason, None);

    let submit1 = admin
        .analysis_batch_submit(&semantic, None)
        .expect("submit1");
    let submit2 = admin
        .analysis_batch_submit(&semantic, None)
        .expect("submit2");
    assert_eq!(submit1.job_id, submit2.job_id);
    assert_eq!(submit1.unit_count, 3);
    assert_eq!(submit1.reused_count, 0);
    let job = wait_job(&mut admin, &submit1.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "batch failed: {job:?}");
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch result: {job:?}");
    };
    assert_eq!(result.counts.total, 3);
    assert_eq!(result.counts.succeeded, 3);
    assert_eq!(server.call_count(), 3);
    let calls = server.calls();
    assert!(
        calls
            .iter()
            .all(|call| call["task_kind"] == "semantic_analysis")
    );
    let a_call = calls
        .iter()
        .find(|call| call["input"]["asset_id"] == json!(assets[&SampleCode::A].asset_id))
        .expect("semantic call for asset A");
    assert!(a_call["input"]["image_base64"].as_str().unwrap().len() > 20);
    assert_eq!(
        a_call["input"]["frame_manifest"].as_array().unwrap().len(),
        7
    );

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    assert_eq!(coverage.total_active, 4);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 3);
    let semantic_cov = &coverage.tasks[0];
    assert_eq!(semantic_cov.covered_assets, 3);
    assert_eq!(semantic_cov.pending_assets, 1);

    // Results are derived suggestions only: authoritative metadata has no changes.
    let got = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: assets[&SampleCode::A].asset_id.clone(),
                version_id: None,
            }],
        })
        .expect("get asset");
    let asset = got.items[0].asset.as_ref().unwrap();
    assert_eq!(asset.metadata_revision, 1);
    assert_eq!(
        asset.metadata.fields.description.as_deref(),
        Some("向上爆发系列，灰白能量从底部向上展开。")
    );

    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 6);
    assert_eq!(usage.entries.len(), 3);

    proc.stop();
}

fn set_policy(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    trigger: AnalysisTrigger,
    windows: Option<Vec<AnalysisWindow>>,
    provider_id: Option<&str>,
    outbound: bool,
) {
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind,
                enabled: true,
                trigger,
                windows,
                provider_id: provider_id.map(str::to_string),
                outbound_authorized: outbound,
            },
            None,
        )
        .expect("set policy");
}

#[test]
fn visual_batch_partial_retry_and_provider_switch() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let assets = import_samples(&mut admin, &samples_root);
    configure_provider(
        &mut admin,
        &server,
        2,
        vec![
            TaskKind::SemanticAnalysis,
            TaskKind::TextEmbedding,
            TaskKind::VisualEmbedding,
        ],
    );
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(1000),
                max_concurrency: Some(3),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    {
        let mut config = server.config.lock().unwrap();
        config.fail_frames = vec!["f03".to_string()];
        config.fail_limit = usize::MAX;
    }
    let scope = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![
            assets[&SampleCode::A].asset_id.clone(),
            assets[&SampleCode::B].asset_id.clone(),
            assets[&SampleCode::C].asset_id.clone(),
        ]),
        retry_failed: Some(false),
    };
    let preview = admin.analysis_batch_preview(&scope).expect("preview");
    // 7 applicable non-empty frames for each of A, B, C.
    assert_eq!(preview.eligible_assets, 3);
    assert_eq!(preview.pending_units, 21);
    assert_eq!(preview.estimated_calls, 21);
    assert_eq!(preview.estimated_cost_cents, 42);
    let submit = admin.analysis_batch_submit(&scope, None).expect("submit");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch");
    };
    assert_eq!(result.counts.total, 21);
    assert_eq!(result.counts.succeeded, 18);
    assert_eq!(result.counts.failed, 3);
    assert_eq!(server.call_count(), 21);
    assert!(
        server
            .calls()
            .iter()
            .all(|call| call["task_kind"] == "visual_embedding")
    );
    assert!(
        server
            .calls()
            .iter()
            .any(|call| call["unit"]["frame_key"] == "f03")
    );
    assert_eq!(
        server.calls()[0]["input"]["frame"]["source_file"],
        "primary"
    );
    assert!(
        server.calls()[0]["input"]["image_base64"]
            .as_str()
            .unwrap()
            .len()
            > 20
    );

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    let visual = &coverage.tasks[2];
    assert_eq!(visual.partial_assets, 3);
    assert_eq!(visual.covered_assets, 0);
    assert_eq!(coverage.visual_partial_sequences.len(), 3);
    assert_eq!(coverage.visual_partial_sequences[0].processed_frames, 6);
    assert_eq!(coverage.visual_partial_sequences[0].applicable_frames, 7);

    // Retry only failed units; successful frames are reused.
    {
        let mut config = server.config.lock().unwrap();
        config.fail_frames.clear();
        config.fail_limit = 0;
    }
    let retry_scope = AnalysisBatchParams {
        retry_failed: Some(true),
        ..scope.clone()
    };
    let retry_preview = admin
        .analysis_batch_preview(&retry_scope)
        .expect("retry preview");
    assert_eq!(retry_preview.reusable_units, 18);
    assert_eq!(retry_preview.pending_units, 3);
    assert_eq!(retry_preview.estimated_calls, 3);
    assert_eq!(retry_preview.estimated_cost_cents, 6);
    let retry = admin
        .analysis_batch_submit(&retry_scope, None)
        .expect("retry submit");
    assert_eq!(retry.reused_count, 18);
    assert_eq!(retry.unit_count, 3);
    let retry_job = wait_job(&mut admin, &retry.job_id);
    assert_eq!(
        retry_job.status,
        JobStatus::Succeeded,
        "retry: {retry_job:?}"
    );
    assert_eq!(server.call_count(), 24);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage2");
    assert_eq!(coverage.tasks[2].covered_assets, 3);
    assert_eq!(coverage.tasks[2].partial_assets, 0);
    assert!(coverage.visual_partial_sequences.is_empty());

    // Switching the provider/model invalidates coverage and reuse; old rows stay.
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model-v2".to_string(),
                version: "2".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 2,
                api_key_env: None,
                enabled: Some(true),
            },
            None,
        )
        .expect("switch provider");
    let switched_preview = admin
        .analysis_batch_preview(&scope)
        .expect("switched preview");
    assert_eq!(switched_preview.reusable_units, 0);
    assert_eq!(switched_preview.pending_units, 21);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage3");
    assert_eq!(coverage.tasks[2].covered_assets, 0);
    assert_eq!(coverage.tasks[2].partial_assets, 0);
    assert_eq!(coverage.tasks[2].pending_assets, 4);
    {
        let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM analysis_vectors", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 21, "old vectors must be retained");
    }

    proc.stop();
}

#[test]
fn metadata_write_with_auto_text_embedding_and_default_zero_calls() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let assets = import_samples(&mut admin, &samples_root);
    let session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "writer".to_string(),
                display_name: Some("Writer".to_string()),
            },
            adapter: "mcp".to_string(),
            client_name: Some("writer".to_string()),
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    let mut writer = ApiClient::connect_data(&runtime, session.token.clone()).expect("data client");

    let update = |client: &mut ApiClient, asset_id: &str, rev: u64, text: &str| {
        client
            .assets_update_metadata(
                &UpdateMetadataParams {
                    dry_run: None,
                    items: vec![UpdateMetadataItem {
                        asset_id: asset_id.to_string(),
                        expected_metadata_revision: rev,
                        expected_version: None,
                        patch: MetadataPatch {
                            summary: Some(text.to_string()),
                            ..MetadataPatch::default()
                        },
                    }],
                },
                None,
            )
            .expect("update")
    };

    // Default configuration: client metadata write causes zero Core calls.
    let result = update(
        &mut writer,
        &assets[&SampleCode::A].asset_id,
        1,
        "new summary 1",
    );
    assert_eq!(result.items[0].status, UpdateMetadataItemStatus::Updated);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(server.call_count(), 0);

    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::SemanticAnalysis, TaskKind::TextEmbedding],
    );
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(50),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    // Enabling auto does not backfill existing assets.
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.call_count(), 0);

    // Next metadata write triggers only text_embedding.
    let result = update(
        &mut writer,
        &assets[&SampleCode::A].asset_id,
        2,
        "new summary 2",
    );
    assert_eq!(result.items[0].status, UpdateMetadataItemStatus::Updated);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if server.call_count() >= 1
            && admin
                .analysis_coverage(&AnalysisCoverageParams::default())
                .unwrap()
                .tasks[1]
                .covered_assets
                == 1
        {
            break;
        }
        assert!(Instant::now() < deadline, "text embedding did not complete");
        std::thread::sleep(Duration::from_millis(30));
    }
    let calls = server.calls();
    assert!(
        calls
            .iter()
            .all(|call| call["task_kind"] == "text_embedding")
    );
    assert!(
        calls[0]["input"]["text"]
            .as_str()
            .unwrap()
            .contains("new summary 2")
    );
    assert_eq!(server.call_count(), 1);

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    assert_eq!(coverage.tasks[1].covered_assets, 1);
    // Visual remains untouched/not called.
    assert_eq!(coverage.tasks[2].units_total, 0);

    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 1);
    assert_eq!(usage.entries.len(), 1);
    assert_eq!(usage.entries[0].task_kind, TaskKind::TextEmbedding);

    proc.stop();
}

#[test]
fn budget_concurrency_and_next_day_resume() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 80;
    }
    let day1_env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T10:00:00Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(&library, &runtime, &log, &day1_env);
    let assets = import_samples(&mut admin, &samples_root);
    configure_provider(&mut admin, &server, 2, vec![TaskKind::VisualEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
                max_concurrency: Some(3),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );

    let batch1 = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![
            assets[&SampleCode::A].asset_id.clone(),
            assets[&SampleCode::B].asset_id.clone(),
        ]),
        retry_failed: Some(false),
    };
    let batch2 = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![
            assets[&SampleCode::C].asset_id.clone(),
            assets[&SampleCode::D].asset_id.clone(),
        ]),
        retry_failed: Some(false),
    };
    let submit1 = admin.analysis_batch_submit(&batch1, None).expect("submit1");
    let submit2 = admin.analysis_batch_submit(&batch2, None).expect("submit2");
    let job1 = wait_job(&mut admin, &submit1.job_id);
    let job2 = wait_job(&mut admin, &submit2.job_id);
    assert_eq!(server.call_count(), 5, "budget allows exactly 5 calls");
    assert!(server.max_active() <= 3, "max active must be <= 3");
    assert!(server.max_active() >= 2, "calls should overlap");
    assert!(matches!(
        job1.status,
        JobStatus::Partial | JobStatus::Failed
    ));
    let Some(JobResult::AnalysisBatch(result1)) = &job1.result else {
        panic!("expected analysis_batch job1");
    };
    assert_eq!(result1.counts.total, 14);
    assert_eq!(result1.counts.succeeded, 5);
    assert_eq!(result1.counts.waiting, 9);
    let Some(JobResult::AnalysisBatch(result2)) = &job2.result else {
        panic!("expected analysis_batch job2");
    };
    assert_eq!(result2.counts.total, 8);
    assert_eq!(result2.counts.succeeded, 0);
    assert_eq!(result2.counts.waiting, 8);
    assert_eq!(job2.status, JobStatus::Failed);

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    let visual = &coverage.tasks[2];
    assert_eq!(visual.waiting_assets, 3);
    assert_eq!(visual.waiting.get("waiting_budget"), Some(&17));
    assert_eq!(visual.partial_assets, 1); // first asset has 5 of 7 frames processed
    assert!(!coverage.visual_partial_sequences.is_empty());

    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage day1");
    assert_eq!(usage.day, "2026-12-17");
    assert_eq!(usage.daily_budget_cents, 10);
    assert_eq!(usage.spent_cents, 10);
    assert_eq!(usage.reserved_cents, 0);
    assert_eq!(usage.remaining_cents, 0);
    assert_eq!(usage.entries.len(), 5);
    assert_eq!(usage.entries.iter().map(|e| e.cost_cents).sum::<u64>(), 10);
    assert!(usage.entries.iter().all(|e| e.status == "succeeded"));

    proc.stop();

    // Restart on the next local day: queued units resume under the same policy.
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 20;
    }
    let (proc2, mut admin2) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-18T10:00:00Z"),
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if server.call_count() >= 10 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "next day calls did not run: {}",
            server.call_count()
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.call_count(), 10, "next day allows another 5 calls");
    assert!(server.max_active() <= 3);
    let usage2 = admin2
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage day2");
    assert_eq!(usage2.day, "2026-12-18");
    assert_eq!(usage2.spent_cents, 10);
    assert_eq!(usage2.entries.len(), 5);
    let usage1 = admin2
        .analysis_usage(&AnalysisUsageParams {
            day: Some("2026-12-17".to_string()),
        })
        .expect("usage day1 later");
    assert_eq!(usage1.spent_cents, 10);
    assert_eq!(usage1.entries.len(), 5);
    let coverage2 = admin2
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage2");
    assert_eq!(coverage2.tasks[2].waiting.get("waiting_budget"), Some(&12));
    proc2.stop();
}

#[test]
fn scheduled_window_restart_and_window_close_partial() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 80;
    }
    let (proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T00:30:00Z"),
        ],
    );
    import_samples(&mut admin, &samples_root);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::VisualEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("+08:00".to_string()),
                daily_budget_cents: Some(200),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Scheduled,
        Some(vec![AnalysisWindow {
            start_local: "09:00".to_string(),
            end_local: "10:00".to_string(),
        }]),
        Some("stub"),
        true,
    );
    // 00:30 UTC is 08:30 local: outside the 09:00-10:00 window.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("coverage");
        let visual = &coverage.tasks[2];
        if visual.units_total == 22 && visual.waiting.get("outside_schedule") == Some(&22) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "outside-window units not waiting: {:?}",
            visual
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.call_count(), 0, "no dispatch outside window");
    proc.stop();

    // Restart inside the window (09:30 local): process part of the backlog.
    let (proc2, mut admin2) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T01:30:00Z"),
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let coverage = admin2
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov");
        if coverage.tasks[2].units_succeeded >= 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no in-window progress: {:?}",
            coverage.tasks[2]
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    proc2.stop();
    let (proc3, mut admin3) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T02:30:00Z"),
        ],
    );
    // Restart after window close (10:30 local).
    std::thread::sleep(Duration::from_millis(250));
    let calls_after_close = server.call_count();
    let coverage = admin3
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    let visual = &coverage.tasks[2];
    let succeeded = visual.units_succeeded;
    assert!(
        succeeded >= 2,
        "completed frames must be preserved across restart: {visual:?}"
    );
    assert!(
        succeeded < 22,
        "window should stop with partial progress: {visual:?}"
    );
    assert_eq!(
        visual.waiting.get("outside_schedule"),
        Some(&(22 - succeeded)),
        "remaining units wait for the next window: {visual:?}"
    );
    assert!(!coverage.visual_partial_sequences.is_empty());
    let partial = &coverage.visual_partial_sequences[0];
    assert!(partial.processed_frames > 0);
    assert!(partial.processed_frames < partial.applicable_frames);
    assert_eq!(
        calls_after_close, succeeded as usize,
        "completed frames reused and no calls after window close"
    );
    proc3.stop();
}

#[test]
fn crash_during_call_recovers_unknown_and_retry_failed() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 500;
    }
    let env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-12-17T10:00:00Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(&library, &runtime, &log, &env);
    let assets = import_samples(&mut admin, &samples_root);
    configure_provider(&mut admin, &server, 2, vec![TaskKind::VisualEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let scope = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![assets[&SampleCode::D].asset_id.clone()]),
        retry_failed: Some(false),
    };
    let submit = admin.analysis_batch_submit(&scope, None).expect("submit");
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.call_count() == 0 {
        assert!(Instant::now() < deadline, "provider was not called");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    proc.kill();

    // Restart; the in-flight call is unknown/failed, never auto-retried.
    drop(server);
    let (_proc2, mut admin2) = CoreProc::start_env(&library, &runtime, &log, &env);
    let job = wait_job(&mut admin2, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "job after crash: {job:?}");
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch result");
    };
    assert_eq!(result.counts.total, 1);
    assert_eq!(result.counts.succeeded, 0);
    assert_eq!(result.counts.failed, 1);
    let error = result.items[0].error.as_ref().expect("unit error");
    assert_eq!(error.reason, "result_unknown");
    let usage = admin2
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.entries.len(), 1);
    assert_eq!(usage.entries[0].status, "unknown");
    assert_eq!(usage.spent_cents, 2);
    let coverage = admin2
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    assert_eq!(coverage.tasks[2].failed_assets, 1);
    assert_eq!(coverage.tasks[2].waiting_assets, 0);

    // Retry failed requeues the unknown unit and consumes budget again.
    let server2 = StubServer::start();
    admin2
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server2.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 2,
                api_key_env: None,
                enabled: Some(true),
            },
            None,
        )
        .expect("provider2");
    let retry_scope = AnalysisBatchParams {
        retry_failed: Some(true),
        ..scope.clone()
    };
    let preview = admin2
        .analysis_batch_preview(&retry_scope)
        .expect("preview");
    assert_eq!(preview.pending_units, 1);
    assert_eq!(preview.reusable_units, 0);
    let retry = admin2
        .analysis_batch_submit(&retry_scope, None)
        .expect("retry");
    let retry_job = wait_job(&mut admin2, &retry.job_id);
    assert_eq!(
        retry_job.status,
        JobStatus::Succeeded,
        "retry: {retry_job:?}"
    );
    assert_eq!(server2.call_count(), 1);
    let usage = admin2
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage2");
    assert_eq!(usage.spent_cents, 4);
    assert_eq!(usage.entries.len(), 2);
    let coverage = admin2
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov2");
    assert_eq!(coverage.tasks[2].covered_assets, 1);
    _proc2.stop();
}

#[test]
fn paused_and_revoked_authorization_never_calls_provider_and_hides_secrets() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[("SHIORI_TEST_PROVIDER_KEY", "super-secret-value-123")],
    );
    let assets = import_samples(&mut admin, &samples_root);
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "secret-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 3,
                api_key_env: Some("SHIORI_TEST_PROVIDER_KEY".to_string()),
                enabled: Some(true),
            },
            None,
        )
        .expect("provider");
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    // Pause derived before submitting; then revoke outbound authorization.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let scope = AnalysisBatchParams {
        task_kind: TaskKind::VisualEmbedding,
        asset_ids: Some(vec![assets[&SampleCode::D].asset_id.clone()]),
        retry_failed: Some(false),
    };
    let preview = admin
        .analysis_batch_preview(&scope)
        .expect("preview paused");
    assert_eq!(preview.restricted_units, 1);
    assert_eq!(preview.pending_units, 0);
    assert_eq!(preview.wait_reason.as_deref(), Some("derived_paused"));
    let submit = admin
        .analysis_batch_submit(&scope, None)
        .expect("submit paused");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed);
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch");
    };
    assert_eq!(result.counts.waiting, 1);
    assert_eq!(
        result.items[0].wait_reason.as_deref(),
        Some("derived_paused")
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        false,
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server.call_count(), 0, "no outbound calls while paused");
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    assert_eq!(coverage.tasks[2].waiting_assets, 1);
    assert!(coverage.tasks[2].waiting.contains_key("derived_paused"));

    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov2");
        if coverage.tasks[2].waiting.get("outbound_not_authorized") == Some(&1) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "outbound wait reason missing: {:?}",
            coverage.tasks[2]
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server.call_count(), 0, "no calls without authorization");

    // Removing the provider produces provider_missing and keeps zero calls.
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    admin
        .analysis_provider_remove(
            &RemoveAnalysisProviderParams {
                provider_id: "stub".to_string(),
            },
            None,
        )
        .expect("remove provider");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov3");
        if coverage.tasks[2].waiting.get("provider_missing") == Some(&1) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "provider_missing wait reason missing: {:?}",
            coverage.tasks[2]
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    let preview = admin
        .analysis_batch_preview(&scope)
        .expect("preview missing");
    assert_eq!(preview.restricted_units, 1);
    assert_eq!(preview.wait_reason.as_deref(), Some("provider_missing"));
    assert_eq!(server.call_count(), 0);

    // Secrets never appear in state/audit/logs/provider metadata.
    let providers = admin.analysis_provider_list().expect("providers");
    assert!(providers.providers.is_empty());
    let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
    let audit: String = db
        .query_row(
            "SELECT COALESCE(GROUP_CONCAT(detail_json), '') FROM audit_events",
            [],
            |row| row.get(0),
        )
        .unwrap_or_default();
    assert!(!audit.contains("super-secret-value-123"));
    let log_text = fs::read_to_string(&log).unwrap_or_default();
    assert!(!log_text.contains("super-secret-value-123"));
    let coverage_json = serde_json::to_string(
        &admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov4"),
    )
    .unwrap();
    assert!(!coverage_json.contains("super-secret-value-123"));
    proc.stop();
}

#[test]
fn old_delayed_text_embedding_not_counted_after_input_change() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    {
        let mut config = server.config.lock().unwrap();
        config.delay_ms = 350;
    }
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let assets = import_samples(&mut admin, &samples_root);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    let session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "writer".to_string(),
                display_name: Some("Writer".to_string()),
            },
            adapter: "mcp".to_string(),
            client_name: Some("writer".to_string()),
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue");
    let mut writer = ApiClient::connect_data(&runtime, session.token.clone()).expect("data client");
    let asset_id = assets[&SampleCode::A].asset_id.clone();
    let update = |client: &mut ApiClient, rev: u64, summary: &str| {
        client
            .assets_update_metadata(
                &UpdateMetadataParams {
                    dry_run: None,
                    items: vec![UpdateMetadataItem {
                        asset_id: asset_id.clone(),
                        expected_metadata_revision: rev,
                        expected_version: None,
                        patch: MetadataPatch {
                            summary: Some(summary.to_string()),
                            ..MetadataPatch::default()
                        },
                    }],
                },
                None,
            )
            .expect("update");
    };
    update(&mut writer, 1, "old summary");
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.call_count() == 0 {
        assert!(Instant::now() < deadline, "old call not started");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Change metadata while the old call is still in flight.
    update(&mut writer, 2, "new summary");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("cov");
        if coverage.tasks[1].covered_assets == 1
            && server.call_count() >= 2
            && coverage.tasks[1].units_succeeded >= 1
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "new embedding did not complete: {:?}",
            coverage.tasks[1]
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(450));
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov2");
    assert_eq!(coverage.tasks[1].covered_assets, 1);
    assert_eq!(coverage.tasks[1].partial_assets, 0);
    let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
    let vectors: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_vectors WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(vectors >= 2, "old delayed vector kept under old digest key");
    let stale_units: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_units
             WHERE task_kind = 'text_embedding' AND status = 'skipped'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        stale_units, 1,
        "old delayed unit must be marked skipped/stale"
    );
    // Current coverage only matches the newest digest; old result is not counted.
    let valid: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_vectors WHERE task_kind = 'text_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(valid, 2);
    proc.stop();
}

#[test]
fn coverage_separates_authoritative_descriptions_and_excludes_trashed() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add root")
        .root
        .root_id;
    let mut items = Vec::new();
    for code in SampleCode::ALL {
        let mut metadata = samples::sample_metadata(code);
        if matches!(code, SampleCode::A | SampleCode::B) {
            metadata.description = Some(format!("manual description {}", code.relative_path()));
        } else {
            metadata.description = None;
        }
        items.push(ImportManifestItem {
            source: code.relative_path().to_string(),
            files: None,
            metadata: Some(metadata),
            frame_structure: Some(samples::sample_frame_structure(code)),
        });
    }
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id,
                manifest: ImportManifest { items },
            },
            None,
        )
        .expect("plan");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit");
    };
    let assets: HashMap<SampleCode, String> = SampleCode::ALL
        .iter()
        .zip(result.items)
        .map(|(code, item)| (*code, item.asset_id.unwrap()))
        .collect();
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    assert_eq!(coverage.total_active, 4);
    assert_eq!(coverage.authoritative_descriptions.covered, 2);
    assert_eq!(coverage.authoritative_descriptions.total, 4);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 0);
    assert_eq!(coverage.machine_suggestions.total, 4);

    configure_provider(&mut admin, &server, 1, vec![TaskKind::SemanticAnalysis]);
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::SemanticAnalysis,
        AnalysisTrigger::Manual,
        None,
        Some("stub"),
        true,
    );
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::SemanticAnalysis,
                asset_ids: None,
                retry_failed: Some(false),
            },
            None,
        )
        .expect("submit");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov2");
    // Machine suggestions are counted separately from authoritative descriptions.
    assert_eq!(coverage.authoritative_descriptions.covered, 2);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 4);
    assert_eq!(coverage.tasks[0].covered_assets, 4);

    // Trash A: immediate exclusion from coverage denominator and numerator.
    let trash = admin
        .assets_trash(
            &TrashParams {
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: assets[&SampleCode::A].clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("trash");
    assert_eq!(trash.status, BatchStatus::Succeeded);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov3");
    assert_eq!(coverage.total_active, 3);
    assert_eq!(coverage.authoritative_descriptions.covered, 1);
    assert_eq!(coverage.authoritative_descriptions.total, 3);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 3);
    assert_eq!(coverage.tasks[0].covered_assets, 3);
    assert_eq!(coverage.tasks[0].pending_assets, 0);
    // Explicit asset_ids including the trashed asset exclude it as not_active.
    let preview = admin
        .analysis_batch_preview(&AnalysisBatchParams {
            task_kind: TaskKind::SemanticAnalysis,
            asset_ids: Some(vec![
                assets[&SampleCode::A].clone(),
                assets[&SampleCode::B].clone(),
            ]),
            retry_failed: Some(false),
        })
        .expect("preview");
    assert_eq!(preview.eligible_assets, 1);
    assert_eq!(preview.reusable_units, 1);
    assert_eq!(preview.excluded.len(), 1);
    assert_eq!(preview.excluded[0].reason, "not_active");
    proc.stop();
}

#[test]
fn auto_policies_only_process_new_assets_not_existing_backlog() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let server = StubServer::start();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    import_samples(&mut admin, &samples_root);
    assert_eq!(server.call_count(), 0);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(3),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        AnalysisTrigger::Auto,
        None,
        Some("stub"),
        true,
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        server.call_count(),
        0,
        "enabling auto must not backfill backlog"
    );

    // Add one new asset; only it should be processed by auto policies.
    let root_id = admin.admin_import_root_list().expect("roots").roots[0]
        .root_id
        .clone();
    let mut item = ImportManifestItem {
        source: SampleCode::A.relative_path().to_string(),
        files: None,
        metadata: Some(samples::sample_metadata(SampleCode::A)),
        frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
    };
    item.metadata.as_mut().unwrap().title = Some("new auto asset".to_string());
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id,
                manifest: ImportManifest { items: vec![item] },
            },
            None,
        )
        .expect("plan2");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit2");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if server.call_count() >= 8 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "auto calls did not complete: {}",
            server.call_count()
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        server.call_count(),
        8,
        "1 text + 7 visual calls for the new asset"
    );
    let calls = server.calls();
    let text_calls = calls
        .iter()
        .filter(|c| c["task_kind"] == "text_embedding")
        .count();
    let visual_calls = calls
        .iter()
        .filter(|c| c["task_kind"] == "visual_embedding")
        .count();
    assert_eq!(text_calls, 1);
    assert_eq!(visual_calls, 7);
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("cov");
    assert_eq!(coverage.total_active, 5);
    assert_eq!(coverage.tasks[1].covered_assets, 1);
    assert_eq!(coverage.tasks[2].covered_assets, 1);
    assert_eq!(coverage.tasks[2].pending_assets, 4);
    proc.stop();
}
