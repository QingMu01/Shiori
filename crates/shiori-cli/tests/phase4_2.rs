use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;

fn shiori_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori"))
}

fn core_bin() -> PathBuf {
    let shiori = shiori_bin();
    let parent = shiori.parent().expect("shiori binary parent");
    let candidate = parent.join(if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    });
    assert!(
        candidate.is_file(),
        "shiori-core not found at {}",
        candidate.display()
    );
    candidate
}

fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
    command.output().expect("run shiori")
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON output ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn run_json(runtime: &Path, args: &[&str]) -> Value {
    parse_json(&run_shiori(runtime, args))
}

struct CoreGuard {
    runtime: PathBuf,
}

impl Drop for CoreGuard {
    fn drop(&mut self) {
        let _ = run_shiori(&self.runtime, &["core", "stop", "--json"]);
    }
}

fn start_core(tmp: &Path) -> (PathBuf, PathBuf, CoreGuard) {
    let library = tmp.join("library");
    let runtime = tmp.join("runtime");
    let library_str = library.to_string_lossy().into_owned();
    let started = run_json(
        &runtime,
        &["core", "start", "--library", &library_str, "--json"],
    );
    assert_eq!(started["started"], json!(true));
    let guard = CoreGuard {
        runtime: runtime.clone(),
    };
    (library, runtime, guard)
}

fn wait_job(runtime: &Path, job_id: &str) -> JobView {
    let mut admin = ApiClient::connect_admin(runtime).expect("connect admin");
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

// Minimal PNG encoder (stored deflate) matching the other CLI tests.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in bytes {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(kind: &[u8; 4], data: &[u8], output: &mut Vec<u8>) {
    output.extend_from_slice(&(data.len() as u32).to_be_bytes());
    output.extend_from_slice(kind);
    output.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    output.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn make_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0u8);
        let start = y * width as usize * 4;
        raw.extend_from_slice(&rgba[start..start + width as usize * 4]);
    }
    let mut zlib = vec![0x78, 0x01];
    let mut offset = 0usize;
    while offset < raw.len() {
        let end = (offset + 65535).min(raw.len());
        let chunk = &raw[offset..end];
        zlib.push(if end == raw.len() { 1 } else { 0 });
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
        offset = end;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(b"IHDR", &ihdr, &mut png);
    png_chunk(b"IDAT", &zlib, &mut png);
    png_chunk(b"IEND", &[], &mut png);
    png
}

fn seed_assets(runtime: &Path, tmp: &Path, assets: &[(&str, &str)]) -> Vec<String> {
    let samples = tmp.join("samples");
    fs::create_dir_all(&samples).expect("samples dir");
    let png = make_png(64, 64, &vec![150u8; 64 * 64 * 4]);
    let mut items = Vec::new();
    for (index, (file_stem, title)) in assets.iter().enumerate() {
        let file_name = format!("{file_stem}.png");
        fs::write(samples.join(&file_name), &png).expect("write png");
        items.push(ImportManifestItem {
            source: file_name,
            files: None,
            metadata: Some(MetadataFields {
                title: Some((*title).to_string()),
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: Some(FrameStructureSpec {
                mode: FrameStructureMode::Single,
                grid: None,
                empty_keys: None,
                frames: None,
                sequences: None,
            }),
        });
        let _ = index;
    }
    let mut admin = ApiClient::connect_admin(runtime).expect("connect admin");
    let root = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples.to_string_lossy().into_owned(),
                label: Some("cli-p42".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root;
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root.root_id),
                upload_id: None,
                manifest: ImportManifest { items },
                preview_options: None,
            },
            None,
        )
        .expect("plan import");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit import");
    let job = wait_job(runtime, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit result");
    };
    result
        .items
        .into_iter()
        .map(|item| item.asset_id.expect("asset id"))
        .collect()
}

#[derive(Default)]
struct StubState {
    calls: Vec<Value>,
    block_task: Option<String>,
    block_started: usize,
    released: bool,
}

struct Stub {
    endpoint: String,
    state: Arc<(Mutex<StubState>, Condvar)>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Stub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new((Mutex::new(StubState::default()), Condvar::new()));
        let thread_stop = Arc::clone(&stop);
        let thread_state = Arc::clone(&state);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let state = Arc::clone(&thread_state);
                        std::thread::spawn(move || handle_stub_connection(stream, &state));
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
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn calls(&self) -> Vec<Value> {
        self.state.0.lock().unwrap().calls.clone()
    }

    fn calls_with_task_model(&self, task: &str, model: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| {
                call.get("task_kind").and_then(Value::as_str) == Some(task)
                    && call.get("model").and_then(Value::as_str) == Some(model)
            })
            .count()
    }

    fn block_task(&self, task: &str) {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        state.block_task = Some(task.to_string());
        state.block_started = 0;
        state.released = false;
        cvar.notify_all();
    }

    fn wait_block_started(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        loop {
            if state.block_started > 0 {
                return true;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = cvar.wait_timeout(state, remaining).unwrap();
            state = next;
        }
    }

    fn release(&self) {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        state.released = true;
        cvar.notify_all();
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.release();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_stub_connection(
    mut stream: std::net::TcpStream,
    state: &Arc<(Mutex<StubState>, Condvar)>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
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
        .unwrap_or("");
    {
        let (lock, cvar) = &**state;
        let mut guard = lock.lock().unwrap();
        guard.calls.push(request.clone());
        let should_block = guard.block_task.as_deref() == Some(task_kind);
        if should_block {
            if guard.released {
                // Already released; proceed immediately.
            } else {
                guard.block_started += 1;
                cvar.notify_all();
                while !guard.released {
                    guard = cvar.wait(guard).unwrap();
                }
            }
        }
    }
    let response = match task_kind {
        "text_embedding" | "visual_embedding" | "query_embedding" => {
            json!({ "embedding": [0.1, 0.2, 0.3] })
        }
        "ocr" => json!({
            "frame_key": request["unit"]["frame_key"],
            "regions": [{
                "text": "CLI OCR",
                "region": { "x": 0, "y": 0, "width": 8, "height": 8 },
                "confidence": 0.8
            }],
            "frames_seen": [request["unit"]["frame_key"]]
        }),
        _ => json!({
            "summary": "CLI phase4_2 stub summary",
            "tags": ["stub"],
            "confidence": 0.9
        }),
    };
    let bytes = serde_json::to_vec(&response).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&bytes);
    let _ = stream.flush();
}

#[allow(clippy::too_many_arguments)]
fn provider_set_args<'a>(
    provider_id: &'a str,
    endpoint: &'a str,
    model: &'a str,
    version: &'a str,
    capabilities: &'a str,
    cost: &'a str,
    extra: &[&'a str],
) -> Vec<&'a str> {
    let mut args = vec![
        "analysis",
        "provider",
        "set",
        "--provider-id",
        provider_id,
        "--kind",
        "http_json",
        "--endpoint",
        endpoint,
        "--model",
        model,
        "--version",
        version,
        "--capabilities",
        capabilities,
        "--cost-cents-per-call",
        cost,
    ];
    args.extend_from_slice(extra);
    args.push("--json");
    args
}

