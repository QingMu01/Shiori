//! Phase 5.2 CLI tests: timed preview/audition/export/save-as, media index,
//! transcription policies/batches, timed search and tool-missing degradation.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

const WIDTH: u32 = 16;
const HEIGHT: u32 = 16;
const FRAMES: usize = 96;
const FPS: u32 = 24;
const AUDIO_MS: u64 = 4_000;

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
        panic!(
            "shiori-core binary not found at {}; run cargo test --workspace",
            candidate.display()
        );
    }
}

fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    run_shiori_env(runtime, args, &[])
}

fn run_shiori_env(runtime: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
    for (key, value) in envs {
        command.env(key, value);
    }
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

fn run_json_env(runtime: &Path, args: &[&str], envs: &[(&str, &str)]) -> Value {
    parse_json(&run_shiori_env(runtime, args, envs))
}

fn run_text(runtime: &Path, args: &[&str]) -> String {
    let output = run_shiori(runtime, args);
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stop_core(runtime: &Path) {
    let _ = run_shiori(runtime, &["core", "stop", "--json"]);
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

fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write sample");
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

fn generate_av_clip(video_path: &Path) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = video_path.with_extension("raw");
    let wav_path = video_path.with_extension("wav");
    let mut raw = Vec::with_capacity(FRAMES * (WIDTH * HEIGHT * 4) as usize);
    for index in 0..FRAMES {
        let pixel = [
            ((index * 2) % 256) as u8,
            ((index * 3) % 256) as u8,
            ((index * 5) % 256) as u8,
            255u8,
        ];
        for _ in 0..(WIDTH * HEIGHT) {
            raw.extend_from_slice(&pixel);
        }
    }
    fs::write(&raw_path, &raw).unwrap();
    write_wav(
        &wav_path,
        16_000,
        AUDIO_MS,
        &[(0, 800, 440.0), (1600, 2400, 660.0)],
    );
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

fn sidecar_srt(first: &str, second: &str) -> String {
    format!(
        "1\n00:00:00,500 --> 00:00:01,200\n{first}\n\n2\n00:00:02,500 --> 00:00:03,100\n{second}\n"
    )
}

fn write_clip_manifest(samples: &Path, with_real_media: bool) -> PathBuf {
    if with_real_media {
        generate_av_clip(&samples.join("media/clip.mkv"));
    } else {
        write_file(samples, "media/clip.mkv", b"not a real matroska container");
    }
    write_file(
        samples,
        "media/clip.srt",
        sidecar_srt("lantern in the mist", "another lantern").as_bytes(),
    );
    let manifest_path = samples
        .parent()
        .expect("samples parent")
        .join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [{
                "source": "media/clip.mkv",
                "files": [{ "role": "subtitle", "source": "media/clip.srt" }],
                "metadata": { "title": "Spark clip" }
            }]
        }))
        .expect("manifest json"),
    )
    .expect("write manifest");
    manifest_path
}

