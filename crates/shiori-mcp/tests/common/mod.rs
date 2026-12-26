#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, AnalysisBatchParams, AnalysisPolicy, AnalysisProviderDeployment,
    AnalysisProviderKind, AnalysisTrigger, ApiClient, CapabilityTier, ImportCommitItemResult,
    ImportCommitParams, ImportManifest, ImportPlanParams, IssueSessionParams, IssueSessionResult,
    JobResult, JobStatus, JobView, PrincipalKind, PrincipalRef, SearchFilters, SearchParams,
    SetAnalysisProviderParams, SetAnalysisSettingsParams, TaskKind,
};
pub use shiori_testkit::process::CoreServer;
use tempfile::TempDir;

#[path = "../support/fixtures.rs"]
mod fixtures;
#[path = "../support/visual_stub.rs"]
mod visual_stub;

#[allow(unused_imports)]
pub use fixtures::*;
#[allow(unused_imports)]
pub use visual_stub::*;

pub fn sibling_bin(name: &str) -> PathBuf {
    shiori_testkit::bins::sibling_bin(&shiori_testkit::shiori_mcp_bin!(), name)
}

pub fn spawn_core(library: &Path, runtime: &Path, log: &Path, envs: &[(&str, &str)]) -> CoreServer {
    let core_bin = shiori_testkit::bins::sibling_core_bin(&shiori_testkit::shiori_mcp_bin!());
    CoreServer::spawn(&core_bin, library, runtime, log, envs)
}

pub fn start_core(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(&str, &str)],
) -> (CoreServer, ApiClient) {
    let core_bin = shiori_testkit::bins::sibling_core_bin(&shiori_testkit::shiori_mcp_bin!());
    CoreServer::start(&core_bin, library, runtime, log, envs)
}

pub fn wait_job(client: &mut ApiClient, job_id: &str) -> shiori_api::JobView {
    shiori_testkit::wait::wait_job_terminal(client, job_id)
}

pub fn decode_base64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .expect("base64 decode")
}

pub fn tool_names(client: &mut McpClient) -> Vec<String> {
    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name").to_string())
        .collect()
}