fn configure_settings(runtime: &Path, budget: &str, concurrency: &str) {
    let _ = run_json(
        runtime,
        &[
            "analysis",
            "settings",
            "set",
            "--timezone",
            "UTC",
            "--daily-budget-cents",
            budget,
            "--max-concurrency",
            concurrency,
            "--json",
        ],
    );
}

fn set_policy(runtime: &Path, task_kind: &str, provider_id: &str, outbound: bool) {
    let mut args = vec![
        "analysis",
        "policy",
        "set",
        "--task-kind",
        task_kind,
        "--enabled",
        "--trigger",
        "manual",
        "--provider-id",
        provider_id,
    ];
    if outbound {
        args.push("--outbound-authorized");
    }
    args.push("--json");
    let policy = run_json(runtime, &args);
    assert_eq!(policy["enabled"], json!(true));
    assert_eq!(policy["provider_id"], json!(provider_id));
}

fn submit_text_batch(runtime: &Path) -> String {
    let submitted = run_json(
        runtime,
        &[
            "analysis",
            "submit",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    submitted["job_id"].as_str().unwrap().to_string()
}

fn find_provider<'a>(providers: &'a [Value], provider_id: &str) -> &'a Value {
    providers
        .iter()
        .find(|provider| provider["provider_id"] == provider_id)
        .unwrap_or_else(|| panic!("provider {provider_id} missing"))
}

