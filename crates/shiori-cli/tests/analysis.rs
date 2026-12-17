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
}

impl Stub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(0usize));
        let thread_stop = Arc::clone(&stop);
        let thread_calls = Arc::clone(&calls);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let calls = Arc::clone(&thread_calls);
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
                            let response = match request["task_kind"].as_str() {
                                Some("text_embedding") | Some("visual_embedding") => {
                                    json!({ "embedding": [0.1, 0.2, 0.3] })
                                }
                                _ => json!({
                                    "summary": "CLI stub summary",
                                    "tags": ["向上爆发"],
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
    fs::write(
        samples.join("a/upward_burst.png"),
        make_png(64, 64, &vec![150u8; 64 * 64 * 4]),
    )
    .unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [{
                "source": "a/upward_burst.png",
                "metadata": {"title": "CLI asset", "tags": ["向上爆发"]},
                "frame_structure": {"mode": "single"}
            }]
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
            "semantic_analysis,text_embedding,visual_embedding",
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
    assert_eq!(coverage["total_active"], 1);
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
    let text = run_shiori(&runtime, &["analysis", "policy", "list"]);
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("semantic_analysis"));
    let text = run_shiori(&runtime, &["analysis", "coverage"]);
    assert!(text.status.success());

    let _ = run_shiori(&runtime, &["core", "stop", "--json"]);
    assert_eq!(*stub.calls.lock().unwrap(), 1);
}
