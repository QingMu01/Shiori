use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, ApiClient, ImportCommitParams, ImportManifest, ImportManifestItem,
    ImportPlanParams, JobResult, JobStatus, MetadataFields, Placement, ProcessingState,
    SearchParams,
};
use shiori_hub::{Hub, LibraryTransportOptions, WorkspaceCreateParams};
use shiori_testkit::wait::{job_timeout, wait_job_terminal, wait_until};
use shiori_testkit::workspace::TestWorkspace;
use tempfile::TempDir;

use super::common;

pub(crate) const WORKSPACE_ID: &str = "ws-main";

pub(crate) fn core_bin() -> PathBuf {
    shiori_testkit::bins::sibling_core_bin(&shiori_testkit::shiori_mcp_bin!())
}

pub(crate) fn mcp_bin() -> PathBuf {
    common::sibling_bin("shiori-mcp")
}

pub(crate) fn solid_png(seed: u8) -> Vec<u8> {
    let width = 16u32;
    let height = 16u32;
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let index = ((y * width + x) * 4) as usize;
            rgba[index] = seed.wrapping_mul(17).wrapping_add(x as u8);
            rgba[index + 1] = seed.wrapping_mul(29).wrapping_add(y as u8);
            rgba[index + 2] = 200u8.wrapping_sub(seed);
            rgba[index + 3] = 255;
        }
    }
    common::encode_png(width, height, &rgba)
}

pub(crate) struct TestLibrary {
    pub(crate) ws: TestWorkspace,
    pub(crate) admin: ApiClient,
    pub(crate) library_id: String,
    pub(crate) root_id: String,
}

impl TestLibrary {
    pub(crate) fn start() -> Self {
        let mut ws = TestWorkspace::new();
        let mut admin = ws.start_core(&core_bin(), &[]);
        let library_id = admin.server_info().expect("server info").library_id;
        let root_id = admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: ws.root.to_string_lossy().into_owned(),
                    label: Some("workspace-tests".to_string()),
                },
                None,
            )
            .expect("add import root")
            .root
            .root_id;
        Self {
            ws,
            admin,
            library_id,
            root_id,
        }
    }

    pub(crate) fn import_png(
        &mut self,
        filename: &str,
        title: &str,
        bytes: &[u8],
        placement: &str,
    ) -> common::AssetRef {
        let path = self.ws.root.join(filename);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("import parent");
        }
        fs::write(&path, bytes).expect("write sample");
        let manifest = ImportManifest {
            items: vec![ImportManifestItem {
                source: filename.to_string(),
                files: None,
                metadata: Some(MetadataFields {
                    title: Some(title.to_string()),
                    tags: vec!["workspace".to_string()],
                    ..MetadataFields::default()
                }),
                placement: Some(Placement {
                    path: placement.to_string(),
                }),
                frame_structure: None,
            }],
        };
        let plan = self
            .admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(self.root_id.clone()),
                    upload_id: None,
                    manifest,
                    preview_options: None,
                },
                None,
            )
            .expect("plan import");
        assert_eq!(plan.failure_count, 0, "import plan failed: {plan:?}");
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id.clone(),
                },
                None,
            )
            .expect("commit import");
        let job = wait_job_terminal(&mut self.admin, &commit.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
        let JobResult::ImportCommit(result) = job.result.expect("job result") else {
            panic!("expected import_commit result");
        };
        let item = result.items.first().expect("import item");
        common::AssetRef {
            asset_id: item.asset_id.clone().expect("asset id"),
            version_id: item.version_id.clone().expect("version id"),
        }
    }

    pub(crate) fn wait_search(&mut self, query: &str, minimum: usize) {
        wait_until(
            &format!("search `{query}` reaches {minimum} items"),
            job_timeout(),
            || {
                let result = self
                    .admin
                    .assets_search(&SearchParams {
                        query: Some(query.to_string()),
                        limit: Some(50),
                        ..SearchParams::default()
                    })
                    .ok()?;
                let ready = result
                    .items
                    .iter()
                    .all(|item| item.processing.search_index == ProcessingState::Ready);
                (result.items.len() >= minimum && ready).then_some(())
            },
        );
    }

    pub(crate) fn library_dir(&self) -> String {
        self.ws.library.to_string_lossy().into_owned()
    }

    pub(crate) fn runtime_dir(&self) -> String {
        self.ws.runtime.to_string_lossy().into_owned()
    }
}

pub(crate) struct WorkspaceFixture {
    pub(crate) _hub_tmp: TempDir,
    pub(crate) hub_dir: PathBuf,
    pub(crate) a: TestLibrary,
    pub(crate) b: TestLibrary,
    pub(crate) a_hero1: common::AssetRef,
    pub(crate) a_hero2: common::AssetRef,
    pub(crate) a_shared: common::AssetRef,
    pub(crate) b_hero1: common::AssetRef,
    pub(crate) b_shared: common::AssetRef,
}