#[test]
fn cli_provider_deployment_validation_and_capabilities() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let assets = seed_assets(&runtime, tmp.path(), &[("one", "CLI 4.2 asset")]);
    let asset_id = assets[0].as_str();
    let stub = Stub::start();

    // Hybrid requires explicit local capabilities and they must be a subset.
    let invalid_hybrid = run_shiori(
        &runtime,
        &provider_set_args(
            "bad-hybrid",
            &stub.endpoint,
            "model",
            "1",
            "text_embedding",
            "1",
            &["--deployment", "hybrid"],
        ),
    );
    assert!(!invalid_hybrid.status.success());
    let stderr = String::from_utf8_lossy(&invalid_hybrid.stderr);
    assert!(
        stderr.contains("invalid_request")
            && stderr.contains("invalid_value")
            && stderr.contains("local_capabilities"),
        "stderr: {stderr}"
    );

    let invalid_hybrid_subset = run_shiori(
        &runtime,
        &provider_set_args(
            "bad-hybrid-subset",
            &stub.endpoint,
            "model",
            "1",
            "text_embedding",
            "1",
            &[
                "--deployment",
                "hybrid",
                "--local-capability",
                "visual_embedding",
            ],
        ),
    );
    assert!(!invalid_hybrid_subset.status.success());
    assert!(
        String::from_utf8_lossy(&invalid_hybrid_subset.stderr).contains("local_capabilities"),
        "stderr: {}",
        String::from_utf8_lossy(&invalid_hybrid_subset.stderr)
    );

    // Local providers must not declare a local subset; external providers neither.
    for deployment in ["local", "external"] {
        let invalid = run_shiori(
            &runtime,
            &provider_set_args(
                &format!("bad-{deployment}"),
                &stub.endpoint,
                "model",
                "1",
                "text_embedding",
                "1",
                &[
                    "--deployment",
                    deployment,
                    "--local-capability",
                    "text_embedding",
                ],
            ),
        );
        assert!(!invalid.status.success());
        assert!(
            String::from_utf8_lossy(&invalid.stderr).contains("local_capabilities"),
            "stderr: {}",
            String::from_utf8_lossy(&invalid.stderr)
        );
    }

    // Shared image/text space requires both embedding capabilities.
    let invalid_shared = run_shiori(
        &runtime,
        &provider_set_args(
            "bad-shared",
            &stub.endpoint,
            "model",
            "1",
            "text_embedding",
            "1",
            &["--shared-image-text-space"],
        ),
    );
    assert!(!invalid_shared.status.success());
    let stderr = String::from_utf8_lossy(&invalid_shared.stderr);
    assert!(
        stderr.contains("shared_image_text_space"),
        "stderr: {stderr}"
    );

    // Valid local, hybrid, shared external and disabled external providers.
    let local = run_json(
        &runtime,
        &provider_set_args(
            "local-p",
            &stub.endpoint,
            "local-model",
            "1",
            "text_embedding,visual_embedding",
            "2",
            &["--deployment", "local"],
        ),
    );
    assert_eq!(local["provider"]["deployment"], json!("local"));
    assert_eq!(local["provider"]["local_capabilities"], json!(null));

    let hybrid = run_json(
        &runtime,
        &provider_set_args(
            "hybrid-p",
            &stub.endpoint,
            "hybrid-model",
            "3",
            "text_embedding,visual_embedding",
            "1",
            &[
                "--deployment",
                "hybrid",
                "--local-capability",
                "text_embedding",
            ],
        ),
    );
    assert_eq!(hybrid["provider"]["deployment"], json!("hybrid"));
    assert_eq!(
        hybrid["provider"]["local_capabilities"],
        json!(["text_embedding"])
    );

    let shared = run_json(
        &runtime,
        &provider_set_args(
            "shared-p",
            &stub.endpoint,
            "shared-model",
            "1",
            "text_embedding,visual_embedding",
            "1",
            &["--shared-image-text-space"],
        ),
    );
    assert_eq!(shared["provider"]["shared_image_text_space"], json!(true));
    assert_eq!(shared["provider"]["deployment"], json!(null));

    let disabled = run_json(
        &runtime,
        &provider_set_args(
            "disabled-p",
            &stub.endpoint,
            "disabled-model",
            "1",
            "text_embedding",
            "1",
            &["--enabled", "false"],
        ),
    );
    assert_eq!(disabled["provider"]["enabled"], json!(false));

    let capabilities = run_json(&runtime, &["analysis", "capabilities", "--json"]);
    assert_eq!(capabilities["active_heads"], json!([]));
    let providers = capabilities["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 4);

    let local_view = find_provider(providers, "local-p");
    assert_eq!(local_view["deployment"], json!("local"));
    assert_eq!(local_view["shared_image_text_space"], json!(false));
    assert_eq!(local_view["tasks"].as_array().unwrap().len(), 2);
    for task in local_view["tasks"].as_array().unwrap() {
        assert_eq!(task["locality"], json!("local"));
        assert_eq!(task["requires_outbound"], json!(false));
    }

    let hybrid_view = find_provider(providers, "hybrid-p");
    assert_eq!(hybrid_view["deployment"], json!("hybrid"));
    assert_eq!(hybrid_view["local_capabilities"], json!(["text_embedding"]));
    let hybrid_tasks = hybrid_view["tasks"].as_array().unwrap();
    let hybrid_text = hybrid_tasks
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    assert_eq!(hybrid_text["locality"], json!("local"));
    assert_eq!(hybrid_text["requires_outbound"], json!(false));
    let hybrid_visual = hybrid_tasks
        .iter()
        .find(|task| task["task_kind"] == "visual_embedding")
        .unwrap();
    assert_eq!(hybrid_visual["locality"], json!("external"));
    assert_eq!(hybrid_visual["requires_outbound"], json!(true));

    let shared_view = find_provider(providers, "shared-p");
    assert_eq!(shared_view["deployment"], json!("external"));
    assert_eq!(shared_view["shared_image_text_space"], json!(true));
    let shared_tasks = shared_view["tasks"].as_array().unwrap();
    let shared_text = shared_tasks
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    let shared_visual = shared_tasks
        .iter()
        .find(|task| task["task_kind"] == "visual_embedding")
        .unwrap();
    for task in [shared_text, shared_visual] {
        assert_eq!(task["locality"], json!("external"));
        assert_eq!(task["requires_outbound"], json!(true));
        assert_eq!(task["space_id"].as_str().unwrap().len(), 64);
    }
    assert_eq!(shared_text["space_id"], shared_visual["space_id"]);

    let disabled_view = find_provider(providers, "disabled-p");
    assert_eq!(disabled_view["enabled"], json!(false));
    assert_eq!(disabled_view["tasks"][0]["locality"], json!("external"));

    // Task rows report the policy-resolved provider, locality and state; no
    // index head is active yet. Policy resolution picks the first enabled
    // capable provider (hybrid-p) whose text task runs locally.
    let tasks = capabilities["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 5);
    let text_task = tasks
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    assert_eq!(text_task["provider_state"], json!("ready"));
    assert_eq!(text_task["active_provider_id"], json!("hybrid-p"));
    assert_eq!(text_task["active_model"], json!("hybrid-model"));
    assert_eq!(text_task["active_model_version"], json!("3"));
    assert_eq!(text_task["local"], json!(true));
    assert_eq!(text_task["requires_outbound"], json!(false));
    assert!(text_task.get("active_head_generation").is_none());
    assert_eq!(text_task["active_space_id"].as_str().unwrap().len(), 64);
    assert_eq!(capabilities["summary"]["total_active"], json!(1));
    assert_eq!(
        capabilities["summary"]["task_coverage"]
            .as_array()
            .unwrap()
            .len(),
        5
    );

    // Human output lists provider deployment/local/external tasks and heads.
    let human = run_shiori(&runtime, &["analysis", "capabilities"]);
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(
        text.contains(
            "Provider local-p deployment=local enabled=true model=local-model@1 shared_image_text_space=false local_tasks=[text_embedding,visual_embedding] external_tasks=[]"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "Provider hybrid-p deployment=hybrid enabled=true model=hybrid-model@3 shared_image_text_space=false local_tasks=[text_embedding] external_tasks=[visual_embedding]"
        ),
        "{text}"
    );
    assert!(text.contains("shared_image_text_space=true"), "{text}");
    assert!(text.contains("Summary: total_active=1"), "{text}");

    // Local targets report local calls with zero external calls and work with
    // outbound_authorized = false.
    set_policy(&runtime, "text_embedding", "local-p", false);
    let targets = json!([{"task_kind": "text_embedding", "provider_id": "local-p"}]).to_string();
    let preview_local = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            &targets,
            "--asset-id",
            asset_id,
            "--json",
        ],
    );
    assert_eq!(preview_local["targets"][0]["provider_id"], json!("local-p"));
    assert_eq!(preview_local["targets"][0]["pending_units"], json!(1));
    assert_eq!(preview_local["targets"][0]["estimated_calls"], json!(1));
    assert_eq!(
        preview_local["targets"][0]["estimated_cost_cents"],
        json!(2)
    );
    assert_eq!(preview_local["targets"][0]["external_calls"], json!(0));
    assert_eq!(preview_local["targets"][0]["local_calls"], json!(1));
    assert_eq!(preview_local["summary"]["local_calls"], json!(1));
    assert_eq!(preview_local["summary"]["external_calls"], json!(0));

    // Disabled providers stay restricted in preview.
    set_policy(&runtime, "text_embedding", "disabled-p", true);
    let disabled_targets =
        json!([{"task_kind": "text_embedding", "provider_id": "disabled-p"}]).to_string();
    let preview_disabled = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            &disabled_targets,
            "--asset-id",
            asset_id,
            "--json",
        ],
    );
    assert_eq!(preview_disabled["targets"][0]["pending_units"], json!(0));
    assert_eq!(preview_disabled["targets"][0]["restricted_units"], json!(1));
    assert_eq!(preview_disabled["targets"][0]["estimated_calls"], json!(0));
    assert_eq!(
        preview_disabled["targets"][0]["estimated_cost_cents"],
        json!(0)
    );
    assert_eq!(
        preview_disabled["targets"][0]["wait_reason"],
        json!("provider_disabled")
    );
    assert_eq!(preview_disabled["targets"][0]["external_calls"], json!(0));
    assert_eq!(preview_disabled["targets"][0]["local_calls"], json!(0));
}