fn import_clip(runtime: &Path, samples: &Path, manifest_path: &Path) -> (String, String) {
    let root = run_json(
        runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let plan = run_json(
        runtime,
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
    assert_eq!(plan["success_count"], json!(1), "plan: {plan}");
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = run_json(
        runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(commit["status"], json!("succeeded"), "commit: {commit}");
    let item = &commit["result"]["import_commit"]["items"][0];
    (
        item["asset_id"].as_str().unwrap().to_string(),
        item["version_id"].as_str().unwrap().to_string(),
    )
}

struct TranscriptionStub {
    endpoint: String,
    calls: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TranscriptionStub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).unwrap();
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
                        std::thread::spawn(move || handle_stub_request(stream, &calls));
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

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl Drop for TranscriptionStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_stub_request(mut stream: std::net::TcpStream, calls: &Arc<Mutex<Vec<Value>>>) {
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
    let start = request
        .pointer("/input/start_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let end = request
        .pointer("/input/end_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let response = if end > start {
        json!({
            "language": "en",
            "segments": [{ "start_ms": start, "end_ms": end, "text": "orchid" }]
        })
    } else {
        json!({ "language": "en", "segments": [] })
    };
    let bytes = serde_json::to_vec(&response).unwrap_or_default();
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&bytes);
    let _ = stream.flush();
}

#[test]
fn cli_timed_tool_missing_media_index_and_analysis_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(&samples).expect("samples");
    let manifest_path = write_clip_manifest(&samples, false);
    let started = run_json_env(
        &runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
        &[("PATH", "/nonexistent-shiori-tools")],
    );
    assert_eq!(started["started"], json!(true));
    let (asset_id, version_id) = import_clip(&runtime, &samples, &manifest_path);

    // Media index submit, reuse, terminal status and cancel outcome.
    let submitted = run_json(
        &runtime,
        &[
            "media",
            "index",
            "submit",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--json",
        ],
    );
    let submitted_job = submitted["job_id"].as_str().unwrap().to_string();
    assert_eq!(submitted["asset_id"], json!(asset_id));
    assert_eq!(submitted["version_id"], json!(version_id));
    let job = run_json(
        &runtime,
        &[
            "media",
            "index",
            "submit",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(job["status"], json!("succeeded"), "{job}");
    assert_eq!(job["kind"], json!("media_index"));
    let result = &job["result"]["media_index"];
    assert_eq!(result["status"], json!("partial"), "{result}");
    assert_eq!(result["tool_missing"], json!(true));
    let job_id = job["job_id"].as_str().unwrap().to_string();
    let _ = submitted_job;
    let cancelled = run_json(&runtime, &["job", "cancel", "--job-id", &job_id, "--json"]);
    assert_eq!(cancelled["kind"], json!("media_index"));
    assert_eq!(cancelled["cancel_outcome"], json!("already_terminal"));
    let jobs = run_json(
        &runtime,
        &[
            "job",
            "list",
            "--kind",
            "media_index",
            "--limit",
            "10",
            "--json",
        ],
    );
    assert!(
        jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|job| job["job_id"] == json!(job_id)),
        "{jobs}"
    );
    let job_text = run_text(&runtime, &["job", "get", "--job-id", &job_id]);
    assert!(job_text.contains("Result: media_index"), "{job_text}");
    assert!(job_text.contains("tool_missing=true"), "{job_text}");
    assert!(job_text.contains("stage["), "{job_text}");

    // Content formats/inspect/units expose tool_missing without requiring ffmpeg.
    let formats = run_json(&runtime, &["content", "formats", "--json"]);
    let mkv = formats["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|format| format["format_id"] == json!("mkv"))
        .expect("mkv format");
    assert_eq!(mkv["asset_class"], json!("timed_media"));
    assert!(
        mkv["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["id"] == json!("ffmpeg") && tool["available"] == json!(false)),
        "{mkv}"
    );
    let formats_text = run_text(&runtime, &["content", "formats"]);
    assert!(formats_text.contains("format_id=mkv"), "{formats_text}");
    assert!(formats_text.contains("ffmpeg"), "{formats_text}");

    let inspect = run_json(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--include-units",
            "--json",
        ],
    );
    assert_eq!(inspect["profile"]["parse_state"], json!("tool_missing"));
    assert!(inspect["timed_index"].is_object(), "{inspect}");
    let inspect_text = run_text(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &asset_id,
            "--include-units",
        ],
    );
    assert!(inspect_text.contains("Timed index:"), "{inspect_text}");
    assert!(inspect_text.contains("track_id=sub0"), "{inspect_text}");
    assert!(inspect_text.contains("start_ms=500"), "{inspect_text}");

    let units_text = run_text(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &asset_id,
            "--kind",
            "subtitle_cue",
        ],
    );
    assert!(units_text.contains("track_id=sub0"), "{units_text}");
    assert!(units_text.contains("start_ms=2500"), "{units_text}");

    // Audition and timed preview fail with the stable tool_missing error.
    let audition = run_shiori(
        &runtime,
        &[
            "content",
            "audition",
            "--asset-id",
            &asset_id,
            "--start-ms",
            "0",
            "--end-ms",
            "500",
        ],
    );
    assert!(!audition.status.success());
    let stderr = String::from_utf8_lossy(&audition.stderr);
    assert!(stderr.contains("tool_missing"), "stderr: {stderr}");
    let timed_preview = run_shiori(
        &runtime,
        &[
            "preview",
            "timed",
            "--asset-id",
            &asset_id,
            "--start-ms",
            "0",
            "--end-ms",
            "500",
            "--sample-rate-num",
            "24",
            "--sample-rate-den",
            "1",
        ],
    );
    assert!(!timed_preview.status.success());
    let stderr = String::from_utf8_lossy(&timed_preview.stderr);
    assert!(stderr.contains("tool_missing"), "stderr: {stderr}");

    // Search still finds sidecar subtitle cues with timed locations.
    let search = run_json(&runtime, &["search", "lantern", "--json"]);
    let card = search["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["version_id"] == json!(version_id))
        .expect("video card");
    assert_eq!(card["timed_match"]["hit_basis"], json!("subtitle"));
    assert_eq!(card["timed_match"]["track_id"], json!("sub0"));
    assert!(
        card["content_locations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|location| location["track_id"] == json!("sub0") && location["start_ms"].is_u64()),
        "{card}"
    );
    let search_text = run_text(&runtime, &["search", "lantern"]);
    assert!(search_text.contains("timed_match:"), "{search_text}");
    assert!(search_text.contains("track_id=sub0"), "{search_text}");
    assert!(search_text.contains("start_ms="), "{search_text}");

    // Timed export spec preflight errors happen before touching the target.
    let target = tempfile::tempdir().expect("export target");
    let export = run_shiori(
        &runtime,
        &[
            "export",
            "create",
            "--items",
            &json!([{ "asset_id": asset_id, "version_id": version_id }]).to_string(),
            "--target-dir",
            target.path().to_str().unwrap(),
            "--spec",
            r#"{"mode":"timed_frames"}"#,
        ],
    );
    assert!(!export.status.success());
    let stderr = String::from_utf8_lossy(&export.stderr);
    assert!(stderr.contains("invalid_request"), "stderr: {stderr}");
    assert!(stderr.contains("spec.timed"), "stderr: {stderr}");

    // Timed similarity-reference validation errors.
    let similar = run_shiori(
        &runtime,
        &[
            "find-similar",
            "--reference",
            &json!({ "asset_id": asset_id, "track_id": "v0" }).to_string(),
            "--json",
        ],
    );
    assert!(!similar.status.success());
    let stderr = String::from_utf8_lossy(&similar.stderr);
    assert!(stderr.contains("track_not_found"), "stderr: {stderr}");
    let similar_candidate = run_shiori(
        &runtime,
        &[
            "find-similar",
            "--reference",
            &json!({ "candidate_set_id": "set", "index": 0, "track_id": "v0" }).to_string(),
            "--json",
        ],
    );
    assert!(!similar_candidate.status.success());
    let stderr = String::from_utf8_lossy(&similar_candidate.stderr);
    assert!(stderr.contains("invalid_reference"), "stderr: {stderr}");

    // Transcription provider/policy/batch DTOs and unsupported switch errors.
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
            "http://127.0.0.1:9",
            "--model",
            "stub-model",
            "--version",
            "1",
            "--capabilities",
            "transcription",
            "--cost-cents-per-call",
            "0",
            "--json",
        ],
    );
    assert_eq!(
        provider["provider"]["capabilities"],
        json!(["transcription"])
    );
    let policy = run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "get",
            "--task-kind",
            "transcription",
            "--json",
        ],
    );
    assert_eq!(policy["task_kind"], json!("transcription"));
    assert_eq!(policy["enabled"], json!(false));
    let set_policy = run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "set",
            "--task-kind",
            "transcription",
            "--enabled",
            "--trigger",
            "manual",
            "--provider-id",
            "stub",
            "--outbound-authorized",
            "--json",
        ],
    );
    assert_eq!(set_policy["enabled"], json!(true));
    let preview = run_json(
        &runtime,
        &[
            "analysis",
            "preview",
            "--task-kind",
            "transcription",
            "--asset-id",
            &asset_id,
            "--json",
        ],
    );
    assert_eq!(preview["task_kind"], json!("transcription"));
    let coverage = run_json(
        &runtime,
        &["analysis", "coverage", "--asset-id", &asset_id, "--json"],
    );
    assert!(
        coverage["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["task_kind"] == json!("transcription")),
        "{coverage}"
    );
    let usage = run_json(&runtime, &["analysis", "usage", "--json"]);
    assert!(usage["day"].is_string());

    let switch_preview = run_shiori(
        &runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            r#"[{"task_kind":"transcription","provider_id":"stub"}]"#,
        ],
    );
    assert!(!switch_preview.status.success());
    let stderr = String::from_utf8_lossy(&switch_preview.stderr);
    assert!(
        stderr.contains("transcription does not use an index head"),
        "stderr: {stderr}"
    );
    let switch_activate = run_shiori(
        &runtime,
        &[
            "analysis",
            "switch",
            "activate",
            "--task-kind",
            "transcription",
            "--provider-id",
            "stub",
        ],
    );
    assert!(!switch_activate.status.success());
    let stderr = String::from_utf8_lossy(&switch_activate.stderr);
    assert!(
        stderr.contains("transcription does not use an index head"),
        "stderr: {stderr}"
    );

    stop_core(&runtime);
}