impl WorkspaceFixture {
    pub(crate) fn setup() -> Self {
        let hub_tmp = tempfile::tempdir().expect("hub tempdir");
        let hub_dir = hub_tmp.path().join("hub");
        let mut a = TestLibrary::start();
        let mut b = TestLibrary::start();
        let a_hero1 = a.import_png("hero-a-1.png", "Hero Alpha", &solid_png(1), "/hero/a1");
        let a_hero2 = a.import_png("hero-a-2.png", "Hero Beta", &solid_png(2), "/hero/a2");
        let a_shared = a.import_png("shared-a.png", "Shared Alpha", &solid_png(9), "/shared/a");
        let b_hero1 = b.import_png("hero-b-1.png", "Hero Gamma", &solid_png(3), "/hero/b1");
        let b_shared = b.import_png("shared-b.png", "Shared Beta", &solid_png(9), "/shared/b");
        a.wait_search("Hero", 2);
        a.wait_search("Shared", 1);
        b.wait_search("Hero", 1);
        b.wait_search("Shared", 1);

        let hub = Hub::new(&hub_dir);
        register_library(&hub, "core-a", "Core A", &a);
        register_library(&hub, "core-b", "Core B", &b);
        hub.workspace_create(WorkspaceCreateParams {
            id: WORKSPACE_ID.to_string(),
            name: Some("Main Workspace".to_string()),
            libraries: vec!["core-a".to_string(), "core-b".to_string()],
            default_library: Some("core-a".to_string()),
        })
        .expect("create workspace");
        Self {
            _hub_tmp: hub_tmp,
            hub_dir,
            a,
            b,
            a_hero1,
            a_hero2,
            a_shared,
            b_hero1,
            b_shared,
        }
    }

    pub(crate) fn hub(&self) -> Hub {
        Hub::new(&self.hub_dir)
    }

    pub(crate) fn start_mcp(&self) -> WorkspaceMcp {
        self.start_mcp_with_env(&[])
    }

    pub(crate) fn start_mcp_with_env(&self, envs: &[(&str, &str)]) -> WorkspaceMcp {
        WorkspaceMcp::start_args(
            &[
                "--workspace",
                WORKSPACE_ID,
                "--hub-dir",
                self.hub_dir.to_str().expect("hub utf8"),
            ],
            envs,
        )
    }

    pub(crate) fn start_single_mcp(&self, token: &str) -> WorkspaceMcp {
        WorkspaceMcp::start_with_runtime(&self.a.ws.runtime, Some(token))
    }
}

pub(crate) fn register_library_with_options(
    hub: &Hub,
    alias: &str,
    name: &str,
    library: &TestLibrary,
    transport: &LibraryTransportOptions,
) {
    let result = hub.library_add_with_options(
        alias,
        &library.library_dir(),
        &library.runtime_dir(),
        Some(name.to_string()),
        None,
        transport,
    );
    assert!(
        result.is_ok(),
        "library add failed: {:?}",
        result.err().map(|error| error.to_string())
    );
}

pub(crate) fn register_library(hub: &Hub, alias: &str, name: &str, library: &TestLibrary) {
    register_library_with_options(
        hub,
        alias,
        name,
        library,
        &LibraryTransportOptions::default(),
    );
}

pub(crate) struct WorkspaceMcp {
    pub(crate) child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl WorkspaceMcp {
    pub(crate) fn start_args(args: &[&str], envs: &[(&str, &str)]) -> Self {
        let mut command = Command::new(mcp_bin());
        common::clear_mcp_env(&mut command);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, value) in envs {
            command.env(key, value);
        }
        Self::spawn(command)
    }

    pub(crate) fn start_with_runtime(runtime: &Path, token: Option<&str>) -> Self {
        let mut command = Command::new(mcp_bin());
        common::clear_mcp_env(&mut command);
        command
            .env("SHIORI_RUNTIME_DIR", runtime)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(token) = token {
            command.env("SHIORI_SESSION_TOKEN", token);
        }
        Self::spawn(command)
    }

    fn spawn(mut command: Command) -> Self {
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

    pub(crate) fn write_value(&mut self, value: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{}", serde_json::to_string(value).expect("json")).expect("write stdin");
        stdin.flush().expect("flush stdin");
    }

    pub(crate) fn read_message(&mut self) -> Value {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("read stdout");
        assert!(read > 0, "mcp stdout closed unexpectedly");
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("stdout line is not JSON ({error}): {line:?}"))
    }

    pub(crate) fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.write_value(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        self.read_message()
    }

    pub(crate) fn initialize(&mut self) -> Value {
        self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "workspace-test", "version": "1.0.0" }
            }),
        )
    }

    pub(crate) fn initialize_and_notify(&mut self) -> Value {
        let response = self.initialize();
        assert!(
            response.get("error").is_none(),
            "initialize failed: {response}"
        );
        self.write_value(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }));
        response
    }

    pub(crate) fn tools_call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    pub(crate) fn resources_read(&mut self, uri: &str) -> Value {
        self.request("resources/read", json!({ "uri": uri }))
    }

    pub(crate) fn close_and_wait(mut self) -> ExitStatus {
        drop(self.stdin.take());
        let status = self.child.wait().expect("wait child");
        self.stdin = None;
        status
    }
}