#[test]
fn cli_switch_preview_submit_activate_rollback_and_index_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let assets = seed_assets(
        &runtime,
        tmp.path(),
        &[
            ("switch-one", "CLI switch one"),
            ("switch-two", "CLI switch two"),
        ],
    );
    let stub = Stub::start();

    let _ = run_json(
        &runtime,
        &provider_set_args(
            "stub-a",
            &stub.endpoint,
            "model-a",
            "1",
            "text_embedding",
            "1",
            &[],
        ),
    );
    let _ = run_json(
        &runtime,
        &provider_set_args(
            "stub-b",
            &stub.endpoint,
            "model-b",
            "2",
            "text_embedding",
            "2",
            &[],
        ),
    );
    configure_settings(&runtime, "100", "2");
    set_policy(&runtime, "text_embedding", "stub-a", true);

    let baseline_job = submit_text_batch(&runtime);
    let baseline = wait_job(&runtime, &baseline_job);
    assert_eq!(baseline.status, JobStatus::Succeeded, "{baseline:?}");
    assert_eq!(stub.calls_with_task_model("text_embedding", "model-a"), 2);

    // Capabilities before any head: policy-resolved provider identity.
    let capabilities_before = run_json(&runtime, &["analysis", "capabilities", "--json"]);
    let text_before = capabilities_before["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    assert_eq!(text_before["active_provider_id"], json!("stub-a"));
    assert_eq!(text_before["active_model"], json!("model-a"));
    assert_eq!(text_before["active_model_version"], json!("1"));
    assert_eq!(text_before["provider_state"], json!("ready"));
    assert!(text_before.get("active_head_generation").is_none());
    assert_eq!(text_before["active_space_id"].as_str().unwrap().len(), 64);
    assert_eq!(
        capabilities_before["active_heads"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Preview accepts JSON and a file path; scope supports asset IDs.
    let targets_file = tmp.path().join("switch-targets.json");
    fs::write(
        &targets_file,
        serde_json::to_vec(&json!([
            {"task_kind": "text_embedding", "provider_id": "stub-b"}
        ]))
        .unwrap(),
    )
    .unwrap();
    let preview = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            targets_file.to_str().unwrap(),
            "--json",
        ],
    );
    let target = &preview["targets"][0];
    assert_eq!(target["task_kind"], json!("text_embedding"));
    assert_eq!(target["provider_id"], json!("stub-b"));
    assert_eq!(target["model"], json!("model-b"));
    assert_eq!(target["model_version"], json!("2"));
    let space_b = target["space_id"].as_str().unwrap().to_string();
    assert_eq!(space_b.len(), 64);
    assert!(target.get("current_generation").is_none());
    assert_eq!(target["eligible_assets"], json!(2));
    assert_eq!(target["pending_units"], json!(2));
    assert_eq!(target["reusable_units"], json!(0));
    assert_eq!(target["restricted_units"], json!(0));
    assert_eq!(target["estimated_calls"], json!(2));
    assert_eq!(target["estimated_cost_cents"], json!(4));
    assert_eq!(target["external_calls"], json!(2));
    assert_eq!(target["local_calls"], json!(0));
    assert_eq!(preview["summary"]["targets"], json!(1));
    assert_eq!(preview["summary"]["pending_units"], json!(2));
    assert_eq!(preview["summary"]["estimated_cost_cents"], json!(4));

    // Unknown asset IDs are excluded from preview.
    let missing_asset = "018f4c2a-0000-7000-8000-0000000000ff";
    let preview_excluded = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            &targets_file.to_string_lossy(),
            "--asset-id",
            missing_asset,
            "--json",
        ],
    );
    assert_eq!(preview_excluded["targets"][0]["eligible_assets"], json!(0));
    assert_eq!(preview_excluded["targets"][0]["pending_units"], json!(0));
    assert_eq!(
        preview_excluded["targets"][0]["excluded"][0]["asset_id"],
        json!(missing_asset)
    );
    assert_eq!(
        preview_excluded["targets"][0]["excluded"][0]["reason"],
        json!("not_found")
    );

    // Submit with idempotency replay and conflict on different parameters.
    let raw_targets = json!([{"task_kind": "text_embedding", "provider_id": "stub-b"}]).to_string();
    let submitted = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "submit",
            "--targets",
            &raw_targets,
            "--idempotency-key",
            "cli-switch-1",
            "--json",
        ],
    );
    let submitted_target = &submitted["targets"][0];
    assert_eq!(submitted_target["task_kind"], json!("text_embedding"));
    assert_eq!(submitted_target["provider_id"], json!("stub-b"));
    assert_eq!(submitted_target["model"], json!("model-b"));
    assert_eq!(submitted_target["model_version"], json!("2"));
    assert_eq!(submitted_target["space_id"], json!(space_b));
    assert_eq!(submitted_target["submit"]["status"], json!("queued"));
    assert_eq!(submitted_target["submit"]["unit_count"], json!(2));
    assert_eq!(submitted_target["submit"]["reused_count"], json!(0));
    assert_eq!(submitted_target["submit"]["estimated_cost_cents"], json!(4));
    let switch_job_id = submitted_target["submit"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    let replay = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "submit",
            "--targets",
            &raw_targets,
            "--idempotency-key",
            "cli-switch-1",
            "--json",
        ],
    );
    assert_eq!(
        replay["targets"][0]["submit"]["job_id"],
        json!(switch_job_id)
    );
    let conflict = run_shiori(
        &runtime,
        &[
            "analysis",
            "switch",
            "submit",
            "--targets",
            &raw_targets,
            "--asset-id",
            &assets[0],
            "--idempotency-key",
            "cli-switch-1",
            "--json",
        ],
    );
    assert!(!conflict.status.success());
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        stderr.contains("conflict")
            && stderr.contains("idempotency_key_reused_with_different_params"),
        "stderr: {stderr}"
    );

    let switch_job = wait_job(&runtime, &switch_job_id);
    assert_eq!(switch_job.status, JobStatus::Succeeded, "{switch_job:?}");
    let JobResult::AnalysisBatch(batch) = switch_job.result.expect("job result") else {
        panic!("expected analysis batch result");
    };
    assert_eq!(batch.counts.total, 2);
    assert_eq!(batch.counts.succeeded, 2);
    assert_eq!(stub.calls_with_task_model("text_embedding", "model-b"), 2);

    // First activation has no previous head; rollback removes it and falls back
    // to policy resolution.
    let head = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "activate",
            "--task-kind",
            "text_embedding",
            "--provider-id",
            "stub-b",
            "--json",
        ],
    );
    assert_eq!(head["active"]["provider_id"], json!("stub-b"));
    assert_eq!(head["active"]["model"], json!("model-b"));
    assert_eq!(head["active"]["model_version"], json!("2"));
    assert_eq!(head["active"]["generation"], json!(1));
    assert_eq!(head["active"]["space_id"], json!(space_b));
    assert_eq!(head["active"]["switch_job_id"], json!(switch_job_id));
    assert!(head.get("previous").is_none());

    let capabilities_after = run_json(&runtime, &["analysis", "capabilities", "--json"]);
    let text_after = capabilities_after["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    assert_eq!(text_after["active_provider_id"], json!("stub-b"));
    assert_eq!(text_after["active_model"], json!("model-b"));
    assert_eq!(text_after["active_head_generation"], json!(1));
    assert_eq!(text_after["active_space_id"], json!(space_b));
    let active_heads = capabilities_after["active_heads"].as_array().unwrap();
    assert_eq!(active_heads.len(), 1);
    assert_eq!(active_heads[0]["task_kind"], json!("text_embedding"));
    assert_eq!(active_heads[0]["active"]["space_id"], json!(space_b));

    let status_b = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    let head_b_status = &status_b["heads"][0];
    assert_eq!(
        head_b_status["head"]["active"]["provider_id"],
        json!("stub-b")
    );
    assert_eq!(head_b_status["head"]["active"]["generation"], json!(1));
    assert!(head_b_status.get("previous_coverage").is_none());
    assert_eq!(head_b_status["coverage"]["covered_assets"], json!(2));
    assert_eq!(head_b_status["build_job"]["job_id"], json!(switch_job_id));
    assert_eq!(head_b_status["build_job"]["provider_id"], json!("stub-b"));
    assert_eq!(head_b_status["build_job"]["status"], json!("succeeded"));
    let space_b_active = status_b["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|space| space["space_id"] == space_b.as_str())
        .expect("space b active");
    assert_eq!(space_b_active["active"], json!(true));
    assert_eq!(space_b_active["previous"], json!(false));

    let fallback = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "rollback",
            "--task-kind",
            "text_embedding",
            "--expected-generation",
            "1",
            "--json",
        ],
    );
    assert_eq!(fallback["task_kind"], json!("text_embedding"));
    assert_eq!(fallback["fallback_to_policy"], json!(true));
    assert!(
        fallback.get("head").map(Value::is_null).unwrap_or(true),
        "fallback rollback should omit head: {fallback}"
    );

    let status_fallback = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    assert_eq!(status_fallback["heads"].as_array().unwrap().len(), 1);
    assert!(
        status_fallback["heads"][0]
            .get("head")
            .map(Value::is_null)
            .unwrap_or(true)
    );
    let spaces_fallback = status_fallback["spaces"].as_array().unwrap();
    let space_b_fallback = spaces_fallback
        .iter()
        .find(|space| space["space_id"] == space_b.as_str())
        .expect("space b kept after rollback");
    assert_eq!(space_b_fallback["active"], json!(false));
    assert_eq!(space_b_fallback["previous"], json!(false));
    assert!(space_b_fallback["usage"]["cost_cents"].as_u64().unwrap() >= 4);
    assert!(
        space_b_fallback["usage"]["total_calls"].as_u64().unwrap() >= 2,
        "old space usage must be retained: {space_b_fallback}"
    );
    let active_space_fallback = status_fallback["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|space| space["active"] == json!(true))
        .expect("policy-resolved active space");
    assert_eq!(active_space_fallback["provider_id"], json!("stub-a"));

    // Activate b again, then activate a to form a two-generation head.
    let head_b = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "activate",
            "--task-kind",
            "text_embedding",
            "--provider-id",
            "stub-b",
            "--json",
        ],
    );
    assert_eq!(head_b["active"]["generation"], json!(1));

    let head_a = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "activate",
            "--task-kind",
            "text_embedding",
            "--provider-id",
            "stub-a",
            "--expected-generation",
            "1",
            "--json",
        ],
    );
    assert_eq!(head_a["active"]["provider_id"], json!("stub-a"));
    assert_eq!(head_a["active"]["model"], json!("model-a"));
    assert_eq!(head_a["active"]["model_version"], json!("1"));
    assert_eq!(head_a["active"]["generation"], json!(2));
    let space_a = head_a["active"]["space_id"].as_str().unwrap().to_string();
    assert_eq!(head_a["previous"]["provider_id"], json!("stub-b"));
    assert_eq!(head_a["previous"]["generation"], json!(1));
    assert_eq!(head_a["previous"]["space_id"], json!(space_b));

    let status = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    assert_eq!(status["heads"].as_array().unwrap().len(), 1);
    let head_status = &status["heads"][0];
    assert_eq!(head_status["task_kind"], json!("text_embedding"));
    assert_eq!(
        head_status["head"]["active"]["provider_id"],
        json!("stub-a")
    );
    assert_eq!(head_status["head"]["active"]["generation"], json!(2));
    assert_eq!(
        head_status["head"]["previous"]["provider_id"],
        json!("stub-b")
    );
    assert_eq!(head_status["coverage"]["covered_assets"], json!(2));
    assert_eq!(head_status["coverage"]["applicable_assets"], json!(2));
    assert_eq!(head_status["previous_coverage"]["covered_assets"], json!(2));
    assert!(
        head_status
            .get("build_job")
            .map(Value::is_null)
            .unwrap_or(true),
        "no switch job targets active head stub-a: {head_status}"
    );

    let spaces = status["spaces"].as_array().unwrap();
    let space_b_view = spaces
        .iter()
        .find(|space| space["space_id"] == space_b.as_str())
        .expect("space b");
    assert_eq!(space_b_view["provider_id"], json!("stub-b"));
    assert_eq!(space_b_view["tasks"], json!(["text_embedding"]));
    assert_eq!(space_b_view["active"], json!(false));
    assert_eq!(space_b_view["previous"], json!(true));
    assert_eq!(space_b_view["coverage"][0]["applicable_assets"], json!(2));
    assert_eq!(space_b_view["coverage"][0]["covered_assets"], json!(2));
    assert!(space_b_view["usage"]["cost_cents"].as_u64().unwrap() >= 4);
    assert!(space_b_view["usage"]["external_calls"].as_u64().unwrap() >= 2);
    assert_eq!(space_b_view["usage"]["local_calls"], json!(0));
    assert_eq!(
        space_b_view["usage"]["external_calls"],
        space_b_view["usage"]["total_calls"]
    );

    let space_a_view = spaces
        .iter()
        .find(|space| space["space_id"] == space_a.as_str())
        .expect("space a");
    assert_eq!(space_a_view["provider_id"], json!("stub-a"));
    assert_eq!(space_a_view["active"], json!(true));
    assert_eq!(space_a_view["previous"], json!(false));
    assert!(space_a_view["usage"]["cost_cents"].as_u64().unwrap() >= 2);
    assert_eq!(space_a_view["usage"]["local_calls"], json!(0));
    assert_eq!(
        space_a_view["usage"]["external_calls"],
        space_a_view["usage"]["total_calls"]
    );

    assert!(status["usage_today"]["external_calls"].as_u64().unwrap() >= 4);
    assert!(
        status["usage_today"]["external_spent_cents"]
            .as_u64()
            .unwrap()
            >= 6
    );
    assert_eq!(status["usage_today"]["local_calls"], json!(0));
    assert_eq!(status["usage_today"]["local_spent_cents"], json!(0));

    // Human index status includes heads, previous generation coverage, spaces,
    // cost and external/local call split.
    let human_status = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
        ],
    );
    assert!(human_status.status.success());
    let text = String::from_utf8_lossy(&human_status.stdout);
    assert!(
        text.contains("Head task=text_embedding provider=stub-a"),
        "{text}"
    );
    assert!(text.contains("previous provider=stub-b"), "{text}");
    assert!(text.contains("previous_coverage"), "{text}");
    assert!(text.contains("Space "), "{text}");
    assert!(text.contains("cost_cents="), "{text}");
    assert!(text.contains("external_calls="), "{text}");
    assert!(text.contains("local_calls=0"), "{text}");

    // Rollback swaps active and previous and increments the generation.
    let rolled = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "rollback",
            "--task-kind",
            "text_embedding",
            "--expected-generation",
            "2",
            "--json",
        ],
    );
    assert_eq!(rolled["fallback_to_policy"], json!(false));
    assert_eq!(rolled["head"]["active"]["provider_id"], json!("stub-b"));
    assert_eq!(rolled["head"]["active"]["generation"], json!(3));
    assert_eq!(rolled["head"]["previous"]["provider_id"], json!("stub-a"));
    assert_eq!(rolled["head"]["previous"]["generation"], json!(2));

    let human_rollback = run_shiori(
        &runtime,
        &[
            "analysis",
            "switch",
            "rollback",
            "--task-kind",
            "text_embedding",
        ],
    );
    assert!(human_rollback.status.success());
    let text = String::from_utf8_lossy(&human_rollback.stdout);
    assert!(
        text.contains("Head task=text_embedding provider=stub-a")
            && text.contains("generation=4")
            && text.contains("previous provider=stub-b"),
        "{text}"
    );

    let stale = run_shiori(
        &runtime,
        &[
            "analysis",
            "switch",
            "rollback",
            "--task-kind",
            "text_embedding",
            "--expected-generation",
            "1",
            "--json",
        ],
    );
    assert!(!stale.status.success());
    let stderr = String::from_utf8_lossy(&stale.stderr);
    assert!(
        stderr.contains("conflict") && stderr.contains("stale_generation"),
        "stderr: {stderr}"
    );
}

