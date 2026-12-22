#![allow(dead_code)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiori_api::{
    AddImportRootParams, ApiClient, CapabilityTier, FrameOrder, FrameStructureMode,
    FrameStructureSpec, GetJobParams, GridSpec, ImportCommitItemResult, ImportCommitParams,
    ImportManifest, ImportManifestItem, ImportPlanParams, IssueSessionParams, IssueSessionResult,
    JobResult, JobStatus, MetadataFields, PrincipalKind, PrincipalRef, SearchFilters, SearchParams,
    SequenceSpec,
};
use tempfile::TempDir;

pub fn bin_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-mcp"))
        .parent()
        .expect("binary dir")
        .to_path_buf()
}

pub fn sibling_bin(name: &str) -> PathBuf {
    let executable = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let path = bin_dir().join(executable);
    assert!(
        path.is_file(),
        "sibling binary {} not found; run cargo test --workspace",
        path.display()
    );
    path
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

fn atlas_png() -> Vec<u8> {
    let mut rgba = vec![0u8; (256 * 128 * 4) as usize];
    for slot in 0..7u32 {
        let column = slot % 4;
        let row = slot / 4;
        for y in 0..64u32 {
            for x in 0..64u32 {
                if (x + y + slot) % 5 == 0 {
                    continue;
                }
                let px = (column * 64 + x) as usize;
                let py = (row * 64 + y) as usize;
                let index = (py * 256 + px) * 4;
                let level = 160 + ((slot * 11 + x + y) % 90) as u8;
                rgba[index] = level;
                rgba[index + 1] = level;
                rgba[index + 2] = level;
                rgba[index + 3] = 255;
            }
        }
    }
    encode_png(256, 128, &rgba)
}

fn static_png() -> Vec<u8> {
    let mut rgba = vec![0u8; (64 * 64 * 4) as usize];
    for y in 0..64u32 {
        for x in 0..64u32 {
            let index = ((y * 64 + x) * 4) as usize;
            let level = 100 + ((x * 3 + y * 5) % 140) as u8;
            rgba[index] = level;
            rgba[index + 1] = level;
            rgba[index + 2] = level;
            rgba[index + 3] = 255;
        }
    }
    encode_png(64, 64, &rgba)
}

pub struct SampleSet {
    pub root: PathBuf,
    pub atlas_sha256: String,
    pub atlas_len: usize,
    pub d_sha256: String,
    pub d_len: usize,
    pub manifest: ImportManifest,
    pub manifest_path: PathBuf,
}

fn sample_metadata(static_image: bool) -> MetadataFields {
    MetadataFields {
        title: Some("向上爆发".to_string()),
        summary: Some(if static_image {
            "向上爆发静态图".to_string()
        } else {
            "灰白能量从下向上展开的序列".to_string()
        }),
        description: Some("向上爆发系列，灰白能量从底部向上展开。".to_string()),
        tags: vec![
            "向上爆发".to_string(),
            "灰白".to_string(),
            "爆发".to_string(),
        ],
        ..MetadataFields::default()
    }
}

fn grid_structure(frames: usize, loop_play: bool) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: 4,
            rows: 2,
            origin: [0, 0],
            cell: [64, 64],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: Some(vec!["f07".to_string()]),
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: (0..frames).map(|index| format!("f{index:02}")).collect(),
            fps: Some(12.0),
            frame_durations_ms: None,
            loop_play,
            pivot: None,
        }]),
    }
}

pub fn write_samples(root: &Path) -> SampleSet {
    let atlas = atlas_png();
    let static_image = static_png();
    let atlas_sha256 = sha256_hex(&atlas);
    let d_sha256 = sha256_hex(&static_image);
    for (code, bytes) in [
        ("a", &atlas),
        ("b", &atlas),
        ("c", &atlas),
        ("d", &static_image),
    ] {
        let dir = root.join(code);
        fs::create_dir_all(&dir).expect("sample dir");
        fs::write(dir.join("upward_burst.png"), bytes).expect("sample write");
    }
    let single = FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        sequences: None,
        frames: None,
    };
    let items = vec![
        ImportManifestItem {
            source: "a/upward_burst.png".to_string(),
            metadata: Some(sample_metadata(false)),
            frame_structure: Some(grid_structure(7, false)),
            files: None,
            placement: None,
        },
        ImportManifestItem {
            source: "b/upward_burst.png".to_string(),
            metadata: Some(sample_metadata(false)),
            frame_structure: Some(grid_structure(8, false)),
            files: None,
            placement: None,
        },
        ImportManifestItem {
            source: "c/upward_burst.png".to_string(),
            metadata: Some(sample_metadata(false)),
            frame_structure: Some(grid_structure(7, true)),
            files: None,
            placement: None,
        },
        ImportManifestItem {
            source: "d/upward_burst.png".to_string(),
            metadata: Some(sample_metadata(true)),
            frame_structure: Some(single),
            files: None,
            placement: None,
        },
    ];
    let manifest = ImportManifest { items };
    let manifest_path = root.parent().unwrap().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest).expect("manifest json"),
    )
    .expect("manifest write");
    SampleSet {
        root: root.to_path_buf(),
        atlas_sha256,
        atlas_len: atlas.len(),
        d_sha256,
        d_len: static_image.len(),
        manifest,
        manifest_path,
    }
}

pub struct CoreProc {
    pub child: Child,
    pub runtime: PathBuf,
    pub log: PathBuf,
    finished: bool,
}

impl CoreProc {
    pub fn spawn(library: &Path, runtime: &Path, log: &Path, envs: &[(&str, &str)]) -> Self {
        if let Some(parent) = log.parent() {
            fs::create_dir_all(parent).expect("log parent");
        }
        let file = File::create(log).expect("create core log");
        let err_file = file.try_clone().expect("clone log file");
        let mut command = Command::new(sibling_bin("shiori-core"));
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

    pub fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
        let mut proc = Self::spawn(library, runtime, log, &[]);
        let admin = proc.wait_ready();
        (proc, admin)
    }

    pub fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(10);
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
                panic!("core did not become ready in time");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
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

pub fn wait_job(client: &mut ApiClient, job_id: &str) -> shiori_api::JobView {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let job = client
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            return job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job:?}");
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
    pub proc: CoreProc,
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
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        let samples = write_samples(&samples_root);
        let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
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

    pub fn stop(self) {
        self.proc.stop();
    }
}

pub struct McpClient {
    pub child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

pub fn clear_mcp_env(command: &mut Command) {
    for key in [
        "SHIORI_LIBRARY_DIR",
        "SHIORI_RUNTIME_DIR",
        "SHIORI_SESSION_TOKEN",
        "SHIORI_CORE_BIN",
        "SHIORI_PRINCIPAL_KIND",
        "SHIORI_PRINCIPAL_ID",
        "SHIORI_PRINCIPAL_DISPLAY_NAME",
        "SHIORI_ADAPTER",
        "SHIORI_CLIENT_NAME",
    ] {
        command.env_remove(key);
    }
}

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