impl Drop for WorkspaceMcp {
    fn drop(&mut self) {
        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn tool_text(response: &Value) -> String {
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

pub(crate) fn tool_error_code(response: &Value) -> Option<&str> {
    response["result"]["structuredContent"]["error"]["code"].as_str()
}

pub(crate) fn tool_error_reason(response: &Value) -> Option<&str> {
    response["result"]["structuredContent"]["error"]["details"]["reason"].as_str()
}

pub(crate) fn run_mcp_raw(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(mcp_bin());
    common::clear_mcp_env(&mut command);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run shiori-mcp")
}

pub(crate) struct WorkspaceHttpServer {
    child: Child,
    tmp: TempDir,
    pub(crate) addr: SocketAddr,
    pub(crate) ready: Value,
    pub(crate) ready_path: PathBuf,
    pub(crate) stderr_path: PathBuf,
}

impl WorkspaceHttpServer {
    pub(crate) fn start(
        hub_dir: &Path,
        workspace_id: &str,
        extra_args: &[&str],
        envs: &[(&str, &str)],
    ) -> Self {
        let tmp = tempfile::tempdir().expect("http tempdir");
        let ready_path = tmp.path().join("ready.json");
        let stderr_path = tmp.path().join("stderr.log");
        let stdout_path = tmp.path().join("stdout.log");
        let stdout = File::create(&stdout_path).expect("stdout file");
        let stderr = File::create(&stderr_path).expect("stderr file");
        let mut command = Command::new(mcp_bin());
        common::clear_mcp_env(&mut command);
        command
            .arg("http")
            .arg("--workspace")
            .arg(workspace_id)
            .arg("--hub-dir")
            .arg(hub_dir)
            .arg("--listen")
            .arg("127.0.0.1:0")
            .arg("--ready-file")
            .arg(&ready_path)
            .args(extra_args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn workspace http");
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let ready = loop {
            if let Ok(bytes) = fs::read(&ready_path)
                && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            {
                break value;
            }
            if let Ok(Some(status)) = child.try_wait() {
                let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
                panic!("workspace http exited early ({status}): {stderr}");
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
                panic!("workspace http ready file timed out: {stderr}");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let addr: SocketAddr = ready["listen"]
            .as_str()
            .expect("listen")
            .parse()
            .expect("addr");
        Self {
            child,
            tmp,
            addr,
            ready,
            ready_path,
            stderr_path,
        }
    }

    pub(crate) fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    pub(crate) fn rpc(&self, token: Option<&str>, body: &Value) -> (u16, Value) {
        let bytes = serde_json::to_vec(body).expect("encode");
        let mut request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n",
            self.addr,
            bytes.len()
        );
        if let Some(token) = token {
            request.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        request.push_str("\r\n");
        let mut stream =
            TcpStream::connect_timeout(&self.addr, Duration::from_secs(5)).expect("connect http");
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .expect("read timeout");
        stream.write_all(request.as_bytes()).expect("write head");
        stream.write_all(&bytes).expect("write body");
        stream.flush().expect("flush");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let separator = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("http header separator");
        let head = String::from_utf8_lossy(&response[..separator]);
        let status: u16 = head
            .split_whitespace()
            .nth(1)
            .expect("status")
            .parse()
            .expect("status number");
        let body = &response[separator + 4..];
        let value = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(body).unwrap_or_else(|error| {
                panic!(
                    "http body not JSON ({error}): {:?}",
                    String::from_utf8_lossy(body)
                )
            })
        };
        (status, value)
    }
}

impl Drop for WorkspaceHttpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.ready_path);
        let _ = &self.tmp;
        let _ = &self.stderr_path;
        let _ = &self.ready;
    }
}

/// Tracks a Core process started on demand by the MCP adapter itself (not by
/// `TestWorkspace`) so tests can verify it keeps running after the adapter
/// exits and still shut it down before their temporary directories are removed.
pub(crate) struct UnmanagedCore {
    pub(crate) runtime: PathBuf,
}

impl UnmanagedCore {
    pub(crate) fn new(runtime: impl Into<PathBuf>) -> Self {
        Self {
            runtime: runtime.into(),
        }
    }

    pub(crate) fn server_info(&self) -> shiori_api::ServerInfo {
        let mut admin =
            ApiClient::connect_admin(&self.runtime).expect("unmanaged core admin connect");
        admin.server_info().expect("unmanaged core server info")
    }

    pub(crate) fn stop(&mut self) {
        if let Ok(mut admin) = ApiClient::connect_admin(&self.runtime) {
            let _ = admin.admin_shutdown();
        }
        wait_until(
            "unmanaged Core stops after shutdown",
            Duration::from_secs(10),
            || {
                let stopped = match ApiClient::connect_admin(&self.runtime) {
                    Err(_) => true,
                    Ok(mut admin) => admin.admin_server_info().is_err(),
                };
                stopped.then_some(())
            },
        );
    }
}

impl Drop for UnmanagedCore {
    fn drop(&mut self) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.stop()));
    }
}