#[test]
fn cli_switch_cancel_skips_queued_units_and_keeps_head_unset() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let _assets = seed_assets(
        &runtime,
        tmp.path(),
        &[
            ("cancel-one", "CLI cancel one"),
            ("cancel-two", "CLI cancel two"),
        ],
    );
    let stub = Stub::start();

    let _ = run_json(
        &runtime,
        &provider_set_args(
            "stub-c",
            &stub.endpoint,
            "model-c",
            "1",
            "text_embedding",
            "1",
            &[],
        ),
    );
    configure_settings(&runtime, "100", "1");
    set_policy(&runtime, "text_embedding", "stub-c", true);
    stub.block_task("text_embedding");

    let targets = json!([{"task_kind": "text_embedding", "provider_id": "stub-c"}]).to_string();
    let submitted = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "submit",
            "--targets",
            &targets,
            "--json",
        ],
    );
    let job_id = submitted["targets"][0]["submit"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(submitted["targets"][0]["submit"]["unit_count"], json!(2));

    assert!(
        stub.wait_block_started(Duration::from_secs(10)),
        "in-flight switch unit did not reach the provider"
    );
    // Wait for the job to be observed running before cancelling.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let job = run_json(&runtime, &["job", "get", "--job-id", &job_id, "--json"]);
        if job["status"] == json!("running") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "job did not enter running: {job}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let cancel = run_json(
        &runtime,
        &[
            "job",
            "cancel",
            "--job-id",
            &job_id,
            "--reason",
            "switch no longer needed",
            "--json",
        ],
    );
    assert_eq!(cancel["previous_status"], json!("running"));
    assert_eq!(cancel["status"], json!("running"));
    assert_eq!(cancel["cancel_outcome"], json!("cancel_requested"));
    assert_eq!(cancel["cancelled"], json!(false));
    assert_eq!(cancel["reason"], json!("switch no longer needed"));

    stub.release();
    let finished = wait_job(&runtime, &job_id);
    assert_eq!(finished.status, JobStatus::Cancelled, "{finished:?}");
    assert_eq!(
        stub.calls_with_task_model("text_embedding", "model-c"),
        1,
        "queued pinned units must not be dispatched after cancellation"
    );

    let status = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    assert!(
        status["heads"][0]
            .get("head")
            .map(Value::is_null)
            .unwrap_or(true),
        "cancelled build must not change the head: {status}"
    );
    let space = status["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|space| space["provider_id"] == "stub-c")
        .expect("in-flight result space");
    assert_eq!(space["coverage"][0]["covered_assets"], json!(1));
    assert_eq!(space["usage"]["total_calls"], json!(1));
    assert_eq!(space["usage"]["cost_cents"], json!(1));
    assert_eq!(space["usage"]["external_calls"], json!(1));
    assert_eq!(status["usage_today"]["external_calls"], json!(1));
    assert_eq!(status["usage_today"]["external_spent_cents"], json!(1));
    assert_eq!(status["usage_today"]["local_calls"], json!(0));

    let again = run_json(&runtime, &["job", "cancel", "--job-id", &job_id, "--json"]);
    assert_eq!(again["cancel_outcome"], json!("already_cancelled"));
    assert_eq!(again["cancelled"], json!(true));
}