pub fn tool_text(response: &Value) -> String {
    let result = if response.get("result").is_some() {
        &response["result"]
    } else {
        response
    };
    result["content"]
        .as_array()
        .expect("content blocks")
        .iter()
        .filter(|block| block["type"] == json!("text"))
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Polls an MCP tool job through `get_job` and returns the final tool result.
pub fn wait_mcp_job(client: &mut McpClient, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let response = client.tools_call("get_job", json!({ "job_id": job_id }));
        let result = &response["result"];
        assert_eq!(
            result["isError"],
            json!(false),
            "tool returned error: {result}"
        );
        let job = result["structuredContent"].clone();
        let status = job["status"].as_str().unwrap_or("");
        if matches!(status, "succeeded" | "partial" | "failed" | "cancelled") {
            return result.clone();
        }
        assert!(Instant::now() < deadline, "job did not finish: {job}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

pub fn issue_session(
    admin: &mut ApiClient,
    subject: &str,
    tier: CapabilityTier,
) -> IssueSessionResult {
    admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: subject.to_string(),
                display_name: Some(format!("{subject}-display")),
            },
            adapter: "mcp".to_string(),
            client_name: Some(format!("{subject}-client")),
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session")
}

pub fn add_root(admin: &mut ApiClient, root: &Path) -> String {
    admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

pub fn commit_manifest(
    admin: &mut ApiClient,
    root_id: &str,
    manifest: ImportManifest,
) -> (String, Vec<ImportCommitItemResult>) {
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                upload_id: None,
                manifest,
                preview_options: None,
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
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job failed: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit job result");
    };
    (commit.job_id, result.items)
}

#[derive(Clone, Debug)]
pub struct AssetRef {
    pub asset_id: String,
    pub version_id: String,
}

pub struct Fixture {
    pub _tmp: TempDir,
    pub library: PathBuf,
    pub runtime: PathBuf,
    pub log: PathBuf,
    pub samples: SampleSet,
    pub proc: CoreServer,
    pub admin: ApiClient,
    pub a: AssetRef,
    pub b: AssetRef,
    pub c: AssetRef,
    pub d: AssetRef,
    pub root_id: String,
    pub import_job_id: String,
}

pub fn wait_index_ready(admin: &mut ApiClient, expected_active: u64) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let ok = admin
            .assets_search(&SearchParams::default())
            .map(|result| {
                result.retrieval.coverage.total_active == expected_active
                    && result.retrieval.coverage.lexical_indexed == expected_active
                    && result.retrieval.coverage.derived_features_indexed == expected_active
                    && result.items.iter().all(|item| {
                        item.processing.search_index == shiori_api::ProcessingState::Ready
                    })
            })
            .unwrap_or(false);
        if ok {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "search index did not become ready"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

impl Fixture {
    pub fn setup() -> Self {
        Self::setup_with_env(&[])
    }

    pub fn setup_with_env(envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        let samples = write_samples(&samples_root);
        let (proc, mut admin) = start_core(&library, &runtime, &log, envs);
        let root_id = add_root(&mut admin, &samples_root);
        let (import_job_id, items) =
            commit_manifest(&mut admin, &root_id, samples.manifest.clone());
        assert_eq!(items.len(), 4);
        let make = |index: usize| AssetRef {
            asset_id: items[index].asset_id.clone().expect("asset id"),
            version_id: items[index].version_id.clone().expect("version id"),
        };
        let a = make(0);
        let b = make(1);
        let c = make(2);
        let d = make(3);
        wait_index_ready(&mut admin, 4);
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            samples,
            proc,
            admin,
            a,
            b,
            c,
            d,
            root_id,
            import_job_id,
        }
    }

    pub fn stop(mut self) {
        self.proc.stop();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.proc.stop();
    }
}

pub struct McpClient {
    pub child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

pub use shiori_testkit::env::clear_shiori_env as clear_mcp_env;

impl McpClient {
    pub fn start(runtime: &Path, token: &str) -> Self {
        let mut command = Command::new(sibling_bin("shiori-mcp"));
        clear_mcp_env(&mut command);
        command
            .env("SHIORI_RUNTIME_DIR", runtime)
            .env("SHIORI_SESSION_TOKEN", token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn shiori-mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        }
    }

    pub fn start_with_args(runtime: &Path, token: &str, args: &[&str]) -> Self {
        let mut command = Command::new(sibling_bin("shiori-mcp"));
        clear_mcp_env(&mut command);
        command
            .args(args)
            .env("SHIORI_RUNTIME_DIR", runtime)
            .env("SHIORI_SESSION_TOKEN", token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn shiori-mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        }
    }

    /// Starts without SHIORI_SESSION_TOKEN; callers supply auto-session env.
    pub fn start_with_env(runtime: &Path, envs: &[(&str, &str)]) -> Self {
        let mut command = Command::new(sibling_bin("shiori-mcp"));
        clear_mcp_env(&mut command);
        command
            .env("SHIORI_RUNTIME_DIR", runtime)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn shiori-mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        }
    }

    /// Starts in library-first mode with no runtime directory configured.
    pub fn start_with_library(library: &Path, envs: &[(&str, &str)]) -> Self {
        let mut command = Command::new(sibling_bin("shiori-mcp"));
        clear_mcp_env(&mut command);
        command
            .env("SHIORI_LIBRARY_DIR", library)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn shiori-mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        }
    }

    pub fn write_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").expect("write stdin");
        stdin.flush().expect("flush stdin");
    }

    pub fn write_value(&mut self, value: &Value) {
        self.write_line(&serde_json::to_string(value).expect("json"));
    }

    pub fn read_message(&mut self) -> Value {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("read stdout");
        assert!(read > 0, "mcp stdout closed unexpectedly");
        serde_json::from_str(&line).unwrap_or_else(|error| {
            panic!("stdout line is not JSON ({error}): {line:?}");
        })
    }

    pub fn request_value(&mut self, request: Value) -> Value {
        self.write_value(&request);
        self.read_message()
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.request_value(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
    }

    pub fn initialize(&mut self) -> Value {
        self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0.0" }
            }),
        )
    }

    pub fn initialize_and_notify(&mut self) {
        let response = self.initialize();
        assert!(response["error"].is_null(), "initialize failed: {response}");
        self.write_value(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }));
    }

    pub fn tools_call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    pub fn resources_read(&mut self, uri: &str) -> Value {
        self.request("resources/read", json!({ "uri": uri }))
    }

    pub fn close_and_wait(mut self) -> ExitStatus {
        drop(self.stdin.take());
        let status = self.child.wait().expect("wait child");
        self.stdin = None;
        status
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn target_search_args(preview: Option<Value>) -> Value {
    let mut args = json!({
        "query": "向上爆发",
        "filters": {
            "transparent": true,
            "cell_size": { "width": 64, "height": 64 },
            "playback_frame_count": 7,
            "fps": 12.0,
            "loop": false
        }
    });
    if let Some(preview) = preview {
        args["preview"] = preview;
    }
    args
}

pub fn target_filters() -> SearchFilters {
    SearchFilters {
        transparent: Some(true),
        cell_size: Some(shiori_api::Size {
            width: 64,
            height: 64,
        }),
        playback_frame_count: Some(7),
        fps: Some(12.0),
        loop_play: Some(false),
        ..SearchFilters::default()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn insert_job_row(
    library: &Path,
    job_id: &str,
    kind: &str,
    status: &str,
    owner_kind: &str,
    owner_session_id: Option<&str>,
    library_visible: bool,
    payload: Value,
    result: Option<Value>,
    job_items: &[(u32, Option<u64>)],
) {
    let mut db = Connection::open(library.join("catalog.db")).expect("open catalog");
    db.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    let tx = db.transaction().expect("db tx");
    let now = "2026-12-23T10:00:00Z";
    tx.execute(
        "INSERT INTO jobs(
            job_id, kind, status, owner_kind, owner_session_id, library_visible,
            progress_completed, progress_total, result_json, error_json, attempts,
            payload_json, created_at, started_at, finished_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, NULL, 0, ?9, ?10, NULL, NULL, ?10)",
        rusqlite::params![
            job_id,
            kind,
            status,
            owner_kind,
            owner_session_id,
            if library_visible { 1i64 } else { 0i64 },
            job_items.len() as i64,
            result.map(|value| value.to_string()),
            payload.to_string(),
            now,
        ],
    )
    .expect("insert job");
    for (index, unit_id) in job_items {
        tx.execute(
            "INSERT INTO job_items(job_id, item_index, payload_json, status, updated_at, unit_id)
             VALUES (?1, ?2, '{}', 'pending', ?3, ?4)",
            rusqlite::params![job_id, *index as i64, now, unit_id.map(|v| v as i64)],
        )
        .expect("insert job item");
    }
    tx.execute(
        "INSERT INTO job_history(job_id, at, kind, detail_json)
         VALUES (?1, ?2, 'queued', '{}')",
        rusqlite::params![job_id, now],
    )
    .expect("insert job history");
    tx.commit().expect("commit job insert");
}

pub fn configure_visual_provider(admin: &mut ApiClient, endpoint: &str) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: endpoint.to_string(),
                model: "stub-visual".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set provider");
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(4),
            },
            None,
        )
        .expect("set settings");
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::VisualEmbedding,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: true,
            },
            None,
        )
        .expect("set policy");
}

pub fn analyze_visual(admin: &mut ApiClient, asset_ids: &[String]) -> JobView {
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::VisualEmbedding,
                asset_ids: Some(asset_ids.to_vec()),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("batch submit");
    wait_job(admin, &submit.job_id)
}
