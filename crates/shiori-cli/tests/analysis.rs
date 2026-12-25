use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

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
    if candidate.is_file() {
        candidate
    } else {
        panic!("shiori-core binary not found at {}", candidate.display());
    }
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

struct Stub {
    endpoint: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    calls: Arc<Mutex<usize>>,
    fail: Arc<AtomicBool>,
    partial_semantic: Arc<AtomicBool>,
}

impl Stub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(0usize));
        let fail = Arc::new(AtomicBool::new(false));
        let partial_semantic = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_calls = Arc::clone(&calls);
        let thread_fail = Arc::clone(&fail);
        let thread_partial = Arc::clone(&partial_semantic);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let calls = Arc::clone(&thread_calls);
                        let fail = Arc::clone(&thread_fail);
                        let partial_semantic = Arc::clone(&thread_partial);
                        std::thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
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
                                            && let Some(pos) =
                                                raw.windows(4).position(|w| w == b"\r\n\r\n")
                                        {
                                            let end = pos + 4;
                                            header_end = Some(end);
                                            let text = String::from_utf8_lossy(&raw[..pos]);
                                            for line in text.lines() {
                                                if let Some((name, value)) = line.split_once(':')
                                                    && name
                                                        .trim()
                                                        .eq_ignore_ascii_case("content-length")
                                                {
                                                    content_length =
                                                        value.trim().parse().unwrap_or(0);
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
                            let body =
                                &raw[end..end + content_length.min(raw.len().saturating_sub(end))];
                            let Ok(request) = serde_json::from_slice::<Value>(body) else {
                                return;
                            };
                            *calls.lock().unwrap() += 1;
                            if fail.load(Ordering::SeqCst) {
                                let bytes =
                                    serde_json::to_vec(&json!({ "error": "CLI stub failure" }))
                                        .unwrap_or_default();
                                let head = format!(
                                    "HTTP/1.1 500 Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    bytes.len()
                                );
                                let _ = stream.write_all(head.as_bytes());
                                let _ = stream.write_all(&bytes);
                                let _ = stream.flush();
                                return;
                            }
                            let response = match request["task_kind"].as_str() {
                                Some("text_embedding") | Some("visual_embedding") => {
                                    json!({ "embedding": [0.1, 0.2, 0.3] })
                                }
                                Some("ocr") => json!({
                                    "frame_key": request["unit"]["frame_key"],
                                    "regions": [{
                                        "text": "CLI OCR text",
                                        "region": {"x": 0, "y": 0, "width": 8, "height": 8},
                                        "confidence": 0.8
                                    }],
                                    "frames_seen": [request["unit"]["frame_key"]],
                                }),
                                _ => {
                                    let mut response = json!({
                                        "summary": "CLI stub summary",
                                        "tags": ["向上爆发"],
                                        "confidence": 0.9
                                    });
                                    if partial_semantic.load(Ordering::SeqCst)
                                        && let Some(frame_key) = request
                                            .pointer("/input/frame_manifest/0/frame_key")
                                            .and_then(Value::as_str)
                                    {
                                        response["frames_seen"] = json!([frame_key]);
                                    }
                                    response
                                }
                            };
                            let bytes = serde_json::to_vec(&response).unwrap_or_default();
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&bytes);
                            let _ = stream.flush();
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
            stop,
            handle: Some(handle),
            calls,
            fail,
            partial_semantic,
        }
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// Minimal PNG encoder (stored deflate) matching the other CLI test.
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

#[test]
fn cli_analysis_provider_settings_policy_preview_submit_coverage_usage() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(samples.join("a")).unwrap();
    let png = make_png(64, 64, &vec![150u8; 64 * 64 * 4]);
    fs::write(samples.join("a/upward_burst.png"), &png).unwrap();
    fs::write(samples.join("a/second.png"), &png).unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [
                {
                    "source": "a/upward_burst.png",
                    "metadata": {"title": "CLI asset", "tags": ["向上爆发"]},
                    "frame_structure": {"mode": "single"}
                },
                {
                    "source": "a/second.png",
                    "metadata": {"title": "CLI second asset", "tags": ["向上爆发"]},
                    "frame_structure": {"mode": "single"}
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let stub = Stub::start();

    let started = run_json(
        &runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(started["started"], true);
    let root = run_json(
        &runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let plan = run_json(
        &runtime,
        &[
            "import",
            "plan",
            "--root-id",
            &root_id,
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ],
    );
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = run_json(
        &runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    let asset_id = commit["result"]["import_commit"]["items"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let second_asset_id = commit["result"]["import_commit"]["items"][1]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Defaults.
    let providers = run_json(&runtime, &["analysis", "provider", "list", "--json"]);
    assert_eq!(providers["providers"].as_array().unwrap().len(), 0);
    let settings = run_json(&runtime, &["analysis", "settings", "get", "--json"]);
    assert_eq!(settings["timezone"], "UTC");
    assert_eq!(settings["daily_budget_cents"], 0);
    assert_eq!(settings["max_concurrency"], 1);
    let policy = run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "get",
            "--task-kind",
            "semantic_analysis",
            "--json",
        ],
    );
    assert_eq!(policy["enabled"], true);
    assert_eq!(policy["trigger"], "manual");
    assert_eq!(policy["outbound_authorized"], false);
    let ocr_policy = run_json(
        &runtime,
        &["analysis", "policy", "get", "--task-kind", "ocr", "--json"],
    );
    assert_eq!(ocr_policy["task_kind"], "ocr");
    assert_eq!(ocr_policy["enabled"], false);
    assert_eq!(ocr_policy["trigger"], "manual");
    assert_eq!(ocr_policy["outbound_authorized"], false);
    let preview = run_json(
        &runtime,
        &[
            "analysis",
            "preview",
            "--task-kind",
            "semantic_analysis",
            "--asset-id",
            &asset_id,
            "--json",
        ],
    );
    assert_eq!(preview["restricted_units"], 1);
    assert_eq!(preview["estimated_calls"], 0);

    // Configure provider, settings and policy through the CLI.
    let provider = run_json(
        &runtime,
        &[
            "analysis",
            "provider",
            "set",
            "--provider-id",
            "stub",
            "--kind",
            "http_json",
            "--endpoint",
            &stub.endpoint,
            "--model",
            "cli-model",
            "--version",
            "1",
            "--capabilities",
            "semantic_analysis,text_embedding,visual_embedding,ocr,multimodal_rerank",
            "--cost-cents-per-call",
            "2",
            "--json",
        ],
    );
    assert_eq!(provider["provider"]["provider_id"], "stub");
    let provider_list = run_json(&runtime, &["analysis", "provider", "list", "--json"]);
    assert_eq!(provider_list["providers"].as_array().unwrap().len(), 1);

    let settings = run_json(
        &runtime,
        &[
            "analysis",
            "settings",
            "set",
            "--timezone",
            "+08:00",
            "--daily-budget-cents",
            "10",
            "--max-concurrency",
            "2",
            "--json",
        ],
    );
    assert_eq!(settings["timezone"], "+08:00");
    assert_eq!(settings["daily_budget_cents"], 10);
    assert_eq!(settings["max_concurrency"], 2);

    let policy = run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "set",
            "--task-kind",
            "semantic_analysis",
            "--enabled",
            "--trigger",
            "manual",
            "--provider-id",
            "stub",
            "--outbound-authorized",
            "--json",
        ],
    );
    assert_eq!(policy["enabled"], true);
    assert_eq!(policy["outbound_authorized"], true);
    assert_eq!(policy["provider_id"], "stub");

    let preview = run_json(
        &runtime,
        &[
            "analysis",
            "preview",
            "--task-kind",
            "semantic_analysis",
            "--asset-id",
            &asset_id,
            "--json",
        ],
    );
    assert_eq!(preview["pending_units"], 1);
    assert_eq!(preview["estimated_calls"], 1);
    assert_eq!(preview["estimated_cost_cents"], 2);

    let submit = run_json(
        &runtime,
        &[
            "analysis",
            "submit",
            "--task-kind",
            "semantic_analysis",
            "--asset-id",
            &asset_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(submit["status"], "succeeded");
    assert_eq!(submit["result"]["analysis_batch"]["counts"]["succeeded"], 1);
    let job_id = submit["job_id"].as_str().unwrap().to_string();
    let job = run_json(&runtime, &["job", "get", "--job-id", &job_id, "--json"]);
    assert_eq!(job["status"], "succeeded");

    let coverage = run_json(&runtime, &["analysis", "coverage", "--json"]);
    assert_eq!(coverage["total_active"], 2);
    assert_eq!(
        coverage["machine_suggestions"]["assets_with_suggestions"],
        1
    );
    assert_eq!(coverage["tasks"][0]["covered_assets"], 1);

    let usage = run_json(&runtime, &["analysis", "usage", "--json"]);
    assert_eq!(usage["spent_cents"], 2);
    assert_eq!(usage["entries"].as_array().unwrap().len(), 1);

    // Readable text output for key commands.
    let text = run_shiori(&runtime, &["analysis", "settings", "get"]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("Timezone: +08:00"));
    let text = run_shiori(&runtime, &["analysis", "provider", "list"]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains(
            "capabilities=semantic_analysis,text_embedding,visual_embedding,ocr,multimodal_rerank"
        ),
        "provider list must use snaked capabilities: {text}"
    );
    let text = run_shiori(&runtime, &["analysis", "policy", "list"]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("semantic_analysis"));
    assert!(text.contains("trigger=manual"));
    assert!(text.contains("windows=-"));
    let text = run_shiori(&runtime, &["analysis", "coverage"]);
    assert!(text.status.success());

    let text = run_shiori(&runtime, &["job", "get", "--job-id", &job_id]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("Kind: analysis_batch"), "job text: {text}");
    assert!(text.contains("Status: succeeded"), "job text: {text}");

    // A failed provider call exposes failure_reason in usage text output.
    stub.fail.store(true, Ordering::SeqCst);
    let failed_submit = run_json(
        &runtime,
        &[
            "analysis",
            "submit",
            "--task-kind",
            "semantic_analysis",
            "--asset-id",
            &second_asset_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(failed_submit["status"], "failed");
    let failed_job_id = failed_submit["job_id"].as_str().unwrap().to_string();
    let text = run_shiori(&runtime, &["job", "get", "--job-id", &failed_job_id]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("Status: failed"), "failed job text: {text}");
    let text = run_shiori(&runtime, &["analysis", "usage"]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains("failure_reason=provider_http_status"),
        "usage text must include failure_reason: {text}"
    );

    // Scheduled policy text output includes windows and snake_case trigger.
    let scheduled = run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "set",
            "--task-kind",
            "semantic_analysis",
            "--enabled",
            "--trigger",
            "scheduled",
            "--window",
            "09:00-10:00",
            "--provider-id",
            "stub",
            "--outbound-authorized",
            "--json",
        ],
    );
    assert_eq!(scheduled["trigger"], "scheduled");
    assert_eq!(scheduled["windows"][0]["start_local"], "09:00");
    let text = run_shiori(
        &runtime,
        &[
            "analysis",
            "policy",
            "get",
            "--task-kind",
            "semantic_analysis",
        ],
    );
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("trigger=scheduled"), "policy text: {text}");
    assert!(text.contains("windows=09:00-10:00"), "policy text: {text}");

    // OCR policy, preview, submit and coverage are exposed through the CLI.
    stub.fail.store(false, Ordering::SeqCst);
    let ocr_set = run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "set",
            "--task-kind",
            "ocr",
            "--enabled",
            "--trigger",
            "manual",
            "--provider-id",
            "stub",
            "--outbound-authorized",
            "--json",
        ],
    );
    assert_eq!(ocr_set["task_kind"], "ocr");
    assert_eq!(ocr_set["enabled"], true);
    let ocr_preview = run_json(
        &runtime,
        &[
            "analysis",
            "preview",
            "--task-kind",
            "ocr",
            "--asset-id",
            &second_asset_id,
            "--json",
        ],
    );
    assert_eq!(ocr_preview["task_kind"], "ocr");
    assert_eq!(ocr_preview["pending_units"], 1);
    assert_eq!(ocr_preview["estimated_calls"], 1);
    let ocr_submit = run_json(
        &runtime,
        &[
            "analysis",
            "submit",
            "--task-kind",
            "ocr",
            "--asset-id",
            &second_asset_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(ocr_submit["status"], "succeeded");
    assert_eq!(ocr_submit["result"]["analysis_batch"]["task_kind"], "ocr");
    assert_eq!(
        ocr_submit["result"]["analysis_batch"]["counts"]["succeeded"],
        1
    );
    let coverage = run_json(&runtime, &["analysis", "coverage", "--json"]);
    assert_eq!(coverage["tasks"][3]["task_kind"], "ocr");
    assert_eq!(coverage["tasks"][3]["covered_assets"], 1);
    let usage = run_json(&runtime, &["analysis", "usage", "--json"]);
    assert!(
        usage["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["task_kind"] == "ocr" && entry["status"] == "succeeded")
    );

    // Maintenance pause-index/resume-index via CLI.
    let paused = run_json(&runtime, &["maintenance", "pause-index", "--json"]);
    assert_eq!(paused["index_paused"], true);
    let resumed = run_shiori(&runtime, &["maintenance", "resume-index"]);
    assert!(resumed.status.success());
    assert!(
        String::from_utf8_lossy(&resumed.stdout).contains("index_paused=false"),
        "resume text: {}",
        String::from_utf8_lossy(&resumed.stdout)
    );

    let _ = run_shiori(&runtime, &["core", "stop", "--json"]);
    assert_eq!(*stub.calls.lock().unwrap(), 3);
}

#[test]
fn cli_semantic_partial_coverage_text_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(samples.join("a")).unwrap();
    let png = make_png(128, 64, &vec![160u8; 128 * 64 * 4]);
    fs::write(samples.join("a/two_frames.png"), &png).unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [{
                "source": "a/two_frames.png",
                "metadata": {"title": "CLI long-ish asset"},
                "frame_structure": {
                    "mode": "grid",
                    "grid": {
                        "columns": 2,
                        "rows": 1,
                        "origin": [0, 0],
                        "cell": [64, 64],
                        "gap": [0, 0],
                        "order": "row_major"
                    },
                    "sequences": [{
                        "name": "default",
                        "frames": ["f00", "f01"],
                        "fps": 12.0,
                        "loop": true
                    }]
                }
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let stub = Stub::start();
    stub.partial_semantic.store(true, Ordering::SeqCst);
    let started = run_json(
        &runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(started["started"], true);
    let root = run_json(
        &runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let plan = run_json(
        &runtime,
        &[
            "import",
            "plan",
            "--root-id",
            &root_id,
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ],
    );
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = run_json(
        &runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(commit["status"], "succeeded");
    let empty = run_json(
        &runtime,
        &[
            "analysis",
            "preview",
            "--task-kind",
            "semantic_analysis",
            "--asset-class",
            "static_image",
            "--json",
        ],
    );
    assert_eq!(empty["eligible_assets"], 0);
    run_json(
        &runtime,
        &[
            "analysis",
            "provider",
            "set",
            "--provider-id",
            "stub",
            "--kind",
            "http_json",
            "--endpoint",
            &stub.endpoint,
            "--model",
            "cli-model",
            "--version",
            "1",
            "--capabilities",
            "semantic_analysis",
            "--cost-cents-per-call",
            "1",
            "--json",
        ],
    );
    run_json(
        &runtime,
        &[
            "analysis",
            "settings",
            "set",
            "--daily-budget-cents",
            "10",
            "--json",
        ],
    );
    run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "set",
            "--task-kind",
            "semantic_analysis",
            "--enabled",
            "--trigger",
            "manual",
            "--provider-id",
            "stub",
            "--outbound-authorized",
            "--json",
        ],
    );
    let submit = run_json(
        &runtime,
        &[
            "analysis",
            "submit",
            "--task-kind",
            "semantic_analysis",
            "--asset-class",
            "frame_sequence",
            "--wait",
            "--json",
        ],
    );
    assert_eq!(submit["status"], "succeeded");
    let coverage = run_json(&runtime, &["analysis", "coverage", "--json"]);
    assert_eq!(
        coverage["semantic_partial_sequences"][0]["processed_frames"],
        json!(1)
    );
    assert_eq!(
        coverage["semantic_partial_sequences"][0]["applicable_frames"],
        json!(2)
    );
    assert_eq!(
        coverage["semantic_partial_sequences"][0]["frames_seen"],
        json!(["f00"])
    );
    let text = run_shiori(&runtime, &["analysis", "coverage"]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains("semantic_partial "),
        "coverage text must include semantic partial row: {text}"
    );
    assert!(text.contains("frames 1/2"), "coverage text: {text}");
    assert!(text.contains("segments 1/1"), "coverage text: {text}");
    let _ = run_shiori(&runtime, &["core", "stop", "--json"]);
}