#[test]
fn cli_index_compare_frozen_samples_and_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let assets = seed_assets(&runtime, tmp.path(), &[("compare-one", "ALPHA_MATCH")]);
    let asset_id = assets[0].clone();
    let stub = Stub::start();

    let _ = run_json(
        &runtime,
        &provider_set_args(
            "empty",
            &stub.endpoint,
            "model-empty",
            "1",
            "text_embedding",
            "1",
            &[],
        ),
    );
    let _ = run_json(
        &runtime,
        &provider_set_args(
            "good",
            &stub.endpoint,
            "model-good",
            "1",
            "text_embedding",
            "3",
            &[],
        ),
    );
    configure_settings(&runtime, "100", "2");
    set_policy(&runtime, "text_embedding", "good", true);

    let good_job = submit_text_batch(&runtime);
    let good = wait_job(&runtime, &good_job);
    assert_eq!(good.status, JobStatus::Succeeded, "{good:?}");
    assert_eq!(
        stub.calls_with_task_model("text_embedding", "model-good"),
        1
    );

    let status_before = run_json(&runtime, &["analysis", "index", "status", "--json"]);
    assert!(
        status_before["heads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|head| head["task_kind"] == "text_embedding")
            .and_then(|head| head.get("head"))
            .map(Value::is_null)
            .unwrap_or(true),
        "compare must start without an active head: {status_before}"
    );

    let samples_file = tmp.path().join("samples.json");
    fs::write(
        &samples_file,
        serde_json::to_vec(&json!([
            {
                "id": "q1",
                "query": "zzz_nomatch_token",
                "expected_asset_ids": [asset_id]
            },
            {
                "id": "q2",
                "query": "zzz_nomatch_token",
                "no_result": true
            },
            {
                "id": "q3",
                "query": "zzz_nomatch_token",
                "must_exclude_asset_ids": [asset_id]
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let compared = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--provider-ids",
            "empty,good",
            "--samples",
            samples_file.to_str().unwrap(),
            "--limit",
            "5",
            "--json",
        ],
    );
    assert_eq!(compared["task_kind"], json!("text_embedding"));
    assert_eq!(compared["from"]["provider_id"], json!("empty"));
    assert_eq!(compared["from"]["model"], json!("model-empty"));
    assert_eq!(compared["to"]["provider_id"], json!("good"));
    assert_eq!(compared["to"]["model"], json!("model-good"));
    assert_eq!(compared["k"], json!(5));
    assert_eq!(compared["sample_hash"].as_str().unwrap().len(), 64);

    assert_eq!(compared["from_metrics"]["queries"], json!(3));
    assert_eq!(compared["from_metrics"]["recall_at_k"], json!(0.0));
    assert_eq!(compared["from_metrics"]["mrr"], json!(0.0));
    assert_eq!(compared["from_metrics"]["ndcg_at_k"], json!(0.0));
    assert_eq!(compared["from_metrics"]["no_result_accuracy"], json!(1.0));
    assert_eq!(
        compared["from_metrics"]["hard_constraint_violations"],
        json!(0)
    );
    assert_eq!(compared["from_metrics"]["provider_calls"], json!(0));
    assert_eq!(compared["from_metrics"]["cost_cents"], json!(0));
    assert_eq!(
        compared["from_metrics"]["per_query"][0]["result_asset_ids"],
        json!([])
    );
    assert_eq!(
        compared["from_metrics"]["per_query"][1]["no_result_correct"],
        json!(true)
    );

    assert_eq!(compared["to_metrics"]["queries"], json!(3));
    assert_eq!(compared["to_metrics"]["recall_at_k"], json!(1.0));
    assert_eq!(compared["to_metrics"]["mrr"], json!(1.0));
    assert_eq!(compared["to_metrics"]["ndcg_at_k"], json!(1.0));
    assert_eq!(compared["to_metrics"]["no_result_accuracy"], json!(0.0));
    assert_eq!(
        compared["to_metrics"]["hard_constraint_violations"],
        json!(1)
    );
    assert_eq!(compared["to_metrics"]["provider_calls"], json!(3));
    assert_eq!(compared["to_metrics"]["cost_cents"], json!(9));
    assert_eq!(
        compared["to_metrics"]["per_query"][0]["result_asset_ids"],
        json!([asset_id])
    );
    assert_eq!(
        compared["to_metrics"]["per_query"][1]["no_result_correct"],
        json!(false)
    );

    assert_eq!(compared["delta"]["recall_at_k"], json!(1.0));
    assert_eq!(compared["delta"]["mrr"], json!(1.0));
    assert_eq!(compared["delta"]["ndcg_at_k"], json!(1.0));
    assert_eq!(compared["delta"]["no_result_accuracy"], json!(-1.0));
    assert_eq!(compared["delta"]["hard_constraint_violations"], json!(1));
    assert_eq!(compared["delta"]["provider_calls"], json!(3));
    assert_eq!(compared["delta"]["cost_cents"], json!(9));
    assert!(compared["notes"].as_array().unwrap().iter().any(|note| {
        note.as_str()
            .unwrap_or("")
            .contains("active index head is unchanged")
    }));

    // Query embeddings used the compared provider identity and were billed.
    assert_eq!(
        stub.calls_with_task_model("query_embedding", "model-good"),
        3
    );
    assert_eq!(
        stub.calls_with_task_model("query_embedding", "model-empty"),
        0
    );
    let usage = run_json(&runtime, &["analysis", "usage", "--json"]);
    assert_eq!(usage["external_calls"], json!(4));
    assert_eq!(usage["external_spent_cents"], json!(12));

    // The active head and policy are unchanged after compare.
    let status_after = run_json(&runtime, &["analysis", "index", "status", "--json"]);
    assert!(
        status_after["heads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|head| head["task_kind"] == "text_embedding")
            .and_then(|head| head.get("head"))
            .map(Value::is_null)
            .unwrap_or(true),
        "compare must not change the head: {status_after}"
    );
    let policy = run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "get",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    assert_eq!(policy["provider_id"], json!("good"));

    // Human output summarizes spaces, metrics and deltas.
    let human = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--from",
            "provider:empty",
            "--to",
            "provider:good",
            "--samples",
            samples_file.to_str().unwrap(),
            "--limit",
            "5",
        ],
    );
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("Compare task=text_embedding"), "{text}");
    assert!(
        text.contains("From: provider=empty model=model-empty@1"),
        "{text}"
    );
    assert!(
        text.contains("To: provider=good model=model-good@1"),
        "{text}"
    );
    assert!(text.contains("Delta:"), "{text}");
    assert!(text.contains("recall_at_k=1.0000"), "{text}");

    // Errors: selector requirements, missing active head, task restriction and
    // invalid sample payloads exit non-zero with stable reasons.
    let one_provider = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--provider-ids",
            "good",
            "--samples",
            samples_file.to_str().unwrap(),
        ],
    );
    assert!(!one_provider.status.success());
    assert!(
        String::from_utf8_lossy(&one_provider.stderr).contains("exactly two"),
        "stderr: {}",
        String::from_utf8_lossy(&one_provider.stderr)
    );

    let combined = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--provider-ids",
            "empty,good",
            "--from",
            "provider:empty",
            "--samples",
            samples_file.to_str().unwrap(),
        ],
    );
    assert!(!combined.status.success());
    assert!(
        String::from_utf8_lossy(&combined.stderr).contains("cannot be combined"),
        "stderr: {}",
        String::from_utf8_lossy(&combined.stderr)
    );

    let no_head = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--from",
            "head:active",
            "--to",
            "provider:good",
            "--samples",
            samples_file.to_str().unwrap(),
        ],
    );
    assert!(!no_head.status.success());
    let stderr = String::from_utf8_lossy(&no_head.stderr);
    assert!(
        stderr.contains("conflict") && stderr.contains("no_index_head"),
        "stderr: {stderr}"
    );

    let invalid_task = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "semantic_analysis",
            "--provider-ids",
            "empty,good",
            "--samples",
            samples_file.to_str().unwrap(),
        ],
    );
    assert!(!invalid_task.status.success());
    let stderr = String::from_utf8_lossy(&invalid_task.stderr);
    assert!(
        stderr.contains("invalid_request") && stderr.contains("invalid_value"),
        "stderr: {stderr}"
    );

    let invalid_samples = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--provider-ids",
            "empty,good",
            "--samples",
            "[{\"expected_asset_ids\":[\"018f4c2a-0000-7000-8000-0000000000ff\"]}]",
        ],
    );
    assert!(!invalid_samples.status.success());
    let stderr = String::from_utf8_lossy(&invalid_samples.stderr);
    assert!(
        stderr.contains("invalid compare sample"),
        "stderr: {stderr}"
    );
}