#[test]
fn cli_timed_media_end_to_end_preview_export_save_as_audition_transcription() {
    if !require_ffmpeg_or_skip("phase5_2 CLI timed media test") {
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(&samples).expect("samples");
    let manifest_path = write_clip_manifest(&samples, true);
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
    assert_eq!(started["started"], json!(true));
    let (asset_id, version_id) = import_clip(&runtime, &samples, &manifest_path);

    // Media index job finishes all stages and is observable through inspect/units.
    let job = run_json(
        &runtime,
        &[
            "media",
            "index",
            "submit",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(job["status"], json!("succeeded"), "{job}");
    let result = &job["result"]["media_index"];
    assert_eq!(result["status"], json!("done"), "{result}");
    assert_eq!(result["tool_missing"], json!(false));
    assert!(
        result["stages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|stage| stage["stage"] == json!("frames") && stage["status"] == json!("done")),
        "{result}"
    );
    let job_text = run_text(
        &runtime,
        &["job", "get", "--job-id", job["job_id"].as_str().unwrap()],
    );
    assert!(job_text.contains("Result: media_index"), "{job_text}");
    assert!(job_text.contains("stage["), "{job_text}");

    let inspect = run_json(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--include-units",
            "--json",
        ],
    );
    assert_eq!(inspect["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(inspect["timed_index"]["status"], json!("done"));
    assert_eq!(inspect["units_summary"]["kinds"]["subtitle_cue"], json!(2));
    let inspect_text = run_text(&runtime, &["content", "inspect", "--asset-id", &asset_id]);
    assert!(inspect_text.contains("track_id=v0"), "{inspect_text}");
    assert!(inspect_text.contains("track_id=a0"), "{inspect_text}");
    assert!(inspect_text.contains("Timed index:"), "{inspect_text}");

    let cue_units = run_json(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &asset_id,
            "--kind",
            "subtitle_cue",
            "--json",
        ],
    );
    let cues = cue_units["items"].as_array().unwrap();
    assert_eq!(cues.len(), 2);
    assert!(cues.iter().all(|unit| unit["track_id"] == json!("sub0")));
    assert!(cues.iter().any(|unit| unit["start_ms"] == json!(500)));
    assert!(cues.iter().any(|unit| unit["start_ms"] == json!(2500)));
    let units_text = run_text(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &asset_id,
            "--kind",
            "subtitle_cue",
        ],
    );
    assert!(units_text.contains("track_id=sub0"), "{units_text}");
    assert!(units_text.contains("start_ms=500"), "{units_text}");

    let content_preview = run_json(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &asset_id,
            "--time-ms",
            "700",
            "--json",
        ],
    );
    assert_eq!(content_preview["kind"], json!("timed_timeline"));
    assert!(content_preview["timed"].is_object());
    assert!(
        content_preview["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|block| block["text"]
                .as_str()
                .is_some_and(|text| text.contains("lantern")))
    );
    let content_preview_text = run_text(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &asset_id,
            "--time-ms",
            "700",
        ],
    );
    assert!(
        content_preview_text.contains("preview_via=previews.timed"),
        "{content_preview_text}"
    );
    assert!(
        content_preview_text.contains("lantern in the mist"),
        "{content_preview_text}"
    );

    // Timed preview: [3200, 3700) ms at 24 Hz -> 12 targets.
    let png_path = tmp.path().join("timed-filmstrip.png");
    let timed_preview = run_json(
        &runtime,
        &[
            "preview",
            "timed",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--start-ms",
            "3200",
            "--end-ms",
            "3700",
            "--sample-rate-num",
            "24",
            "--sample-rate-den",
            "1",
            "--playback-fps-num",
            "24",
            "--playback-fps-den",
            "1",
            "--kind",
            "filmstrip",
            "--output",
            png_path.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(
        timed_preview["preview"]["processor"]["id"],
        json!("shiori-timed-preview")
    );
    assert_eq!(timed_preview["preview"]["timed"]["track_id"], json!("v0"));
    assert_eq!(
        timed_preview["preview"]["timed"]["plan"]["target_count"],
        json!(12)
    );
    let preview_frames = timed_preview["preview"]["frames"].as_array().unwrap();
    assert_eq!(preview_frames.len(), 12);
    assert_eq!(preview_frames[0]["frame_key"], json!("s00"));
    assert_eq!(preview_frames[0]["target_time_ms"], json!(3200.0));
    assert!(preview_frames[0]["source_pts_ticks"].is_i64());
    assert!(preview_frames[0]["source_frame_key"].is_string());
    let png = fs::read(&png_path).expect("read timed png");
    assert!(png.starts_with(&[0x89, b'P', b'N', b'G']), "not a PNG");
    assert!(png.len() > 100);

    let contact = run_json(
        &runtime,
        &[
            "preview",
            "timed",
            "--asset-id",
            &asset_id,
            "--start-ms",
            "3200",
            "--end-ms",
            "3700",
            "--sample-rate-num",
            "24",
            "--sample-rate-den",
            "1",
            "--kind",
            "contact_sheet",
            "--columns",
            "4",
            "--json",
        ],
    );
    assert_eq!(contact["preview"]["kind"], json!("contact_sheet"));
    assert_eq!(contact["preview"]["timed"]["columns"], json!(4));
    assert_eq!(contact["preview"]["frames"].as_array().unwrap().len(), 12);
    let timed_preview_text = run_text(
        &runtime,
        &[
            "preview",
            "timed",
            "--asset-id",
            &asset_id,
            "--start-ms",
            "3200",
            "--end-ms",
            "3700",
            "--sample-rate-num",
            "24",
            "--sample-rate-den",
            "1",
        ],
    );
    assert!(
        timed_preview_text.contains("Timed: track_id=v0"),
        "{timed_preview_text}"
    );
    assert!(
        timed_preview_text.contains("target_time_ms="),
        "{timed_preview_text}"
    );
    assert!(
        timed_preview_text.contains("source_frame_key="),
        "{timed_preview_text}"
    );

    // Audition clip to a WAV file, then metadata-only text output without base64.
    let wav_path = tmp.path().join("audition.wav");
    let audition = run_json(
        &runtime,
        &[
            "content",
            "audition",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--start-ms",
            "0",
            "--end-ms",
            "1500",
            "--output",
            wav_path.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(audition["track_id"], json!("a0"));
    assert_eq!(audition["format"], json!("wav"));
    assert_eq!(audition["start_ms"], json!(0));
    assert_eq!(audition["end_ms"], json!(1500));
    let wav = fs::read(&wav_path).expect("read wav");
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(audition["byte_length"], json!(wav.len() as u64));
    assert!(audition["data_base64"].is_string());
    let audition_text = run_text(
        &runtime,
        &[
            "content",
            "audition",
            "--asset-id",
            &asset_id,
            "--start-ms",
            "0",
            "--end-ms",
            "500",
        ],
    );
    assert!(audition_text.contains("cache_key="), "{audition_text}");
    assert!(
        audition_text.contains("Audio bytes omitted"),
        "{audition_text}"
    );
    assert!(!audition_text.contains("UklGR"), "{audition_text}");
    assert!(audition_text.len() < 2048, "unexpectedly large text output");

    // Timed export: 12 PNG frames with manifest and delivery record.
    let export_target = tempfile::tempdir().expect("export target");
    let export_spec = json!({
        "mode": "timed_frames",
        "timed": {
            "start_ms": 3200,
            "end_ms": 3700,
            "sample_rate_hz": { "num": 24, "den": 1 }
        }
    });
    let export_items = json!([{ "asset_id": asset_id, "version_id": version_id }]);
    let export_job = run_json(
        &runtime,
        &[
            "export",
            "create",
            "--items",
            &export_items.to_string(),
            "--target-dir",
            export_target.path().to_str().unwrap(),
            "--spec",
            &export_spec.to_string(),
            "--wait",
            "--json",
        ],
    );
    assert_eq!(export_job["status"], json!("succeeded"), "{export_job}");
    let export_result = &export_job["result"]["export_assets"];
    assert_eq!(export_result["success_count"], json!(1));
    assert_eq!(export_result["items"][0]["output_count"], json!(12));
    let target_path = PathBuf::from(export_result["target_path"].as_str().unwrap());
    for index in 0..12 {
        let frame_path = target_path.join(format!("items/0000/timed/frame-{index:04}.png"));
        assert!(
            frame_path.is_file(),
            "missing timed export frame {}",
            frame_path.display()
        );
    }
    assert!(target_path.join("manifest.json").is_file());
    let export_text = run_text(
        &runtime,
        &[
            "export",
            "create",
            "--items",
            &export_items.to_string(),
            "--target-dir",
            export_target.path().to_str().unwrap(),
            "--spec",
            &export_spec.to_string(),
            "--wait",
        ],
    );
    assert!(
        export_text.contains("Result: export_assets"),
        "{export_text}"
    );

    // Save-as timed scope: 24fps 500 ms and 12fps 1000 ms deliveries.
    let selection_24 = json!({
        "scope": "timed",
        "timed": {
            "start_ms": 3200,
            "end_ms": 3700,
            "sample_rate_hz": { "num": 24, "den": 1 }
        },
        "timing": { "fps": 24, "loop": true }
    });
    let save_24 = run_json(
        &runtime,
        &[
            "asset",
            "save-as",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--selection",
            &selection_24.to_string(),
            "--placement",
            "/saved-24",
            "--metadata",
            r#"{"title":"Spark 24"}"#,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(save_24["status"], json!("succeeded"), "{save_24}");
    let result_24 = &save_24["result"]["save_as"];
    assert_eq!(result_24["asset_class"], json!("frame_sequence"));
    assert_eq!(result_24["source_asset_id"], json!(asset_id));
    assert_eq!(result_24["source_version_id"], json!(version_id));
    assert_eq!(result_24["frame_count"], json!(12));
    assert_eq!(result_24["file_count"], json!(12));
    let saved_24_id = result_24["asset_id"].as_str().unwrap().to_string();
    let saved_24 = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &saved_24_id, "--json"],
    );
    let asset_24 = &saved_24["items"][0]["asset"];
    assert_eq!(asset_24["metadata"]["fields"]["title"], json!("Spark 24"));
    assert!(
        asset_24["metadata"]["fields"]["relations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|relation| relation["kind"] == json!("derived_from")
                && relation["asset_id"] == json!(asset_id)),
        "{asset_24}"
    );
    assert_eq!(
        asset_24["version"]["file_refs"].as_array().unwrap().len(),
        12
    );
    assert_eq!(asset_24["version"]["frame_map"]["mode"], json!("files"));
    assert_eq!(
        asset_24["version"]["frame_map"]["frames"]
            .as_array()
            .unwrap()
            .len(),
        12
    );
    assert_eq!(asset_24["version"]["sequences"][0]["fps"], json!(24.0));
    assert_eq!(asset_24["version"]["sequences"][0]["loop"], json!(true));
    assert_eq!(
        asset_24["version"]["frame_structure_summary"]["playback_frame_count"],
        json!(12)
    );
    assert_eq!(
        asset_24["version"]["frame_structure_summary"]["total_duration_ms"],
        json!(500.0)
    );
    assert_eq!(
        asset_24["derivation"]["processor"]["id"],
        json!("shiori-save-as-timed")
    );
    assert_eq!(asset_24["derivation"]["selection"]["scope"], json!("timed"));

    let selection_12 = json!({
        "scope": "timed",
        "timed": {
            "start_ms": 3200,
            "end_ms": 3700,
            "sample_rate_hz": { "num": 24, "den": 1 }
        },
        "timing": { "fps": 12, "loop": true }
    });
    let save_12 = run_json(
        &runtime,
        &[
            "asset",
            "save-as",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--selection",
            &selection_12.to_string(),
            "--placement",
            "/saved-12",
            "--wait",
            "--json",
        ],
    );
    assert_eq!(save_12["status"], json!("succeeded"), "{save_12}");
    let saved_12_id = save_12["result"]["save_as"]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let saved_12 = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &saved_12_id, "--json"],
    );
    let asset_12 = &saved_12["items"][0]["asset"];
    assert_eq!(asset_12["version"]["sequences"][0]["fps"], json!(12.0));
    assert_eq!(
        asset_12["version"]["frame_structure_summary"]["total_duration_ms"],
        json!(1000.0)
    );

    // Sidecar subtitle search exposes timed matches and locatable time fields.
    let search = run_json(&runtime, &["search", "lantern", "--json"]);
    let card = search["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["version_id"] == json!(version_id))
        .expect("video card");
    assert_eq!(card["timed_match"]["hit_basis"], json!("subtitle"));
    assert_eq!(card["timed_match"]["track_id"], json!("sub0"));
    assert!(card["timed_matches"].as_array().unwrap().len() >= 2);
    assert!(
        card["content_locations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|location| location["track_id"] == json!("sub0") && location["start_ms"].is_u64()),
        "{card}"
    );
    let search_text = run_text(&runtime, &["search", "lantern"]);
    assert!(search_text.contains("timed_match:"), "{search_text}");
    assert!(search_text.contains("track_id=sub0"), "{search_text}");

    // Transcription provider stub, policy, batch, units, search and coverage.
    let stub = TranscriptionStub::start();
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
            "stub-model",
            "--version",
            "1",
            "--capabilities",
            "transcription",
            "--cost-cents-per-call",
            "0",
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
            "transcription",
            "--enabled",
            "--trigger",
            "manual",
            "--provider-id",
            "stub",
            "--outbound-authorized",
            "--json",
        ],
    );
    let preview = run_json(
        &runtime,
        &[
            "analysis",
            "preview",
            "--task-kind",
            "transcription",
            "--asset-id",
            &asset_id,
            "--json",
        ],
    );
    assert_eq!(preview["task_kind"], json!("transcription"));
    assert_eq!(preview["eligible_assets"], json!(1));
    assert_eq!(preview["pending_units"], json!(1));
    assert_eq!(preview["estimated_calls"], json!(1));
    let transcription_job = run_json(
        &runtime,
        &[
            "analysis",
            "submit",
            "--task-kind",
            "transcription",
            "--asset-id",
            &asset_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(
        transcription_job["status"],
        json!("succeeded"),
        "{transcription_job}"
    );
    assert_eq!(
        transcription_job["result"]["analysis_batch"]["task_kind"],
        json!("transcription")
    );
    assert_eq!(
        transcription_job["result"]["analysis_batch"]["counts"]["succeeded"],
        json!(1)
    );
    assert_eq!(stub.call_count(), 1);
    let transcript_units = run_json(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &asset_id,
            "--kind",
            "transcript_segment",
            "--json",
        ],
    );
    let transcript_items = transcript_units["items"].as_array().unwrap();
    assert!(!transcript_items.is_empty(), "{transcript_units}");
    assert!(
        transcript_items
            .iter()
            .all(|unit| unit["track_id"] == json!("a0") && unit["text_preview"].is_string()),
        "{transcript_units}"
    );
    let transcript_search = run_json(&runtime, &["search", "orchid", "--json"]);
    let card = transcript_search["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["version_id"] == json!(version_id))
        .expect("transcript card");
    assert_eq!(card["timed_match"]["hit_basis"], json!("transcript"));
    assert_eq!(card["timed_match"]["track_id"], json!("a0"));
    let transcript_text = run_text(&runtime, &["search", "orchid"]);
    assert!(
        transcript_text.contains("hit_basis=transcript"),
        "{transcript_text}"
    );
    let coverage = run_json(
        &runtime,
        &["analysis", "coverage", "--asset-id", &asset_id, "--json"],
    );
    let transcription_coverage = coverage["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task_kind"] == json!("transcription"))
        .expect("transcription coverage");
    assert!(
        transcription_coverage["covered_assets"].as_u64().unwrap() >= 1,
        "{coverage}"
    );
    let usage = run_json(&runtime, &["analysis", "usage", "--json"]);
    assert!(
        usage["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["task_kind"] == json!("transcription")),
        "{usage}"
    );

    stop_core(&runtime);
}
