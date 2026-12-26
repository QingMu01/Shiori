use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiori_api::*;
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

// ---------------------------------------------------------------------------
// Deterministic local HTTP provider stub
// ---------------------------------------------------------------------------

#[derive(Default)]
struct StubConfig {
    calls: Vec<Value>,
    active: usize,
    max_active: usize,
    fail_tasks: Vec<String>,
    fail_limit: usize,
    delay_ms: u64,
    semantic_summary: Option<String>,
    query_barrier: Option<Arc<std::sync::Barrier>>,
    rerank_scores: Option<Value>,
}

struct StubServer {
    endpoint: String,
    config: Arc<Mutex<StubConfig>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StubServer {
    fn start() -> Self {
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
                        std::thread::spawn(move || {
                            handle_stub_connection(stream, &config);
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
        }
    }

    fn calls(&self) -> Vec<Value> {
        self.config.lock().unwrap().calls.clone()
    }

    fn calls_with_task(&self, task: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some(task))
            .count()
    }

    fn set_fail_tasks(&self, tasks: &[&str], limit: usize) {
        let mut state = self.config.lock().unwrap();
        state.fail_tasks = tasks.iter().map(|task| (*task).to_string()).collect();
        state.fail_limit = limit;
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

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

fn semantic_vector_from_text(text: &str) -> Vec<f32> {
    let lower = text.to_lowercase();
    let mut vector = vec![0.0f32; 8];
    if contains_any(&lower, &["灰白", "gray", "grey", "white", "银白", "灰"]) {
        vector[0] += 1.5;
    }
    if contains_any(&lower, &["红", "red", "橙", "orange", "黄", "yellow", "赤"]) {
        vector[1] += 1.5;
    }
    if contains_any(&lower, &["蓝", "blue", "绿", "green", "cyan", "青"]) {
        vector[2] += 1.5;
    }
    if contains_any(&lower, &["黑", "black", "紫", "purple", "暗"]) {
        vector[3] += 1.5;
    }
    if contains_any(&lower, &["向上", "upward", "rising", "up"]) {
        vector[4] += 1.5;
    }
    if contains_any(&lower, &["向下", "downward", "falling", "down", "下坠"]) {
        vector[5] += 1.5;
    }
    if contains_any(&lower, &["角色脚下", "脚下", "underfoot", "feet", "ground"]) {
        vector[5] += 0.8;
    }
    if contains_any(
        &lower,
        &["爆发", "burst", "特效", "effect", "受击", "impact"],
    ) {
        vector[6] += 0.4;
    }
    if contains_any(&lower, &["峰值", "peak", "max"]) {
        vector[6] += 1.2;
    }
    if contains_any(&lower, &["消散", "fade", "dissipate", "disappear"]) {
        vector[7] += 1.2;
    }
    if contains_any(&lower, &["起始", "开始", "start", "initial"]) {
        vector[5] += 0.5;
    }
    vector
}

fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).ok()?;
    let raw = &buffer[..info.buffer_size()];
    let pixels = (info.width as usize) * (info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            if raw.len() < pixels * 4 {
                return None;
            }
            raw[..pixels * 4].to_vec()
        }
        png::ColorType::Rgb => {
            if raw.len() < pixels * 3 {
                return None;
            }
            let mut out = Vec::with_capacity(pixels * 4);
            for pixel in raw[..pixels * 3].as_chunks::<3>().0 {
                out.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            out
        }
        _ => return None,
    };
    Some((info.width, info.height, rgba))
}

fn visual_vector_from_png(bytes: &[u8]) -> Vec<f32> {
    let Some((width, height, rgba)) = decode_png_rgba(bytes) else {
        return vec![0.0f32; 8];
    };
    let total = (width as usize * height as usize).max(1) as f64;
    let mut visible = 0usize;
    let mut gray_white = 0usize;
    let mut warm = 0usize;
    let mut cool = 0usize;
    let mut dark = 0usize;
    let mut y_sum = 0.0f64;
    for y in 0..height as usize {
        for x in 0..width as usize {
            let index = (y * width as usize + x) * 4;
            let (r, g, b, a) = (
                rgba[index],
                rgba[index + 1],
                rgba[index + 2],
                rgba[index + 3],
            );
            if a == 0 {
                continue;
            }
            visible += 1;
            y_sum += (y as f64) / height as f64;
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let sat = max.saturating_sub(min);
            if sat < 32 {
                if max >= 96 {
                    gray_white += 1;
                } else {
                    dark += 1;
                }
            } else if r >= g && r >= b {
                warm += 1;
            } else {
                cool += 1;
            }
        }
    }
    let visible_f = visible.max(1) as f64;
    let centroid_y = if visible > 0 { y_sum / visible_f } else { 0.5 };
    let coverage = visible as f64 / total;
    vec![
        (gray_white as f64 / visible_f) * 2.0,
        (warm as f64 / visible_f) * 2.0,
        (cool as f64 / visible_f) * 2.0,
        (dark as f64 / visible_f) * 2.0,
        1.5 * (1.0 - centroid_y),
        1.5 * centroid_y,
        coverage,
        1.0 - coverage,
    ]
    .into_iter()
    .map(|value| value as f32)
    .collect()
}

fn validate_stub_request(task_kind: &str, request: &Value) -> Result<(), String> {
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "missing model".to_string())?;
    let version = request
        .get("version")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "missing version".to_string())?;
    let _ = (model, version);
    let unit = request
        .get("unit")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing unit object".to_string())?;
    let input = request
        .get("input")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing input object".to_string())?;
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
            if unit.get("unit_kind").and_then(Value::as_str) != Some("asset") {
                return Err("text_embedding unit_kind must be asset".to_string());
            }
            if unit
                .get("asset_id")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
                || unit
                    .get("version_id")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
            {
                return Err("text_embedding unit missing asset/version".to_string());
            }
            if !input.get("text").is_some_and(Value::is_string) {
                return Err("text_embedding input.text required".to_string());
            }
            if !input.get("fields").is_some_and(Value::is_object)
                || !input.get("aliases").is_some_and(Value::is_array)
                || !input.get("semantic_tags").is_some_and(Value::is_array)
            {
                return Err(
                    "text_embedding input fields/aliases/semantic_tags required".to_string()
                );
            }
        }
        "visual_embedding" => {
            if unit.get("unit_kind").and_then(Value::as_str) != Some("frame") {
                return Err("visual_embedding unit_kind must be frame".to_string());
            }
            let frame_key = unit
                .get("frame_key")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "visual_embedding unit.frame_key required".to_string())?;
            if input.get("frame_key").and_then(Value::as_str) != Some(frame_key) {
                return Err("visual_embedding input.frame_key mismatch".to_string());
            }
            if input
                .get("image_base64")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                return Err("visual_embedding input.image_base64 required".to_string());
            }
            if input.get("mime").and_then(Value::as_str) != Some("image/png") {
                return Err("visual_embedding input.mime must be image/png".to_string());
            }
            if input
                .get("width")
                .and_then(Value::as_u64)
                .is_none_or(|value| value == 0)
                || input
                    .get("height")
                    .and_then(Value::as_u64)
                    .is_none_or(|value| value == 0)
            {
                return Err("visual_embedding input dimensions required".to_string());
            }
            if !input.get("frame").is_some_and(Value::is_object) {
                return Err("visual_embedding input.frame required".to_string());
            }
        }
        "multimodal_rerank" => {
            let frames = request["input"]["frames"]
                .as_array()
                .ok_or("missing rerank frames")?;
            if !(2..=5).contains(&frames.len())
                || unit["modality"] != "multimodal"
                || input["modality"] != "multimodal"
                || !input["text"].is_string()
            {
                return Err("invalid rerank input".into());
            }
            for frame in frames {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(frame["image_base64"].as_str().ok_or("missing image")?)
                    .map_err(|_| "base64")?;
                if decode_png_rgba(&bytes).is_none()
                    || !frame["frame_key"].is_string()
                    || !frame["version_id"].is_string()
                    || !frame["input_digest"].is_string()
                {
                    return Err("invalid rerank frame".into());
                }
            }
        }
        "query_embedding" => {
            if unit.get("unit_kind").and_then(Value::as_str) != Some("query") {
                return Err("query_embedding unit_kind must be query".to_string());
            }
            if unit.contains_key("asset_id")
                || unit.contains_key("version_id")
                || unit.contains_key("frame_key")
            {
                return Err("query_embedding unit must omit asset/version/frame".to_string());
            }
            let unit_modality = unit
                .get("modality")
                .and_then(Value::as_str)
                .filter(|value| matches!(*value, "text" | "visual"))
                .ok_or_else(|| "query_embedding unit.modality required".to_string())?;
            if input.get("modality").and_then(Value::as_str) != Some(unit_modality) {
                return Err("query_embedding modality mismatch".to_string());
            }
            if input
                .get("text")
                .and_then(Value::as_str)
                .is_none_or(|text| text.trim().is_empty())
            {
                return Err("query_embedding input.text required".to_string());
            }
        }
        "semantic_analysis" => {
            if input
                .get("image_base64")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                return Err("semantic_analysis input.image_base64 required".to_string());
            }
            if !input.get("frame_manifest").is_some_and(Value::is_array) {
                return Err("semantic_analysis input.frame_manifest required".to_string());
            }
        }
        _ => return Err("unknown task".to_string()),
    }
    Ok(())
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
    let (fail_now, delay_ms, semantic_summary) = {
        let mut state = config.lock().unwrap();
        state.calls.push(request.clone());
        state.active += 1;
        state.max_active = state.max_active.max(state.active);
        let matches = state.fail_tasks.contains(&task_kind);
        let fail_now = matches && state.fail_limit > 0;
        if fail_now && state.fail_limit != usize::MAX {
            state.fail_limit -= 1;
        }
        (fail_now, state.delay_ms, state.semantic_summary.clone())
    };
    if delay_ms > 0 {
        std::thread::sleep(Duration::from_millis(delay_ms));
    }
    {
        let mut state = config.lock().unwrap();
        state.active = state.active.saturating_sub(1);
    }
    if task_kind == "query_embedding" {
        let pending = config.lock().unwrap().query_barrier.take();
        if let Some(barrier) = pending {
            barrier.wait();
        }
    }
    let validation = validate_stub_request(&task_kind, &request);
    let (status, response) = if fail_now {
        (500, json!({ "error": "stub failure" }))
    } else if let Err(reason) = validation {
        (400, json!({ "error": reason }))
    } else {
        match task_kind.as_str() {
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
                let start = keys.first().cloned().unwrap_or_else(|| "f00".to_string());
                let peak = keys
                    .get(keys.len() / 2)
                    .cloned()
                    .unwrap_or_else(|| start.clone());
                let fade = keys.last().cloned().unwrap_or_else(|| peak.clone());
                let summary = semantic_summary
                    .unwrap_or_else(|| "适合角色脚下的灰白色向上爆发特效".to_string());
                (
                    200,
                    json!({
                        "summary": summary,
                        "description": "灰白能量从下向上展开，适合角色脚下受击反馈。",
                        "tags": ["向上爆发", "灰白", "爆发"],
                        "applicable_scenes": ["角色脚下", "受击反馈"],
                        "stage_hints": {
                            "start_frame": start,
                            "peak_frame": peak,
                            "fade_frame": fade,
                        },
                        "confidence": 0.91,
                        "frames_seen": keys,
                    }),
                )
            }
            "text_embedding" => {
                let text = request["input"]["text"].as_str().unwrap_or("");
                let embedding: Vec<Value> = semantic_vector_from_text(text)
                    .into_iter()
                    .map(|value| json!((value * 1000.0).round() / 1000.0))
                    .collect();
                (200, json!({ "embedding": embedding }))
            }
            "visual_embedding" => {
                let image = request["input"]["image_base64"]
                    .as_str()
                    .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
                    .unwrap_or_default();
                let embedding: Vec<Value> = visual_vector_from_png(&image)
                    .into_iter()
                    .map(|value| json!((value * 1000.0).round() / 1000.0))
                    .collect();
                (200, json!({ "embedding": embedding }))
            }
            "multimodal_rerank" => {
                let scores = config
                    .lock()
                    .unwrap()
                    .rerank_scores
                    .clone()
                    .unwrap_or_else(|| {
                        let text = request["input"]["text"].as_str().unwrap_or_default();
                        let query = semantic_vector_from_text(text);
                        let mut scores = Vec::new();
                        for item in request["input"]["frames"].as_array().expect("frames") {
                            let bytes = base64::engine::general_purpose::STANDARD
                                .decode(item["image_base64"].as_str().unwrap())
                                .unwrap();
                            let frame = visual_vector_from_png(&bytes);
                            let dot: f32 = query.iter().zip(&frame).map(|(x, y)| x * y).sum();
                            let norm = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
                            scores.push(
                                (dot / (norm(&frame) * norm(&query)).max(0.001)).clamp(0.0, 1.0),
                            );
                        }
                        json!(scores)
                    });
                (200, json!({"scores": scores}))
            }
            "query_embedding" => {
                let text = request["input"]["text"].as_str().unwrap_or("");
                let embedding: Vec<Value> = semantic_vector_from_text(text)
                    .into_iter()
                    .map(|value| json!((value * 1000.0).round() / 1000.0))
                    .collect();
                (200, json!({ "embedding": embedding }))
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

// ---------------------------------------------------------------------------
// Workspace, corpus and API helpers
// ---------------------------------------------------------------------------

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    root: PathBuf,
}

fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let root = tmp.path().join("samples");
    fs::create_dir_all(&root).expect("samples root");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        root,
    }
}

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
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
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_until<T>(label: &str, mut predicate: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = predicate() {
            return value;
        }
        assert!(Instant::now() < deadline, "timeout waiting for {label}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn db_conn(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog db");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

fn outbox_drained(library: &Path) -> bool {
    db_conn(library)
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM outbox WHERE acknowledged_at IS NULL)",
            [],
            |row| row.get(0),
        )
        .expect("outbox state")
}

fn db_count(library: &Path, table: &str) -> i64 {
    let db = db_conn(library);
    db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap_or_else(|error| panic!("count {table}: {error}"))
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

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set provider");
}

fn set_policy(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    enabled: bool,
    outbound_authorized: bool,
    provider_id: Option<&str>,
) {
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind,
                enabled,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: provider_id.map(str::to_string),
                outbound_authorized,
            },
            None,
        )
        .expect("set policy");
}

fn set_settings(admin: &mut ApiClient, budget: u64, max_concurrency: u32) {
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(budget),
                max_concurrency: Some(max_concurrency),
            },
            None,
        )
        .expect("set settings");
}

fn run_analysis_batch(admin: &mut ApiClient, task_kind: TaskKind, asset_ids: &[String]) -> JobView {
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind,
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

fn import_asset_specs(
    admin: &mut ApiClient,
    root: &Path,
    specs: &[CorpusAsset],
) -> HashMap<String, ImportedAsset> {
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("corpus".to_string()),
            },
            None,
        )
        .expect("add root")
        .root
        .root_id;
    let manifest = ImportManifest {
        items: specs
            .iter()
            .map(|spec| ImportManifestItem {
                source: spec.relative_path.clone(),
                files: None,
                metadata: Some(spec.metadata.clone()),
                frame_structure: Some(spec.frame_structure.clone()),
                placement: None,
            })
            .collect(),
    };
    let plan = admin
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
    assert_eq!(plan.failure_count, 0, "plan failed: {:?}", plan.items);
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.trim().to_string(),
            },
            None,
        )
        .expect("commit import")
        .job_id;
    let job = wait_job(admin, &job_id);
    let JobResult::ImportCommit(result) = job.result.expect("import result") else {
        panic!("expected import_commit job");
    };
    let mut map = HashMap::new();
    for (spec, item) in specs.iter().zip(result.items.iter()) {
        assert!(item.ok, "import item failed: {:?}", item.error);
        map.insert(
            spec.key.to_string(),
            ImportedAsset {
                asset_id: item.asset_id.clone().expect("asset id"),
                version_id: item.version_id.clone().expect("version id"),
                metadata: spec.metadata.clone(),
            },
        );
    }
    map
}

#[derive(Clone, Debug)]
struct ImportedAsset {
    asset_id: String,
    version_id: String,
    metadata: MetadataFields,
}

#[derive(Clone)]
struct CorpusAsset {
    key: &'static str,
    summary: &'static str,
    relative_path: String,
    metadata: MetadataFields,
    frame_structure: FrameStructureSpec,
}

fn eval_sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn decode_eval_png_rgba(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(bytes);
    let mut reader = decoder.read_info().expect("eval png header");
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).expect("eval png frame");
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    (
        info.width,
        info.height,
        buffer[..info.buffer_size()].to_vec(),
    )
}

fn crop_eval_rgba(rgba: &[u8], width: u32, rect: Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity((rect.width * rect.height * 4) as usize);
    for row in 0..rect.height {
        let start = (((rect.y + row) as usize) * (width as usize) + rect.x as usize) * 4;
        let len = rect.width as usize * 4;
        out.extend_from_slice(&rgba[start..start + len]);
    }
    out
}

fn corpus_summary(key: &str) -> &'static str {
    match key {
        "n_gray_up_bottom" => {
            "gray-white upward burst anchored at bottom; 7 frames, 12fps, once, transparent"
        }
        "n_red_up" => "red upward burst; color distractor",
        "n_blue_up" => "blue upward burst; color distractor",
        "n_gray_down" => "gray-white downward burst; direction distractor",
        "n_gray_up_top" => "gray-white upward burst anchored at top; position distractor",
        "n_gray_up_8f_loop" => "gray-white upward burst 8 frames looping; timing distractor",
        "n_gray_up_24fps" => "gray-white upward burst 24fps; timing distractor",
        "n_opaque_static" => "opaque gray-white static image; opacity/timing distractor",
        "named_upward" => "向上爆发 named gray-white upward burst",
        "named_en" => "Upward Burst named gray-white upward burst",
        "named_red" => "赤红下坠 named red downward burst",
        "named_series" => "星火系列 named blue asset",
        other => panic!("missing corpus summary for {other}"),
    }
}

fn empty_metadata() -> MetadataFields {
    MetadataFields::default()
}

fn named_metadata(title: &str, summary: &str, description: &str, tags: &[&str]) -> MetadataFields {
    MetadataFields {
        title: Some(title.to_string()),
        summary: Some(summary.to_string()),
        description: Some(description.to_string()),
        tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        ..MetadataFields::default()
    }
}

fn sequence_structure(count: u32, fps: f64, loop_play: bool, single: bool) -> FrameStructureSpec {
    if single {
        return FrameStructureSpec {
            mode: FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            frames: None,
            sequences: None,
        };
    }
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: count,
            rows: 1,
            origin: [0, 0],
            cell: [64, 64],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: (0..count).map(|index| format!("f{index:02}")).collect(),
            fps: Some(fps),
            frame_durations_ms: None,
            loop_play,
            pivot: None,
        }]),
    }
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

fn write_sequence_png(
    root: &Path,
    relative: &str,
    count: u32,
    color: [u8; 3],
    direction: i32,
    top_position: bool,
    opaque_static: bool,
) -> (u32, u32) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    if opaque_static {
        let width = 64u32;
        let height = 64u32;
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let index = ((y * width + x) * 4) as usize;
                let shade = 180u8 + ((x * 3 + y * 5) % 60) as u8;
                rgba[index] = shade;
                rgba[index + 1] = shade;
                rgba[index + 2] = shade;
                rgba[index + 3] = 255;
            }
        }
        fs::write(&path, encode_png(width, height, &rgba)).expect("write png");
        return (width, height);
    }
    let cell = 64u32;
    let width = cell * count;
    let height = cell;
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let start_y = if top_position {
        18.0
    } else if direction >= 0 {
        52.0
    } else {
        12.0
    };
    let end_y = if top_position {
        8.0
    } else if direction >= 0 {
        12.0
    } else {
        52.0
    };
    for frame in 0..count {
        let progress = if count > 1 {
            frame as f32 / (count - 1) as f32
        } else {
            0.0
        };
        let center_y = start_y + (end_y - start_y) * progress;
        let half = frame.min(count - 1 - frame);
        let radius = (4 + half * 2) as f32;
        let center_x = (cell / 2) as f32;
        let frame_x = frame * cell;
        for y in 0..height {
            for x in 0..cell {
                let dx = x as f32 - center_x;
                let dy = y as f32 - center_y;
                if dx * dx + dy * dy <= radius * radius {
                    let index = ((y * width + frame_x + x) * 4) as usize;
                    let highlight = ((dx + dy).abs() as u8) / 8;
                    rgba[index] = color[0].saturating_sub(highlight / 2);
                    rgba[index + 1] = color[1].saturating_sub(highlight / 2);
                    rgba[index + 2] = color[2].saturating_sub(highlight / 2);
                    rgba[index + 3] = 255;
                }
            }
        }
    }
    fs::write(&path, encode_png(width, height, &rgba)).expect("write png");
    (width, height)
}

#[allow(clippy::type_complexity)]
fn corpus_specs(root: &Path) -> Vec<CorpusAsset> {
    // Neutral assets: empty authoritative metadata; distractors differ in
    // color, direction, position, timing/loop and opacity.
    let definitions: &[(
        &'static str,
        &str,
        [u8; 3],
        i32,
        bool,
        u32,
        f64,
        bool,
        bool,
        bool,
    )] = &[
        (
            "n_gray_up_bottom",
            "neutral/n01.png",
            [235, 235, 235],
            1,
            false,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_red_up",
            "neutral/n02.png",
            [220, 48, 48],
            1,
            false,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_blue_up",
            "neutral/n03.png",
            [48, 96, 220],
            1,
            false,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_gray_down",
            "neutral/n04.png",
            [235, 235, 235],
            -1,
            false,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_gray_up_top",
            "neutral/n05.png",
            [235, 235, 235],
            1,
            true,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_gray_up_8f_loop",
            "neutral/n06.png",
            [235, 235, 235],
            1,
            false,
            8,
            12.0,
            true,
            false,
            false,
        ),
        (
            "n_gray_up_24fps",
            "neutral/n07.png",
            [235, 235, 235],
            1,
            false,
            7,
            24.0,
            false,
            false,
            false,
        ),
        (
            "n_opaque_static",
            "neutral/n08.png",
            [200, 200, 200],
            1,
            false,
            1,
            12.0,
            false,
            true,
            true,
        ),
    ];
    let mut specs = Vec::new();
    for (key, path, color, direction, top, count, fps, loop_play, opaque, single) in definitions {
        write_sequence_png(root, path, *count, *color, *direction, *top, *opaque);
        specs.push(CorpusAsset {
            key,
            summary: corpus_summary(key),
            relative_path: (*path).to_string(),
            metadata: empty_metadata(),
            frame_structure: sequence_structure(*count, *fps, *loop_play, *single),
        });
    }
    let named: &[(
        &'static str,
        &str,
        MetadataFields,
        [u8; 3],
        i32,
        u32,
        f64,
        bool,
    )] = &[
        (
            "named_upward",
            "named/upward_burst.png",
            named_metadata(
                "向上爆发",
                "灰白能量向上爆发特效，适合角色脚下",
                "向上爆发系列，灰白能量向上展开。",
                &["向上爆发", "灰白", "爆发"],
            ),
            [235, 235, 235],
            1,
            7,
            12.0,
            false,
        ),
        (
            "named_en",
            "named/upward_burst_en.png",
            named_metadata(
                "Upward Burst",
                "Gray white upward burst effect",
                "Upward burst effect for under character feet",
                &["向上爆发", "灰白", "爆发"],
            ),
            [235, 235, 235],
            1,
            4,
            12.0,
            false,
        ),
        (
            "named_red",
            "named/crimson_fall.png",
            named_metadata(
                "赤红下坠",
                "红色向下坠落爆发",
                "赤红下坠受击反馈。",
                &["赤红", "下坠", "受击"],
            ),
            [220, 48, 48],
            -1,
            4,
            12.0,
            true,
        ),
        (
            "named_series",
            "named/starlight.png",
            MetadataFields {
                title: Some("星火".to_string()),
                description: Some("星火系列蓝色特效".to_string()),
                tags: vec!["星火".to_string(), "蓝色".to_string()],
                ..MetadataFields::default()
            },
            [48, 96, 220],
            1,
            4,
            12.0,
            false,
        ),
    ];
    for (key, path, metadata, color, direction, count, fps, loop_play) in named {
        write_sequence_png(root, path, *count, *color, *direction, false, false);
        specs.push(CorpusAsset {
            key,
            summary: corpus_summary(key),
            relative_path: (*path).to_string(),
            metadata: metadata.clone(),
            frame_structure: sequence_structure(*count, *fps, *loop_play, false),
        });
    }
    specs
}

fn search_with(
    client: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    limit: Option<u32>,
    cursor: Option<String>,
    result_level: Option<SearchResultLevel>,
) -> Result<SearchResult, ClientError> {
    client.assets_search(&SearchParams {
        query: query.map(str::to_string),
        filters,
        limit,
        cursor,
        preview: None,
        result_level,
    })
}

fn missing_metadata_filter() -> SearchFilters {
    SearchFilters {
        missing_fields: Some(vec![
            "title".to_string(),
            "summary".to_string(),
            "description".to_string(),
            "tags".to_string(),
        ]),
        ..SearchFilters::default()
    }
}

fn wait_derived_features(library: &Path, version_id: &str) -> Value {
    wait_until("derived version stats", || {
        let db = db_conn(library);
        let raw: Option<String> = db
            .query_row(
                "SELECT manifest_json FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'version_stats'
                   AND manifest_json IS NOT NULL",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .ok();
        raw.and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value.get("derived").cloned())
    })
}

#[test]
fn hybrid_derived_features_and_semantic_derived_search() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let specs = corpus_specs(&workspace.root);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);

    let neutral = assets.get("n_gray_up_bottom").unwrap();
    let derived = wait_derived_features(&workspace.library, &neutral.version_id);
    assert!(derived["transparency_ratio"].as_f64().unwrap() > 0.4);
    assert!(derived["transparency_ratio"].as_f64().unwrap() < 1.0);
    assert!(derived["brightness"].as_f64().unwrap() > 0.0);
    let colors: Vec<&str> = derived["dominant_colors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        colors
            .iter()
            .any(|color| matches!(*color, "white" | "gray")),
        "dominant colors: {colors:?}"
    );
    assert!(derived["contour_ratio"].as_f64().unwrap() > 0.0);
    assert_eq!(derived["motion_direction"], "up");
    assert_eq!(derived["representative_frame"], "f03");
    assert_eq!(derived["stage_frames"]["start_frame"], "f00");
    assert_eq!(derived["stage_frames"]["peak_frame"], "f03");
    assert_eq!(derived["stage_frames"]["fade_frame"], "f06");
    let bbox = &derived["subject_bbox"];
    assert!(bbox["width"].as_u64().unwrap() > 0);
    assert!(bbox["height"].as_u64().unwrap() > 0);
    let frames = derived["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 7);
    let f00_visible = frames[0]["visible_pixels"].as_u64().unwrap();
    let f03_visible = frames[3]["visible_pixels"].as_u64().unwrap();
    assert!(f03_visible > f00_visible);

    let opaque = assets.get("n_opaque_static").unwrap();
    let opaque_derived = wait_derived_features(&workspace.library, &opaque.version_id);
    assert_eq!(opaque_derived["transparency_ratio"], json!(0.0));
    assert_eq!(opaque_derived["motion_direction"], "none");
    assert_eq!(opaque_derived["representative_frame"], "f00");

    // Semantic analysis results are searchable derived evidence, never
    // authoritative metadata.
    set_settings(&mut admin, 10_000, 2);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::SemanticAnalysis]);
    set_policy(
        &mut admin,
        TaskKind::SemanticAnalysis,
        true,
        true,
        Some("stub"),
    );
    let before = search_with(
        &mut admin,
        Some("角色脚下"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("baseline semantic query");
    assert!(before.items.is_empty());
    let generation_before = before.index_generation;

    let job = run_analysis_batch(
        &mut admin,
        TaskKind::SemanticAnalysis,
        std::slice::from_ref(&neutral.asset_id),
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = wait_until("semantic searchable", || {
        let result = search_with(
            &mut admin,
            Some("角色脚下"),
            missing_metadata_filter(),
            Some(10),
            None,
            None,
        )
        .expect("semantic search");
        (!result.items.is_empty()).then_some(result)
    });
    assert_eq!(result.items.len(), 1);
    let card = &result.items[0];
    assert_eq!(card.asset_id, neutral.asset_id);
    assert!(card.title.is_none());
    assert!(card.summary.is_none());
    assert!(card.tags.is_empty());
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Semantic
                && reason.field.starts_with("semantic_")),
        "reasons: {:?}",
        card.reasons
    );
    assert!(result.retrieval.coverage.semantic_indexed >= 1);
    assert!(result.index_generation >= generation_before);
    // Search document reconciliation includes the current semantic text.
    wait_until("search doc semantic_json", || {
        let db = db_conn(&workspace.library);
        let raw: Option<String> = db
            .query_row(
                "SELECT semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![neutral.asset_id],
                |row| row.get(0),
            )
            .ok();
        raw.filter(|text| text.contains("角色脚下"))
    });

    // Provider switch makes the old semantic result stale and unsearchable.
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model-v2".to_string(),
                version: "2".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("switch provider");
    let stale = search_with(
        &mut admin,
        Some("角色脚下"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("search after provider switch");
    assert!(
        stale
            .items
            .iter()
            .all(|card| card.asset_id != neutral.asset_id),
        "stale semantic result must not be searchable: {:?}",
        stale.items
    );
    assert_eq!(stale.retrieval.coverage.semantic_indexed, 0);

    // Restore provider identity and verify version changes invalidate results.
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("restore provider");
    let root_id = admin.admin_import_root_list().expect("roots").roots[0]
        .root_id
        .clone();
    let replace_structure = sequence_structure(7, 12.0, false, false);
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: neutral.asset_id.clone(),
                expected_version: neutral.version_id.clone(),
                root_id: Some(root_id),
                source: "neutral/n01.png".to_string(),
                files: None,
                frame_structure: Some(replace_structure),
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace content");
    assert!(replaced.applied);
    let new_version_id = replaced.current_version_id.clone();
    assert_ne!(new_version_id, neutral.version_id);
    let after_replace = search_with(
        &mut admin,
        Some("角色脚下"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("search after replace");
    assert!(
        after_replace
            .items
            .iter()
            .all(|card| card.asset_id != neutral.asset_id || card.version_id == new_version_id),
        "old version must not appear as current: {:?}",
        after_replace.items
    );
    assert!(
        after_replace
            .items
            .iter()
            .all(|card| card.version_id != neutral.version_id),
        "old version id leaked"
    );
    proc.stop();
}

fn wait_vector_coverage(admin: &mut ApiClient, text_min: u64, visual_min: u64) -> SearchResult {
    wait_until("vector coverage", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("coverage search");
        (result.retrieval.coverage.text_vector_indexed >= text_min
            && result.retrieval.coverage.visual_vector_indexed >= visual_min)
            .then_some(result)
    })
}

#[test]
fn hybrid_vectors_rerank_filters_freshness_and_vector_reuse() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let specs = corpus_specs(&workspace.root);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let target = assets.get("n_gray_up_bottom").unwrap().clone();
    let red = assets.get("n_red_up").unwrap().clone();
    let named_upward = assets.get("named_upward").unwrap().clone();
    let neutral_ids: Vec<String> = [
        "n_gray_up_bottom",
        "n_red_up",
        "n_blue_up",
        "n_gray_down",
        "n_gray_up_top",
        "n_gray_up_8f_loop",
        "n_gray_up_24fps",
        "n_opaque_static",
    ]
    .iter()
    .map(|key| assets[*key].asset_id.clone())
    .collect();
    let all_ids: Vec<String> = specs
        .iter()
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();

    // Lexical baseline: neutral assets have no authoritative metadata.
    let baseline = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        missing_metadata_filter(),
        Some(50),
        None,
        None,
    )
    .expect("baseline search");
    assert!(
        baseline.items.is_empty(),
        "lexical baseline on unscored neutral assets should be empty: {:?}",
        baseline.items
    );
    assert!(!baseline.retrieval.notes.is_empty());

    // Configure a deterministic stub provider for both vector spaces.
    set_settings(&mut admin, 100_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let visual_job = run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &neutral_ids);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    let text_job = run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &all_ids);
    assert_eq!(text_job.status, JobStatus::Succeeded, "{text_job:?}");
    let coverage = wait_vector_coverage(&mut admin, 12, 8);
    assert_eq!(coverage.retrieval.coverage.total_active, 12);
    let visual_calls_after_batch = server.calls_with_task("visual_embedding");
    assert!(visual_calls_after_batch > 0);

    // Exploratory Chinese and English queries over neutral assets. Timing
    // variants with identical visuals are acceptable because the query does
    // not constrain frame count or FPS.
    let acceptable_explore = [
        assets["n_gray_up_bottom"].asset_id.clone(),
        assets["n_gray_up_24fps"].asset_id.clone(),
        assets["n_gray_up_8f_loop"].asset_id.clone(),
    ];
    for query in [
        "适合角色脚下的灰白色向上爆发特效",
        "suitable gray-white upward burst effect under character feet",
    ] {
        let result = search_with(
            &mut admin,
            Some(query),
            missing_metadata_filter(),
            Some(50),
            None,
            None,
        )
        .expect("exploratory search");
        assert!(!result.items.is_empty(), "no results for {query}");
        assert!(
            acceptable_explore.contains(&result.items[0].asset_id),
            "top result for {query}: {:?}",
            result
                .items
                .iter()
                .map(|card| (&card.asset_id, &card.reasons))
                .collect::<Vec<_>>()
        );
        for excluded_key in ["n_red_up", "n_blue_up", "n_gray_down", "n_gray_up_top"] {
            assert_ne!(
                result.items[0].asset_id, assets[excluded_key].asset_id,
                "distractor {excluded_key} ranked first for {query}"
            );
        }
        assert!(
            result
                .retrieval
                .modes_used
                .contains(&RetrievalMode::VisualVector)
        );
        assert!(result.retrieval.modes_used.contains(&RetrievalMode::Rerank));
        let card = &result.items[0];
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::VisualVector)
        );
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::Derived)
        );
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::Rerank)
        );
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::Derived
                    && reason.field == "derived.motion_direction")
        );
    }

    // Text-vector route for an English alias query on named assets.
    let text_query = search_with(
        &mut admin,
        Some("upward burst"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("text vector search");
    assert!(
        text_query
            .retrieval
            .modes_used
            .contains(&RetrievalMode::TextVector)
    );
    let named_card = text_query
        .items
        .iter()
        .find(|card| card.asset_id == named_upward.asset_id)
        .expect("named upward result");
    assert!(
        named_card
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::TextVector)
    );

    // Pre-filter exhaustive check: only assets satisfying every hard filter
    // enter any route Top-K.
    let target_filters = SearchFilters {
        transparent: Some(true),
        cell_size: Some(Size {
            width: 64,
            height: 64,
        }),
        playback_frame_count: Some(7),
        fps: Some(12.0),
        loop_play: Some(false),
        ..SearchFilters::default()
    };
    let filtered = search_with(
        &mut admin,
        Some("灰白向上爆发"),
        target_filters.clone(),
        Some(50),
        None,
        None,
    )
    .expect("filtered hybrid search");
    let expected: Vec<String> = [
        "n_gray_up_bottom",
        "n_red_up",
        "n_blue_up",
        "n_gray_down",
        "n_gray_up_top",
        "named_upward",
    ]
    .iter()
    .map(|key| assets[*key].asset_id.clone())
    .collect();
    let mut returned: Vec<String> = filtered
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    returned.sort();
    let mut expected_sorted = expected.clone();
    expected_sorted.sort();
    assert_eq!(
        returned, expected_sorted,
        "filtered route candidates must match exhaustive filter set; notes={:?}",
        filtered.retrieval.notes
    );
    for key in [
        "n_gray_up_8f_loop",
        "n_gray_up_24fps",
        "n_opaque_static",
        "named_en",
        "named_red",
        "named_series",
    ] {
        assert!(
            filtered
                .items
                .iter()
                .all(|card| card.asset_id != assets[key].asset_id),
            "excluded asset {key} leaked into results"
        );
    }

    // Metadata change makes the text vector stale immediately while visual
    // vectors are reused with zero new visual embedding calls.
    let updated = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: target.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        summary: Some("金色魔法能量".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update metadata");
    assert_eq!(updated.items[0].status, UpdateMetadataItemStatus::Updated);
    let after_metadata = admin
        .assets_search(&SearchParams::default())
        .expect("coverage after metadata");
    assert_eq!(after_metadata.retrieval.coverage.visual_vector_indexed, 8);
    assert_eq!(
        after_metadata.retrieval.coverage.text_vector_indexed, 11,
        "metadata change should stale the target text vector: {:?}",
        after_metadata.retrieval
    );
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        visual_calls_after_batch,
        "visual vectors must be reused after metadata change"
    );
    let lexical_new = search_with(
        &mut admin,
        Some("金色魔法"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("new metadata search");
    assert!(
        lexical_new
            .items
            .iter()
            .any(|card| card.asset_id == target.asset_id)
    );
    let mut text_job = run_analysis_batch(
        &mut admin,
        TaskKind::TextEmbedding,
        std::slice::from_ref(&target.asset_id),
    );
    if text_job.status != JobStatus::Succeeded {
        text_job = run_analysis_batch(
            &mut admin,
            TaskKind::TextEmbedding,
            std::slice::from_ref(&target.asset_id),
        );
    }
    assert_eq!(text_job.status, JobStatus::Succeeded, "{text_job:?}");
    let coverage = wait_vector_coverage(&mut admin, 12, 8);
    assert_eq!(coverage.retrieval.coverage.text_vector_indexed, 12);
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        visual_calls_after_batch
    );

    // Pause derived consumption; trash/restore/replace must still take effect
    // immediately in search.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let trash = admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: red.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    assert_eq!(trash.status, BatchStatus::Succeeded);
    let after_trash = search_with(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("search after trash");
    assert!(
        after_trash
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id),
        "trashed asset leaked: {:?}",
        after_trash.items
    );
    let restore = admin
        .assets_restore(
            &RestoreParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: red.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore");
    assert_eq!(restore.status, BatchStatus::Succeeded);
    let after_restore = search_with(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("search after restore");
    assert!(
        after_restore
            .items
            .iter()
            .any(|card| card.asset_id == red.asset_id),
        "restored asset should be visible immediately even with derived paused"
    );
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        visual_calls_after_batch
    );

    let root_id = admin.admin_import_root_list().expect("roots").roots[0]
        .root_id
        .clone();
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: target.asset_id.clone(),
                expected_version: target.version_id.clone(),
                root_id: Some(root_id),
                source: "neutral/n01.png".to_string(),
                files: None,
                frame_structure: Some(sequence_structure(7, 12.0, false, false)),
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace content while paused");
    assert!(replaced.applied);
    let new_version_id = replaced.current_version_id.clone();
    assert_ne!(new_version_id, target.version_id);
    let after_replace = search_with(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("search after replace");
    assert!(
        after_replace
            .items
            .iter()
            .all(|card| card.version_id != target.version_id),
        "old version leaked while derived paused: {:?}",
        after_replace.items
    );
    assert!(
        after_replace
            .items
            .iter()
            .filter(|card| card.asset_id == target.asset_id)
            .all(|card| card.version_id == new_version_id)
    );
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        visual_calls_after_batch
    );
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    proc.stop();
}

#[test]
fn hybrid_query_embedding_metering_and_fallback() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let target = assets.get("n_gray_up_bottom").unwrap().clone();
    let named = assets.get("named_upward").unwrap().clone();

    set_settings(&mut admin, 100, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let visual_job = run_analysis_batch(
        &mut admin,
        TaskKind::VisualEmbedding,
        std::slice::from_ref(&target.asset_id),
    );
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    let text_job = run_analysis_batch(
        &mut admin,
        TaskKind::TextEmbedding,
        std::slice::from_ref(&named.asset_id),
    );
    assert_eq!(text_job.status, JobStatus::Succeeded, "{text_job:?}");
    wait_vector_coverage(&mut admin, 1, 1);
    assert_eq!(
        server.calls_with_task("query_embedding"),
        0,
        "no query calls before search"
    );

    // Budget exhausted: vector route degrades to lexical with a note.
    set_settings(&mut admin, 8, 2);
    let budget_fallback = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("budget fallback search");
    assert!(
        budget_fallback
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("budget_exhausted")),
        "notes: {:?}",
        budget_fallback.retrieval.notes
    );
    assert!(
        budget_fallback
            .items
            .iter()
            .any(|card| card.asset_id == named.asset_id),
        "lexical results remain available"
    );
    assert_eq!(server.calls_with_task("query_embedding"), 0);

    // Unauthorized outbound: no provider call.
    set_settings(&mut admin, 100, 2);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        false,
        Some("stub"),
    );
    let unauthorized = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("unauthorized fallback");
    assert!(
        unauthorized
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("outbound_not_authorized")),
        "notes: {:?}",
        unauthorized.retrieval.notes
    );
    assert_eq!(server.calls_with_task("query_embedding"), 0);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );

    // Disabled provider: no provider call.
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(false),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("disable provider");
    let disabled = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("disabled fallback");
    assert!(
        disabled
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("provider_disabled")),
        "notes: {:?}",
        disabled.retrieval.notes
    );
    assert_eq!(server.calls_with_task("query_embedding"), 0);
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("enable provider");

    // Successful query embedding: request shape, usage, outbound log, audit.
    let before_usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage before");
    let success = search_with(
        &mut admin,
        Some("适合角色脚下的灰白色向上爆发特效"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("metered query embedding search");
    assert!(
        success
            .items
            .iter()
            .any(|card| card.asset_id == target.asset_id
                && card
                    .reasons
                    .iter()
                    .any(|reason| reason.kind == HitReasonKind::VisualVector)),
        "target should match visual query vector: {:?}",
        success.items
    );
    assert!(server.calls_with_task("query_embedding") >= 1);
    let query_calls: Vec<Value> = server
        .calls()
        .into_iter()
        .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some("query_embedding"))
        .collect();
    let visual_call = query_calls
        .iter()
        .find(|call| call["input"]["modality"] == "visual")
        .expect("visual query call");
    assert_eq!(visual_call["unit"]["unit_kind"], "query");
    assert!(visual_call["unit"].get("asset_id").is_none());
    assert_eq!(visual_call["input"]["text"], "角色脚下 灰白 向上爆发 特效");
    let digest = visual_call["input"]["input_digest"]
        .as_str()
        .expect("digest");
    assert_eq!(digest.len(), 64);
    assert_eq!(visual_call["unit"]["input_digest"], digest);
    let after_usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage after");
    assert_eq!(
        after_usage.spent_cents,
        before_usage.spent_cents + 1,
        "query embedding cost is metered"
    );
    let query_entries: Vec<&AnalysisUsageEntry> = after_usage
        .entries
        .iter()
        .filter(|entry| entry.task_kind == TaskKind::QueryEmbedding)
        .collect();
    assert_eq!(query_entries.len(), 1);
    let entry = query_entries[0];
    assert_eq!(entry.status, "succeeded");
    assert_eq!(entry.cost_cents, 1);
    assert!(entry.asset_id.is_none());
    assert!(entry.version_id.is_none());
    assert!(entry.frame_key.is_none());
    let db = db_conn(&workspace.library);
    let outbound: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_outbound_log WHERE task_kind = 'query_embedding'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    assert!(outbound >= 1);
    let audit_text: String = db
        .query_row(
            "SELECT group_concat(resource || ' ' || detail_json, '\n') FROM audit_events
             WHERE command = 'analysis.provider.call' AND resource LIKE 'query:%'",
            [],
            |row| row.get(0),
        )
        .unwrap_or_default();
    assert!(audit_text.contains(digest));
    assert!(
        !audit_text.contains("角色脚下"),
        "query text must not leak to audit"
    );
    assert!(!audit_text.contains("stub-model-v2"));

    // Text modality query embedding is also exercised.
    let text_search = search_with(
        &mut admin,
        Some("upward burst"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("text query embedding search");
    assert!(
        text_search
            .items
            .iter()
            .any(|card| card.asset_id == named.asset_id)
    );
    let calls = server.calls();
    assert!(calls.iter().any(|call| {
        call.get("task_kind").and_then(Value::as_str) == Some("query_embedding")
            && call["input"]["modality"] == "text"
    }));

    // Provider failure degrades gracefully and records failed usage.
    let before_failure = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage before failure");
    server.set_fail_tasks(&["query_embedding"], 10);
    // Ensure at least one vector route triggers a query call; named has a
    // text vector and target has a visual vector.
    let failed_search = search_with(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("failed query embedding still returns search results");
    assert!(
        failed_search
            .items
            .iter()
            .any(|card| card.asset_id == named.asset_id),
        "lexical fallback should still return named result"
    );
    assert!(
        failed_search
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("failed:")),
        "notes: {:?}",
        failed_search.retrieval.notes
    );
    let after_failure = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage after failure");
    assert!(after_failure.spent_cents > before_failure.spent_cents);
    assert!(
        after_failure
            .entries
            .iter()
            .any(|entry| entry.task_kind == TaskKind::QueryEmbedding && entry.status == "failed")
    );
    proc.stop();
}

#[test]
#[allow(clippy::type_complexity)]
fn hybrid_frame_level_results_stage_hints_collapse_and_pagination() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "n_red_up"))
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let target = assets.get("n_gray_up_bottom").unwrap().clone();

    set_settings(&mut admin, 10_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::VisualEmbedding, TaskKind::SemanticAnalysis],
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    set_policy(
        &mut admin,
        TaskKind::SemanticAnalysis,
        true,
        true,
        Some("stub"),
    );
    let semantic_job = run_analysis_batch(
        &mut admin,
        TaskKind::SemanticAnalysis,
        std::slice::from_ref(&target.asset_id),
    );
    assert_eq!(
        semantic_job.status,
        JobStatus::Succeeded,
        "{semantic_job:?}"
    );
    let visual_job = run_analysis_batch(
        &mut admin,
        TaskKind::VisualEmbedding,
        std::slice::from_ref(&target.asset_id),
    );
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    wait_vector_coverage(&mut admin, 0, 1);

    let peak = search_with(
        &mut admin,
        Some("peak frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame peak search");
    assert!(!peak.items.is_empty());
    assert!(
        peak.retrieval
            .modes_used
            .contains(&RetrievalMode::FrameIndex)
    );
    assert!(
        peak.retrieval
            .modes_used
            .contains(&RetrievalMode::VisualVector)
    );
    let first = &peak.items[0];
    assert_eq!(first.asset_id, target.asset_id);
    assert_eq!(first.version_id, target.version_id);
    assert_eq!(first.result_level, Some(SearchResultLevel::Frame));
    assert_eq!(first.frame_key.as_deref(), Some("f03"));
    assert_eq!(first.sequence.as_deref(), Some("default"));
    assert_eq!(first.frame_index, Some(3));
    assert_eq!(first.frame_label, Some(4));
    assert!((first.time_ms.unwrap() - 250.0).abs() < 1e-6);
    assert_eq!(first.matched_frame_key.as_deref(), Some("f03"));
    assert!(
        first
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Frame
                && reason.field == "stage"
                && reason.detail.contains("semantic_hint")),
        "reasons: {:?}",
        first.reasons
    );
    assert!(
        first
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Derived)
    );
    assert!(
        first
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::VisualVector)
    );
    assert!(
        first
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Rerank)
    );
    // Frame identities are unique and adjacent playback positions are
    // collapsed within one asset/sequence.
    let mut seen = std::collections::HashSet::new();
    for card in &peak.items {
        assert!(
            seen.insert((card.asset_id.clone(), card.frame_key.clone())),
            "duplicate frame card: {card:?}"
        );
    }
    let mut positions: Vec<u32> = peak
        .items
        .iter()
        .filter(|card| card.asset_id == target.asset_id)
        .filter_map(|card| card.frame_index)
        .collect();
    positions.sort();
    for pair in positions.windows(2) {
        assert!(
            pair[1] - pair[0] > 1,
            "adjacent frames were not collapsed: {positions:?}"
        );
    }

    let start = search_with(
        &mut admin,
        Some("start frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame start search");
    assert_eq!(start.items[0].frame_key.as_deref(), Some("f00"));
    assert_eq!(start.items[0].time_ms, Some(0.0));
    assert!(
        start.items[0]
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Frame && reason.detail.contains("start"))
    );

    let fade = search_with(
        &mut admin,
        Some("fade frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame fade search");
    assert_eq!(fade.items[0].frame_key.as_deref(), Some("f06"));
    assert!((fade.items[0].time_ms.unwrap() - 500.0).abs() < 1e-6);

    // Asset-level grouping for the same query returns one card with the best
    // frame and no frame-level extension fields.
    let asset_level = search_with(
        &mut admin,
        Some("peak frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        None,
    )
    .expect("asset peak search");
    assert_eq!(asset_level.items.len(), 1);
    let card = &asset_level.items[0];
    assert_eq!(card.asset_id, target.asset_id);
    assert_eq!(card.matched_frame_key.as_deref(), Some("f03"));
    assert!(card.result_level.is_none());
    assert!(card.frame_key.is_none());

    // Stable frame-level pagination and cursor binding to result_level.
    let full = search_with(
        &mut admin,
        Some("gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame full");
    assert!(full.items.len() >= 3);
    let mut collected = Vec::new();
    let mut cursor = None;
    loop {
        let page = search_with(
            &mut admin,
            Some("gray-white upward burst"),
            missing_metadata_filter(),
            Some(2),
            cursor.clone(),
            Some(SearchResultLevel::Frame),
        )
        .expect("frame page");
        for card in &page.items {
            collected.push((
                card.asset_id.clone(),
                card.frame_key.clone(),
                card.frame_index,
                card.sequence.clone(),
            ));
        }
        if !page.has_more {
            break;
        }
        cursor = page.next_cursor.clone();
        assert!(cursor.is_some());
    }
    let full_keys: Vec<(String, Option<String>, Option<u32>, Option<String>)> = full
        .items
        .iter()
        .map(|card| {
            (
                card.asset_id.clone(),
                card.frame_key.clone(),
                card.frame_index,
                card.sequence.clone(),
            )
        })
        .collect();
    assert_eq!(collected, full_keys);
    let cursor_page = search_with(
        &mut admin,
        Some("gray-white upward burst"),
        missing_metadata_filter(),
        Some(2),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("first frame page");
    let next = cursor_page.next_cursor.expect("next cursor");
    let error = expect_api_error(search_with(
        &mut admin,
        Some("gray-white upward burst"),
        missing_metadata_filter(),
        Some(2),
        Some(next),
        Some(SearchResultLevel::Asset),
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], "invalid_cursor");

    // Frame-level cards still attach numbered previews and resource references.
    let previewed = search_with(
        &mut admin,
        Some("peak frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(1),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame preview search");
    let preview_card = &previewed.items[0];
    // Preview request is optional; request one explicitly through the API.
    let with_preview = admin
        .assets_search(&SearchParams {
            query: Some("peak frame gray-white upward burst".to_string()),
            filters: missing_metadata_filter(),
            limit: Some(1),
            cursor: None,
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::Filmstrip,
                background: None,
                inline: Some(true),
                columns: None,
                max_size: None,
            }),
            result_level: Some(SearchResultLevel::Frame),
        })
        .expect("frame inline preview search");
    let card = &with_preview.items[0];
    assert_eq!(card.frame_key, preview_card.frame_key);
    assert!(card.preview_ref.is_some());
    let inline = card.inline_preview.as_ref().expect("inline preview");
    assert_eq!(inline.preview.kind, PreviewKind::Filmstrip);
    assert_eq!(inline.preview.frames.len(), 7);
    assert_eq!(inline.preview.frames[3].label, 4);
    assert_eq!(inline.preview.frames[3].frame_key, "f03");

    let invalid_level = expect_api_error(admin.call_value(
        "assets.search",
        json!({ "query": "x", "result_level": "sequence" }),
        None,
    ));
    assert_eq!(invalid_level.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_level.details["field"], "result_level");
    proc.stop();
}

#[test]
fn hybrid_no_result_suggestions_and_explicit_override_echo() {
    let workspace = make_workspace();
    let specs: Vec<CorpusAsset> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| spec.key == "n_gray_up_bottom")
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    import_asset_specs(&mut admin, &workspace.root, &specs);

    let filters = SearchFilters {
        transparent: Some(false),
        missing_fields: Some(vec!["title".to_string()]),
        ..SearchFilters::default()
    };
    let empty = search_with(
        &mut admin,
        Some("7帧 12fps 单次 透明 cell 512x512"),
        filters.clone(),
        Some(10),
        None,
        None,
    )
    .expect("no result search");
    assert!(empty.items.is_empty());
    let interpretation = &empty.interpretation;
    assert_eq!(
        interpretation.raw_query.as_deref(),
        Some("7帧 12fps 单次 透明 cell 512x512")
    );
    assert_eq!(interpretation.parsed_constraints.transparent, Some(true));
    assert_eq!(
        interpretation.parsed_constraints.playback_frame_count,
        Some(7)
    );
    assert_eq!(interpretation.parsed_constraints.fps, Some(12.0));
    assert_eq!(interpretation.parsed_constraints.loop_play, Some(false));
    assert_eq!(
        interpretation.parsed_constraints.cell_size,
        Some(Size {
            width: 512,
            height: 512
        })
    );
    assert_eq!(interpretation.explicit_filters, filters);
    assert_eq!(interpretation.effective_filters.transparent, Some(false));
    assert_eq!(
        interpretation.effective_filters.cell_size,
        Some(Size {
            width: 512,
            height: 512
        })
    );
    assert_eq!(
        interpretation.effective_filters.missing_fields,
        Some(vec!["title".to_string()])
    );
    assert!(
        empty
            .suggestions
            .iter()
            .any(|suggestion| suggestion.contains("Relax explicit filter transparent")),
        "suggestions: {:?}",
        empty.suggestions
    );
    assert!(
        empty
            .suggestions
            .iter()
            .any(|suggestion| suggestion.contains("Relax parsed constraint cell_size")),
        "suggestions: {:?}",
        empty.suggestions
    );
    assert!(
        empty
            .suggestions
            .iter()
            .any(|suggestion| suggestion.contains("Relax parsed constraint playback_frame_count")),
        "suggestions: {:?}",
        empty.suggestions
    );
    for suggestion in &empty.suggestions {
        let lower = suggestion.to_lowercase();
        assert!(!lower.contains("trash"));
        assert!(!lower.contains("deleted"));
        assert!(!lower.contains("bypass"));
    }
    assert!(!empty.retrieval.notes.is_empty());
    assert_eq!(empty.retrieval.coverage.total_active, 1);

    let no_terms = search_with(
        &mut admin,
        Some("不存在的关键词zzz"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("term no result");
    assert!(no_terms.items.is_empty());
    assert!(
        no_terms
            .suggestions
            .iter()
            .any(|suggestion| suggestion.contains("fewer or more general")),
        "suggestions: {:?}",
        no_terms.suggestions
    );
    proc.stop();
}

// ---------------------------------------------------------------------------
// Retrieval evaluation harness
// ---------------------------------------------------------------------------

#[derive(Default, Debug, Clone)]
struct EvalBucket {
    queries: usize,
    recall_sum: f64,
    hit_sum: f64,
    mrr_sum: f64,
    ndcg_sum: f64,
    solved_empty: usize,
}

impl EvalBucket {
    fn finish(&self) -> (f64, f64, f64, f64) {
        if self.queries == 0 {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let n = self.queries as f64;
        (
            self.recall_sum / n,
            self.hit_sum / n,
            self.mrr_sum / n,
            self.ndcg_sum / n,
        )
    }
}

#[derive(Debug, Clone)]
struct ExcludedHitDetail {
    query_id: String,
    key: String,
    position: usize,
    evidence: Vec<String>,
}

#[derive(Debug, Clone)]
struct EvalQueryResult {
    id: String,
    keys: Vec<String>,
    latency_ms: f64,
    modes_used: Vec<String>,
}

#[derive(Default, Debug, Clone)]
struct EvalMetrics {
    label: &'static str,
    recall_at_5: f64,
    top5_hit_rate: f64,
    known_item_top5_hit_rate: f64,
    known_item_hits: usize,
    known_item_total: usize,
    exploratory_top5_usable_rate: f64,
    exploratory_usable: usize,
    exploratory_total: usize,
    solved_empty_results: usize,
    ranking_queries: usize,
    mrr: f64,
    ndcg_at_5: f64,
    no_result_correct: usize,
    no_result_total: usize,
    no_result_false_returns: usize,
    hard_constraint_violations: usize,
    excluded_top5_hits: usize,
    excluded_details: Vec<ExcludedHitDetail>,
    leakage: usize,
    schema_version: u32,
    index_generation: u64,
    coverage: Option<RetrievalCoverage>,
    mode_query_counts: std::collections::BTreeMap<String, usize>,
    buckets: std::collections::BTreeMap<String, EvalBucket>,
    queries: Vec<EvalQueryResult>,
    latencies_ms: Vec<f64>,
}

fn metadata_field_missing(metadata: &MetadataFields, field: &str) -> bool {
    match field {
        "title" => metadata
            .title
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "summary" => metadata
            .summary
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "description" => metadata
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "category" => metadata
            .category
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "series" => metadata
            .series
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "notes" => metadata
            .notes
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty(),
        "applicable_scenes" => metadata
            .applicable_scenes
            .iter()
            .all(|value| value.trim().is_empty()),
        "avoid_scenes" => metadata
            .avoid_scenes
            .iter()
            .all(|value| value.trim().is_empty()),
        "tags" => metadata.tags.iter().all(|value| value.trim().is_empty()),
        _ => true,
    }
}

fn card_matches_filters(
    card: &SearchCard,
    filters: &SearchFilters,
    metadata: &MetadataFields,
) -> bool {
    let facts = &card.facts;
    if let Some(expected) = filters.asset_class
        && card.asset_class != expected
    {
        return false;
    }
    if let Some(expected) = filters.width
        && facts.source_width != expected
    {
        return false;
    }
    if let Some(expected) = filters.height
        && facts.source_height != expected
    {
        return false;
    }
    if let Some(cell) = filters.cell_size
        && (facts.cell_width != Some(cell.width) || facts.cell_height != Some(cell.height))
    {
        return false;
    }
    if let Some(expected) = filters.transparent
        && (facts.transparent_pixel_count > 0) != expected
    {
        return false;
    }
    if let Some(expected) = filters.has_alpha_channel
        && facts.has_alpha_channel != expected
    {
        return false;
    }
    if let Some(expected) = filters.frame_structure_mode
        && facts.frame_structure_mode != expected
    {
        return false;
    }
    if let Some(expected) = filters.slot_count
        && facts.slot_count != expected
    {
        return false;
    }
    if let Some(expected) = filters.playback_frame_count
        && facts.playback_frame_count != Some(expected)
    {
        return false;
    }
    if let Some(expected) = filters.fps
        && facts.fps != Some(expected)
    {
        return false;
    }
    if let Some(expected) = filters.loop_play
        && facts.loop_play != Some(expected)
    {
        return false;
    }
    if let Some(fields) = &filters.missing_fields {
        for field in fields {
            if !metadata_field_missing(metadata, field) {
                return false;
            }
        }
    }
    if let Some(tags) = &filters.tags {
        let present: Vec<&str> = metadata.tags.iter().map(|tag| tag.trim()).collect();
        for tag in tags {
            if !present.contains(&tag.trim()) {
                return false;
            }
        }
    }
    true
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn percentile_ms(sorted: &[f64], percentile: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    // Nearest-rank percentile: ceil(p * n), clamped to 1..=n.
    let rank = (percentile * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

fn latency_percentiles(latencies: &[f64]) -> (f64, f64) {
    let mut sorted = latencies.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    (percentile_ms(&sorted, 0.50), percentile_ms(&sorted, 0.95))
}

fn format_reason_evidence(reasons: &[HitReason]) -> Vec<String> {
    reasons
        .iter()
        .map(|reason| {
            format!(
                "{}:{}={}",
                reason.kind.as_str(),
                reason.field,
                reason.detail
            )
        })
        .collect()
}

fn facet_count(facets: &FacetsListResult, field: &str, value: &str) -> u64 {
    facets
        .fields
        .iter()
        .find(|candidate| candidate.name == field)
        .and_then(|candidate| {
            candidate
                .values
                .iter()
                .find(|item| item.value == value)
                .map(|item| item.count)
        })
        .unwrap_or(0)
}

fn eval_card_keys(result: &SearchResult, key_by_asset: &HashMap<String, String>) -> Vec<String> {
    let frame_level =
        result.items.first().and_then(|card| card.result_level) == Some(SearchResultLevel::Frame);
    result
        .items
        .iter()
        .filter_map(|card| {
            let key = key_by_asset.get(&card.asset_id)?;
            Some(if frame_level {
                format!("{key}#{}", card.frame_key.as_deref().unwrap_or(""))
            } else {
                key.clone()
            })
        })
        .collect()
}

fn evaluate_queries(
    client: &mut ApiClient,
    label: &'static str,
    queries: &[Value],
    specs: &[CorpusAsset],
    assets: &HashMap<String, ImportedAsset>,
    current_versions: &HashMap<String, String>,
) -> EvalMetrics {
    let key_by_asset: HashMap<String, String> = assets
        .iter()
        .map(|(key, asset)| (asset.asset_id.clone(), key.clone()))
        .collect();
    let metadata_by_asset: HashMap<String, MetadataFields> = assets
        .values()
        .map(|asset| (asset.asset_id.clone(), asset.metadata.clone()))
        .collect();
    let server_info = client.server_info().expect("evaluation server.info");
    let mut metrics = EvalMetrics {
        label,
        schema_version: server_info.library_schema_version,
        ..EvalMetrics::default()
    };
    let mut recall_sum = 0.0f64;
    let mut hit_sum = 0.0f64;
    let mut mrr_sum = 0.0f64;
    let mut ndcg_sum = 0.0f64;
    let mut ranking_queries = 0usize;
    for query in queries {
        let id = query["id"].as_str().unwrap_or("");
        let text = query["query"].as_str().unwrap_or("");
        let filters: SearchFilters = query
            .get("filters")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        let result_level = match query["result_level"].as_str() {
            Some("frame") => Some(SearchResultLevel::Frame),
            _ => Some(SearchResultLevel::Asset),
        };
        let expect_empty = query["expect_empty"].as_bool().unwrap_or(false);
        let category = query["category"].as_str().unwrap_or("other");
        let language = query["language"].as_str().unwrap_or("other");
        let acceptable: Vec<String> = query["acceptable"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let excluded: Vec<String> = query["excluded"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let started = Instant::now();
        let result = search_with(
            client,
            Some(text),
            filters.clone(),
            Some(10),
            None,
            result_level,
        )
        .unwrap_or_else(|error| panic!("eval query {id} failed: {error}"));
        let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
        metrics.latencies_ms.push(latency_ms);
        metrics.index_generation = metrics.index_generation.max(result.index_generation);
        metrics.coverage = Some(result.retrieval.coverage.clone());
        let modes_used: Vec<String> = result
            .retrieval
            .modes_used
            .iter()
            .map(|mode| mode.as_str().to_string())
            .collect();
        for mode in &modes_used {
            *metrics.mode_query_counts.entry(mode.clone()).or_insert(0) += 1;
        }
        for card in &result.items {
            if card.asset_class == AssetClass::StaticImage {
                assert!(
                    card.reasons.iter().all(|reason| reason.field != "stage"),
                    "static image got a playback stage for {id}: {:?}",
                    card.reasons
                );
            }
            let metadata = metadata_by_asset
                .get(&card.asset_id)
                .unwrap_or(&assets["n_gray_up_bottom"].metadata);
            if !card_matches_filters(card, &result.interpretation.effective_filters, metadata) {
                metrics.hard_constraint_violations += 1;
            }
            let active = current_versions
                .get(&card.asset_id)
                .is_some_and(|version| version == &card.version_id)
                && key_by_asset.contains_key(&card.asset_id);
            if !active {
                metrics.leakage += 1;
            }
        }
        let keys = eval_card_keys(&result, &key_by_asset);
        if id == "exact_zh_title" {
            assert_eq!(
                keys.first(),
                acceptable.first(),
                "exact title ranking in {label}"
            );
        }
        metrics.queries.push(EvalQueryResult {
            id: id.to_string(),
            keys: keys.clone(),
            latency_ms,
            modes_used: modes_used.clone(),
        });
        if std::env::var_os("SHIORI_EVAL_VERBOSE").is_some() {
            for (key, card) in keys.iter().zip(&result.items) {
                println!(
                    "eval_evidence {label} {id} {key} {}",
                    format_reason_evidence(&card.reasons).join(" | ")
                );
            }
            println!(
                "eval_verbose {} {} top={:?} acceptable={:?} latency_ms={:.3} modes={:?}",
                label,
                id,
                keys.iter().take(10).collect::<Vec<_>>(),
                acceptable,
                latency_ms,
                modes_used
            );
        }
        if expect_empty {
            metrics.no_result_total += 1;
            if result.items.is_empty() {
                metrics.no_result_correct += 1;
            } else {
                metrics.no_result_false_returns += result.items.len();
            }
            continue;
        }
        if acceptable.is_empty() {
            continue;
        }
        ranking_queries += 1;
        if result.items.is_empty() {
            metrics.solved_empty_results += 1;
        }
        let top5: Vec<&String> = keys.iter().take(5).collect();
        let relevant_top5 = top5
            .iter()
            .filter(|key| acceptable.iter().any(|item| item.as_str() == key.as_str()))
            .count();
        let recall = relevant_top5 as f64 / acceptable.len() as f64;
        let hit = if relevant_top5 > 0 { 1.0 } else { 0.0 };
        if matches!(category, "exact" | "alias") {
            metrics.known_item_total += 1;
            if relevant_top5 > 0 {
                metrics.known_item_hits += 1;
            }
        }
        if category == "exploratory" {
            metrics.exploratory_total += 1;
            if relevant_top5 > 0 {
                metrics.exploratory_usable += 1;
            }
        }
        let mrr = keys
            .iter()
            .position(|key| acceptable.iter().any(|item| item.as_str() == key.as_str()))
            .map(|position| 1.0 / (position as f64 + 1.0))
            .unwrap_or(0.0);
        let mut dcg = 0.0f64;
        for (index, key) in top5.iter().enumerate() {
            if acceptable.iter().any(|item| item.as_str() == key.as_str()) {
                dcg += 1.0 / ((index as f64 + 2.0).log2());
            }
        }
        let ideal_count = acceptable.len().min(5);
        let mut idcg = 0.0f64;
        for index in 0..ideal_count {
            idcg += 1.0 / ((index as f64 + 2.0).log2());
        }
        let ndcg = if idcg > 0.0 { dcg / idcg } else { 0.0 };
        recall_sum += recall;
        hit_sum += hit;
        mrr_sum += mrr;
        ndcg_sum += ndcg;
        let group = match category {
            "exact" | "alias" => "named",
            "multi_constraint" => "mixed",
            "exploratory" => "undescribed",
            "frame" if filters.missing_fields.is_some() => "undescribed_frame",
            _ => "other",
        };
        let level = if result_level == Some(SearchResultLevel::Frame) {
            "frame"
        } else {
            "asset"
        };
        for bucket_key in [
            format!("category:{category}"),
            format!("language:{language}"),
            format!("group:{group}"),
            format!("level:{level}"),
        ] {
            let bucket = metrics.buckets.entry(bucket_key).or_default();
            bucket.queries += 1;
            bucket.recall_sum += recall;
            bucket.hit_sum += hit;
            bucket.mrr_sum += mrr;
            bucket.ndcg_sum += ndcg;
            if result.items.is_empty() {
                bucket.solved_empty += 1;
            }
        }
        for (index, key) in keys.iter().take(5).enumerate() {
            if excluded.iter().any(|item| item.as_str() == key.as_str()) {
                metrics.excluded_top5_hits += 1;
                let evidence = result
                    .items
                    .get(index)
                    .map(|card| format_reason_evidence(&card.reasons))
                    .unwrap_or_default();
                metrics.excluded_details.push(ExcludedHitDetail {
                    query_id: id.to_string(),
                    key: key.clone(),
                    position: index + 1,
                    evidence,
                });
            }
        }
    }
    metrics.ranking_queries = ranking_queries;
    if ranking_queries > 0 {
        metrics.recall_at_5 = recall_sum / ranking_queries as f64;
        metrics.top5_hit_rate = hit_sum / ranking_queries as f64;
        metrics.mrr = mrr_sum / ranking_queries as f64;
        metrics.ndcg_at_5 = ndcg_sum / ranking_queries as f64;
    }
    if metrics.known_item_total > 0 {
        metrics.known_item_top5_hit_rate =
            metrics.known_item_hits as f64 / metrics.known_item_total as f64;
    }
    if metrics.exploratory_total > 0 {
        metrics.exploratory_top5_usable_rate =
            metrics.exploratory_usable as f64 / metrics.exploratory_total as f64;
    }
    let _ = specs;
    metrics
}

impl EvalMetrics {
    fn no_result_accuracy(&self) -> f64 {
        if self.no_result_total == 0 {
            1.0
        } else {
            self.no_result_correct as f64 / self.no_result_total as f64
        }
    }
}

#[test]
fn retrieval_evaluation_baseline_vs_hybrid() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/eval_queries.json")).expect("eval fixture");
    let queries = fixture["queries"].as_array().expect("queries").clone();
    assert_eq!(
        queries.len(),
        14,
        "fixture has 13 ranking + 1 no-result query"
    );
    let ranking_query_count = queries
        .iter()
        .filter(|query| {
            !query["expect_empty"].as_bool().unwrap_or(false)
                && query["acceptable"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
        })
        .count();
    assert_eq!(ranking_query_count, 13);
    let no_result_query_count = queries
        .iter()
        .filter(|query| query["expect_empty"].as_bool().unwrap_or(false))
        .count();
    assert_eq!(no_result_query_count, 1);
    let fixture_assets = fixture["assets"].as_array().expect("fixture assets");
    assert_eq!(fixture_assets.len(), 12);
    let workspace = make_workspace();
    let server = StubServer::start();
    let specs = corpus_specs(&workspace.root);
    // The frozen fixture must describe exactly the corpus used by the test:
    // key set, metadata and frame/structure properties are cross-checked so
    // fixture drift cannot silently change evaluation meaning.
    let spec_by_key: HashMap<&str, &CorpusAsset> =
        specs.iter().map(|spec| (spec.key, spec)).collect();
    let fixture_keys: std::collections::HashSet<&str> = fixture_assets
        .iter()
        .map(|asset| asset["key"].as_str().expect("fixture asset key"))
        .collect();
    let spec_keys: std::collections::HashSet<&str> = specs.iter().map(|spec| spec.key).collect();
    assert_eq!(fixture_keys, spec_keys, "fixture asset key set drifted");
    let mut fixture_by_key: HashMap<&str, &Value> = HashMap::new();
    for asset in fixture_assets {
        let key = asset["key"].as_str().expect("fixture asset key");
        fixture_by_key.insert(key, asset);
        let spec = spec_by_key[key];
        let expected_group = if key.starts_with("n_") {
            "neutral"
        } else {
            "named"
        };
        assert_eq!(asset["group"], json!(expected_group), "group for {key}");
        assert_eq!(
            asset["summary"].as_str(),
            Some(spec.summary),
            "fixture summary drifted for {key}"
        );
        assert_eq!(
            asset["relative_path"].as_str(),
            Some(spec.relative_path.as_str()),
            "fixture relative_path drifted for {key}"
        );
        let fixture_metadata: MetadataFields =
            serde_json::from_value(asset["metadata"].clone()).expect("fixture metadata");
        assert_eq!(
            fixture_metadata, spec.metadata,
            "fixture metadata drifted for {key}"
        );
        let structure = &asset["structure"];
        assert_eq!(
            structure["mode"],
            serde_json::to_value(spec.frame_structure.mode).unwrap(),
            "structure mode for {key}"
        );
        let expected = spec
            .frame_structure
            .sequences
            .as_ref()
            .and_then(|sequences| sequences.first());
        match expected {
            Some(sequence) => {
                assert_eq!(
                    structure["playback_frame_count"],
                    json!(sequence.frames.len()),
                    "frame count for {key}"
                );
                assert_eq!(structure["fps"], json!(sequence.fps), "fps for {key}");
                assert_eq!(
                    structure["loop"],
                    json!(sequence.loop_play),
                    "loop for {key}"
                );
            }
            None => {
                assert_eq!(
                    structure["playback_frame_count"],
                    Value::Null,
                    "single structure for {key}"
                );
                assert_eq!(structure["fps"], Value::Null, "single fps for {key}");
                assert_eq!(structure["loop"], Value::Null, "single loop for {key}");
            }
        }

        // Frozen raw-material digest: compare against the generated source
        // file and the normalized FrameMap so neither generator nor fixture
        // can drift silently.
        let source_bytes = fs::read(workspace.root.join(&spec.relative_path))
            .unwrap_or_else(|error| panic!("read corpus source {}: {error}", spec.relative_path));
        assert_eq!(
            asset["source_sha256"].as_str(),
            Some(eval_sha256_hex(&source_bytes).as_str()),
            "source sha256 drifted for {key}"
        );
        assert_eq!(
            asset["source_size_bytes"].as_u64(),
            Some(source_bytes.len() as u64),
            "source size drifted for {key}"
        );
        let (width, height, rgba) = decode_eval_png_rgba(&source_bytes);
        assert_eq!(
            asset["source_width"],
            json!(width),
            "source width for {key}"
        );
        assert_eq!(
            asset["source_height"],
            json!(height),
            "source height for {key}"
        );
        assert_eq!(
            asset["pixel_sha256"].as_str(),
            Some(eval_sha256_hex(&rgba).as_str()),
            "whole-image pixel sha256 drifted for {key}"
        );
        let normalized = shiori_core::assets::frames::normalize_frame_structure(
            &spec.frame_structure,
            width,
            height,
        )
        .unwrap_or_else(|error| panic!("normalize fixture structure for {key}: {error:?}"));
        let fixture_frames = asset["frames"].as_array().expect("fixture frames");
        assert_eq!(
            fixture_frames.len(),
            normalized.frame_map.frames.len(),
            "frame count drifted for {key}"
        );
        for (fixture_frame, expected_frame) in fixture_frames
            .iter()
            .zip(normalized.frame_map.frames.iter())
        {
            assert_eq!(fixture_frame["key"], json!(expected_frame.key));
            assert_eq!(
                fixture_frame["rect"],
                serde_json::to_value(expected_frame.rect).unwrap(),
                "frame rect drifted for {key}/{}",
                expected_frame.key
            );
            assert_eq!(fixture_frame["empty"], json!(expected_frame.empty));
            let pixels = crop_eval_rgba(&rgba, width, expected_frame.rect);
            assert_eq!(
                fixture_frame["pixel_sha256"].as_str(),
                Some(eval_sha256_hex(&pixels).as_str()),
                "frame pixel sha256 drifted for {key}/{}",
                expected_frame.key
            );
        }
    }
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    // Cross-check the frozen digests and FrameMap against the committed
    // authoritative version, not only the pre-import source tree.
    for spec in &specs {
        let fixture = fixture_by_key[spec.key];
        let imported = &assets[spec.key];
        let asset_view = admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: imported.asset_id.clone(),
                    version_id: Some(imported.version_id.clone()),
                }],
                include_suggestions: None,
            })
            .expect("assets.get for fixture drift check")
            .items
            .into_iter()
            .next()
            .and_then(|item| item.asset)
            .unwrap_or_else(|| panic!("missing imported asset {}", spec.key));
        let fixture_metadata: MetadataFields =
            serde_json::from_value(fixture["metadata"].clone()).unwrap();
        assert_eq!(
            asset_view.metadata.fields, fixture_metadata,
            "imported metadata drifted for {}",
            spec.key
        );
        let version = &asset_view.version;
        let file_ref = &version.file_refs[0];
        assert_eq!(
            file_ref.blob_sha256,
            fixture["source_sha256"].as_str().unwrap(),
            "imported blob sha drifted for {}",
            spec.key
        );
        assert_eq!(
            file_ref.size_bytes,
            fixture["source_size_bytes"].as_u64().unwrap(),
            "imported blob size drifted for {}",
            spec.key
        );
        assert_eq!(
            version.technical_facts.sha256,
            fixture["source_sha256"].as_str().unwrap(),
            "technical facts sha drifted for {}",
            spec.key
        );
        assert_eq!(
            version.technical_facts.source_width,
            fixture["source_width"].as_u64().unwrap() as u32,
            "technical facts width drifted for {}",
            spec.key
        );
        assert_eq!(
            version.technical_facts.source_height,
            fixture["source_height"].as_u64().unwrap() as u32,
            "technical facts height drifted for {}",
            spec.key
        );
        let fixture_frames = fixture["frames"].as_array().unwrap();
        assert_eq!(
            version.frame_map.frames.len(),
            fixture_frames.len(),
            "imported frame map length drifted for {}",
            spec.key
        );
        for (frame, fixture_frame) in version.frame_map.frames.iter().zip(fixture_frames) {
            assert_eq!(frame.key, fixture_frame["key"].as_str().unwrap());
            assert_eq!(
                serde_json::to_value(frame.rect).unwrap(),
                fixture_frame["rect"],
                "imported frame rect drifted for {}/{}",
                spec.key,
                frame.key
            );
            assert_eq!(
                frame.empty,
                fixture_frame["empty"].as_bool().unwrap(),
                "imported frame empty flag drifted for {}/{}",
                spec.key,
                frame.key
            );
        }
    }
    wait_until("evaluation derived/index coverage", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("evaluation coverage search");
        (result.retrieval.coverage.derived_features_indexed >= specs.len() as u64
            && result.retrieval.coverage.lexical_indexed >= specs.len() as u64
            && outbox_drained(&workspace.library))
        .then_some(())
    });
    let current_versions: HashMap<String, String> = assets
        .values()
        .map(|asset| (asset.asset_id.clone(), asset.version_id.clone()))
        .collect();

    // A read-only data session is used for all evaluation queries and
    // freshness probes so the frozen permission scope is the same as MCP.
    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "eval-reader".to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue eval session");
    let session_id = issued.session.session_id.clone();
    let mut data = ApiClient::connect_data(&workspace.runtime, issued.token).expect("data client");

    // Round 1: lexical baseline: no provider configured, no vectors or semantic data.
    let baseline = evaluate_queries(
        &mut data,
        "lexical_baseline",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    assert_eq!(server.calls_with_task("query_embedding"), 0);

    // Deterministic local HTTP stub provider; enable text vectors first while
    // visual vectors are absent so the text route can be measured alone.
    set_settings(&mut admin, 100_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    let neutral_ids: Vec<String> = specs
        .iter()
        .filter(|spec| spec.key.starts_with("n_"))
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();
    let all_ids: Vec<String> = specs
        .iter()
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();
    let text_job = run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &all_ids);
    assert_eq!(text_job.status, JobStatus::Succeeded, "{text_job:?}");
    wait_vector_coverage(&mut admin, 12, 0);

    // Round 2: +text_vector (no visual vectors yet).
    let text_vector = evaluate_queries(
        &mut data,
        "text_vector",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    assert_eq!(
        server.calls_with_task("query_embedding"),
        ranking_query_count,
        "one text query embedding per ranking query in the text-only round"
    );

    // Round 3: +visual_vector / 图文 (text + visual routes); RRF fusion and
    // rerank activate automatically in the current search implementation.
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let visual_job = run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &neutral_ids);
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    wait_vector_coverage(&mut admin, 12, 8);
    let text_visual = evaluate_queries(
        &mut data,
        "text_visual",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    assert_eq!(
        server.calls_with_task("query_embedding"),
        ranking_query_count * 3,
        "text-only (1) plus text+visual (2) per ranking query"
    );

    // A repeat at the same generation catches unstable ordering before the model comparison.
    let hybrid = evaluate_queries(
        &mut data,
        "hybrid_rerank",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    assert_eq!(
        server.calls_with_task("query_embedding"),
        ranking_query_count * 5
    );
    assert_eq!(text_visual.queries.len(), hybrid.queries.len());
    for (left, right) in text_visual.queries.iter().zip(&hybrid.queries) {
        assert_eq!(left.id, right.id);
        assert_eq!(
            left.keys, right.keys,
            "repeated full hybrid run must be deterministic for {}",
            left.id
        );
    }
    assert_eq!(text_visual.excluded_top5_hits, hybrid.excluded_top5_hits);
    assert_eq!(round3(text_visual.recall_at_5), round3(hybrid.recall_at_5));
    assert_eq!(round3(text_visual.mrr), round3(hybrid.mrr));
    assert_eq!(round3(text_visual.ndcg_at_5), round3(hybrid.ndcg_at_5));

    // The same model and indexed inputs isolate the effect of the optional shortlist call.
    assert_eq!(server.calls_with_task("multimodal_rerank"), 0);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![
            TaskKind::TextEmbedding,
            TaskKind::VisualEmbedding,
            TaskKind::MultimodalRerank,
        ],
    );
    let multimodal = evaluate_queries(
        &mut data,
        "multimodal",
        &queries,
        &specs,
        &assets,
        &current_versions,
    );
    let rerank_calls = server.calls_with_task("multimodal_rerank");
    let evaluation_query_calls = server.calls_with_task("query_embedding");
    assert_eq!(evaluation_query_calls, ranking_query_count * 7);
    assert_eq!(rerank_calls, 11);
    assert_eq!(multimodal.hard_constraint_violations, 0);
    assert_eq!(multimodal.leakage, 0);
    assert_eq!(multimodal.known_item_top5_hit_rate, 1.0);
    assert_eq!(multimodal.exploratory_top5_usable_rate, 1.0);
    assert_eq!(multimodal.solved_empty_results, 0);
    assert_eq!(multimodal.recall_at_5, 1.0);
    assert!(multimodal.mrr >= 0.95, "multimodal MRR {}", multimodal.mrr);
    assert!(
        multimodal.ndcg_at_5 >= 0.95,
        "multimodal nDCG {}",
        multimodal.ndcg_at_5
    );
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("evaluation usage");
    assert_eq!(
        usage
            .entries
            .iter()
            .filter(|entry| entry.task_kind == TaskKind::MultimodalRerank
                && entry.status == "succeeded")
            .count(),
        rerank_calls
    );
    println!("retrieval_eval multimodal_rerank_calls={rerank_calls}");
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );

    // Freshness / leakage probe with index consumption paused while analysis
    // and query embedding reads remain available.
    let red = assets["named_red"].clone();
    let series = assets["named_series"].clone();
    let mut active_versions = current_versions.clone();
    let root_id = admin.admin_import_root_list().expect("roots").roots[0]
        .root_id
        .clone();
    let facet_fields = Some(vec![
        "asset_class".to_string(),
        "frame_structure_mode".to_string(),
        "playback_frame_count".to_string(),
    ]);
    let baseline_facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: facet_fields.clone(),
        })
        .expect("baseline facets");
    assert_eq!(
        facet_count(&baseline_facets, "asset_class", "frame_sequence"),
        11
    );
    assert_eq!(
        facet_count(&baseline_facets, "asset_class", "static_image"),
        1
    );
    assert_eq!(
        facet_count(&baseline_facets, "frame_structure_mode", "grid"),
        11
    );
    assert_eq!(
        facet_count(&baseline_facets, "frame_structure_mode", "single"),
        1
    );
    assert_eq!(
        facet_count(&baseline_facets, "playback_frame_count", "7"),
        7
    );
    assert_eq!(
        facet_count(&baseline_facets, "playback_frame_count", "8"),
        1
    );
    assert_eq!(
        facet_count(&baseline_facets, "playback_frame_count", "4"),
        3
    );

    // Warm preview caches before pausing derivative consumption.
    let old_series_preview = data
        .previews_get(&PreviewsGetParams {
            asset_id: series.asset_id.clone(),
            version_id: Some(series.version_id.clone()),
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("old series preview manifest");
    let old_series_preview_id = old_series_preview.preview_id.clone();
    let old_series_read = data
        .previews_read(&PreviewReadParams {
            preview_id: old_series_preview_id.clone(),
            max_size: None,
        })
        .expect("warm old series preview");
    assert_eq!(old_series_read.preview.version_id, series.version_id);
    let old_series_preview_sha = old_series_read.image_sha256.clone();
    let old_red_preview = data
        .previews_get(&PreviewsGetParams {
            asset_id: red.asset_id.clone(),
            version_id: Some(red.version_id.clone()),
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("old red preview manifest");
    let old_red_read = data
        .previews_read(&PreviewReadParams {
            preview_id: old_red_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("warm old red preview");
    assert_eq!(old_red_read.preview.version_id, red.version_id);

    // Capture a cursor into the full active set before pausing index updates.
    let cursor_before = data
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(11),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("cursor baseline search");
    assert_eq!(cursor_before.items.len(), 11);
    assert!(cursor_before.has_more);
    let stale_cursor = cursor_before.next_cursor.clone().expect("stale cursor");

    let generation_before_pause = admin.server_info().expect("server info").index_generation;
    let paused = admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    assert!(paused.index_paused);
    assert!(
        !admin
            .admin_server_info()
            .expect("admin server info")
            .server
            .derived_paused,
        "pause_index must not report full derived pause"
    );

    let mut freshness_leakage = 0usize;

    // 1) Replace asset content while index consumption is paused.
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: series.asset_id.clone(),
                expected_version: series.version_id.clone(),
                root_id: Some(root_id),
                source: "named/starlight.png".to_string(),
                files: None,
                frame_structure: Some(sequence_structure(4, 12.0, false, false)),
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace series");
    let new_version_id = replaced.current_version_id.clone();
    assert_ne!(new_version_id, series.version_id);
    active_versions.insert(series.asset_id.clone(), new_version_id.clone());
    let after_replace = data
        .assets_search(&SearchParams {
            query: Some("星火系列".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: None,
                inline: Some(true),
                columns: None,
                max_size: None,
            }),
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("replace freshness search");
    let series_card = after_replace
        .items
        .iter()
        .find(|card| card.asset_id == series.asset_id)
        .unwrap_or_else(|| {
            panic!(
                "replaced series missing from results: {:?}",
                after_replace.items
            )
        });
    assert_eq!(series_card.version_id, new_version_id);
    assert_ne!(series_card.version_id, series.version_id);
    for card in &after_replace.items {
        if card.asset_id == series.asset_id && card.version_id != new_version_id {
            freshness_leakage += 1;
        }
        if card.version_id == series.version_id {
            freshness_leakage += 1;
        }
    }
    assert!(
        series_card.processing.derived_paused,
        "search card must reflect paused index consumption"
    );
    assert_eq!(
        series_card.processing.search_index,
        ProcessingState::Pending
    );
    assert_eq!(series_card.processing.previews, ProcessingState::Pending);
    assert!(
        series_card.inline_preview.is_none(),
        "inline preview must not be generated while index/preview derivation is paused"
    );
    assert!(after_replace.truncated);
    assert!(
        after_replace
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_not_ready")
    );
    let new_ref = series_card.preview_ref.clone().expect("new preview ref");
    assert_eq!(new_ref.asset_id, series.asset_id);
    assert_eq!(new_ref.version_id, new_version_id);
    assert_eq!(new_ref.kind, PreviewKind::ContactSheet);
    assert_ne!(new_ref.preview_id, old_series_preview_id);

    // Old preview remains explicitly readable as history with the old version,
    // while the new preview reference resolves only to the new version.
    let old_series_after = data
        .previews_read(&PreviewReadParams {
            preview_id: old_series_preview_id.clone(),
            max_size: None,
        })
        .expect("old preview explicit read after replace");
    assert_eq!(old_series_after.preview.version_id, series.version_id);
    assert_eq!(old_series_after.image_sha256, old_series_preview_sha);
    let new_manifest = data
        .previews_get(&PreviewsGetParams {
            asset_id: series.asset_id.clone(),
            version_id: Some(new_version_id.clone()),
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("new preview manifest after replace");
    assert_eq!(new_manifest.preview_id, new_ref.preview_id);
    assert_eq!(new_manifest.version_id, new_version_id);
    for (index, frame) in new_manifest.frames.iter().enumerate() {
        assert_eq!(frame.index, index as u32);
        assert_eq!(frame.label, index as u32 + 1);
        assert!(!frame.frame_key.is_empty());
    }
    let new_read_error = expect_api_error(data.previews_read(&PreviewReadParams {
        preview_id: new_ref.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(new_read_error.code, ErrorCode::Conflict);
    assert_eq!(new_read_error.details["reason"], "derived_paused");
    let current_content = data
        .content_read(&ContentReadParams {
            asset_id: series.asset_id.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("current content read after replace");
    assert_eq!(current_content.version_id, new_version_id);
    let historical_content = data
        .content_read(&ContentReadParams {
            asset_id: series.asset_id.clone(),
            version_id: Some(series.version_id.clone()),
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("historical content read after replace");
    assert_eq!(historical_content.version_id, series.version_id);

    let facets_after_replace = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: facet_fields.clone(),
        })
        .expect("facets after replace");
    assert_eq!(
        facet_count(&facets_after_replace, "asset_class", "frame_sequence"),
        11
    );
    assert_eq!(
        facet_count(&facets_after_replace, "asset_class", "static_image"),
        1
    );
    assert_eq!(
        facet_count(&facets_after_replace, "frame_structure_mode", "grid"),
        11
    );
    assert_eq!(
        facet_count(&facets_after_replace, "frame_structure_mode", "single"),
        1
    );
    assert_eq!(
        facets_after_replace.index_generation,
        after_replace.index_generation
    );

    // Old cursor still decodes against the unchanged active count, but only
    // returns current versions.
    let cursor_page_after_replace = data
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(11),
            cursor: Some(stale_cursor.clone()),
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("cursor across replace");
    assert_eq!(cursor_page_after_replace.items.len(), 1);
    for card in &after_replace.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "replace search returned stale version for {}",
            card.asset_id
        );
    }
    for card in &cursor_page_after_replace.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "cursor page returned stale version for {}",
            card.asset_id
        );
    }

    // 2) Move an asset to trash while index consumption is paused.
    let trashed = admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: red.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash red");
    assert_eq!(trashed.status, BatchStatus::Succeeded);
    active_versions.remove(&red.asset_id);
    let after_trash = search_with(
        &mut data,
        Some("赤红下坠"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("trash leakage probe");
    if after_trash
        .items
        .iter()
        .any(|card| card.asset_id == red.asset_id)
    {
        freshness_leakage += 1;
    }
    assert!(
        after_trash
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id),
        "trashed asset leaked in query results: {:?}",
        after_trash.items
    );
    for card in &after_trash.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "trash probe returned stale version for {}",
            card.asset_id
        );
    }
    let all_after_trash = data
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("all assets after trash");
    assert_eq!(all_after_trash.items.len(), 11);
    assert!(
        all_after_trash
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id)
    );
    for card in &all_after_trash.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "structured search returned stale version for {}",
            card.asset_id
        );
    }
    let facets_after_trash = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: facet_fields,
        })
        .expect("facets after trash");
    assert_eq!(
        facet_count(&facets_after_trash, "asset_class", "frame_sequence"),
        10
    );
    assert_eq!(
        facet_count(&facets_after_trash, "asset_class", "static_image"),
        1
    );
    assert_eq!(
        facet_count(&facets_after_trash, "frame_structure_mode", "grid"),
        10
    );
    assert_eq!(
        facet_count(&facets_after_trash, "frame_structure_mode", "single"),
        1
    );
    assert_eq!(
        facet_count(&facets_after_trash, "playback_frame_count", "7"),
        7
    );
    assert_eq!(
        facet_count(&facets_after_trash, "playback_frame_count", "4"),
        2
    );
    assert_eq!(
        facet_count(&facets_after_trash, "playback_frame_count", "8"),
        1
    );

    // Shrinking the active set invalidates the old offset cursor.
    let stale_after_trash = expect_api_error(data.assets_search(&SearchParams {
        query: None,
        filters: SearchFilters::default(),
        limit: Some(11),
        cursor: Some(stale_cursor.clone()),
        preview: None,
        result_level: Some(SearchResultLevel::Asset),
    }));
    assert_eq!(stale_after_trash.code, ErrorCode::InvalidRequest);
    assert_eq!(stale_after_trash.details["reason"], "invalid_cursor");

    // The authoritative store has moved on while the derived search index is
    // still frozen at the previous version/list; the outbox remains backlogged.
    {
        let db = db_conn(&workspace.library);
        let indexed_version: String = db
            .query_row(
                "SELECT version_id FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![series.asset_id],
                |row| row.get(0),
            )
            .expect("indexed series version");
        assert_eq!(
            indexed_version, series.version_id,
            "search_documents must lag while index consumption is paused"
        );
        let pending_outbox: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .expect("pending outbox");
        assert!(pending_outbox > 0, "outbox should retain a backlog");
    }

    // 3) Permission/session changes and revocation take effect immediately.
    admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("set session tier");
    assert_eq!(
        data.session_info().expect("session info").effective_tier,
        Some(CapabilityTier::MetadataWrite)
    );
    let tier_search = data
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("read after tier change");
    assert_eq!(tier_search.items.len(), 11);
    assert!(
        tier_search
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id)
    );
    admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: session_id.clone(),
                tier: CapabilityTier::ReadOnly,
            },
            None,
        )
        .expect("restore session tier");
    assert_eq!(
        data.session_info().expect("session info").effective_tier,
        Some(CapabilityTier::ReadOnly)
    );
    admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session_id.clone(),
            },
            None,
        )
        .expect("revoke eval session");
    let revoked_error = expect_api_error(data.assets_search(&SearchParams::default()));
    assert_eq!(revoked_error.code, ErrorCode::Unauthenticated);
    assert_eq!(
        revoked_error.details["reason"],
        Value::String("session_revoked".to_string())
    );
    let revoked_facets = expect_api_error(data.facets_list(&FacetsListParams::default()));
    assert_eq!(revoked_facets.code, ErrorCode::Unauthenticated);
    let revoked_preview_get = expect_api_error(data.previews_get(&PreviewsGetParams {
        asset_id: series.asset_id.clone(),
        version_id: Some(new_version_id.clone()),
        kind: PreviewKind::ContactSheet,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(revoked_preview_get.code, ErrorCode::Unauthenticated);
    let revoked_preview_read = expect_api_error(data.previews_read(&PreviewReadParams {
        preview_id: old_series_preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(revoked_preview_read.code, ErrorCode::Unauthenticated);
    let revoked_content = expect_api_error(data.content_read(&ContentReadParams {
        asset_id: series.asset_id.clone(),
        version_id: None,
        file_role: None,
        ordinal: None,
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(revoked_content.code, ErrorCode::Unauthenticated);

    // 4) Resume index consumption: backlog replays, new previews become
    // readable, and no deleted/old version reappears.
    let resumed = admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
    assert!(!resumed.index_paused);
    wait_until("index replay after resume", || {
        let db = db_conn(&workspace.library);
        let indexed_version: Option<String> = db
            .query_row(
                "SELECT version_id FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![series.asset_id],
                |row| row.get(0),
            )
            .ok();
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap_or(1);
        (indexed_version.as_deref() == Some(new_version_id.as_str()) && pending == 0).then_some(())
    });
    let generation_after_resume = admin.server_info().expect("server info").index_generation;
    assert!(
        generation_after_resume > generation_before_pause,
        "index generation must advance across mutations and replay"
    );
    let after_resume = admin
        .assets_search(&SearchParams {
            query: Some("星火系列".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: None,
                inline: Some(true),
                columns: None,
                max_size: None,
            }),
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("resumed series search");
    let resumed_card = after_resume
        .items
        .iter()
        .find(|card| card.asset_id == series.asset_id)
        .unwrap_or_else(|| panic!("resumed series missing: {:?}", after_resume.items));
    assert_eq!(resumed_card.version_id, new_version_id);
    assert_ne!(resumed_card.version_id, series.version_id);
    assert!(
        after_resume
            .items
            .iter()
            .all(|card| card.version_id != series.version_id)
    );
    assert!(!resumed_card.processing.derived_paused);
    assert_eq!(resumed_card.processing.search_index, ProcessingState::Ready);
    let inline = resumed_card
        .inline_preview
        .as_ref()
        .expect("inline preview after resume");
    assert_eq!(inline.preview.preview_id, new_ref.preview_id);
    assert_eq!(inline.preview.version_id, new_version_id);
    assert_eq!(inline.preview.kind, PreviewKind::ContactSheet);
    for (index, frame) in inline.preview.frames.iter().enumerate() {
        assert_eq!(frame.index, index as u32);
        assert_eq!(frame.label, index as u32 + 1);
        assert!(!frame.frame_key.is_empty());
    }
    let new_read_after_resume = admin
        .previews_read(&PreviewReadParams {
            preview_id: new_ref.preview_id.clone(),
            max_size: None,
        })
        .expect("new preview read after resume");
    assert_eq!(new_read_after_resume.preview, inline.preview);
    let after_resume_all = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Asset),
        })
        .expect("all assets after resume");
    assert_eq!(after_resume_all.items.len(), 11);
    assert!(
        after_resume_all
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id)
    );
    for card in &after_resume_all.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "structured search after resume returned stale version for {}",
            card.asset_id
        );
    }
    let after_resume_red = search_with(
        &mut admin,
        Some("赤红下坠"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("trash probe after resume");
    if after_resume_red
        .items
        .iter()
        .any(|card| card.asset_id == red.asset_id)
    {
        freshness_leakage += 1;
    }
    assert!(
        after_resume_red
            .items
            .iter()
            .all(|card| card.asset_id != red.asset_id)
    );
    for card in &after_resume_red.items {
        assert_eq!(
            card.version_id, active_versions[&card.asset_id],
            "post-resume query returned stale version for {}",
            card.asset_id
        );
    }
    let facets_after_resume = admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("facets after resume");
    assert_eq!(
        facet_count(&facets_after_resume, "asset_class", "frame_sequence"),
        10
    );
    assert_eq!(
        facet_count(&facets_after_resume, "asset_class", "static_image"),
        1
    );

    println!(
        "retrieval_eval freshness_checks index_pause=replace,trash,facets,preview_refs,preview_read,content_read,cursor,card_numbering,set_tier,revoke,resume generation_before={generation_before_pause} generation_after={generation_after_resume} leakage={freshness_leakage}"
    );
    for metrics in [&baseline, &text_vector, &text_visual, &hybrid, &multimodal] {
        let (p50_ms, p95_ms) = latency_percentiles(&metrics.latencies_ms);
        let coverage = metrics.coverage.as_ref().expect("evaluation coverage");
        println!(
            "retrieval_eval {}: recall@5={:.3} top5_hit_rate={:.3} known_item_top5={}/{} ({:.3}) exploratory_top5={}/{} ({:.3}) mrr={:.3} ndcg@5={:.3} solved_empty={}/{} (rate={:.3}) no_result={}/{} no_result_false_returns={} no_result_accuracy={:.3} hard_violations={} excluded_top5={} leakage={} schema={} index_generation={} active={} lexical={} text_vec={} visual_vec={} p50_ms={:.3} p95_ms={:.3} modes={:?}",
            metrics.label,
            metrics.recall_at_5,
            metrics.top5_hit_rate,
            metrics.known_item_hits,
            metrics.known_item_total,
            metrics.known_item_top5_hit_rate,
            metrics.exploratory_usable,
            metrics.exploratory_total,
            metrics.exploratory_top5_usable_rate,
            metrics.mrr,
            metrics.ndcg_at_5,
            metrics.solved_empty_results,
            metrics.ranking_queries,
            if metrics.ranking_queries == 0 {
                0.0
            } else {
                metrics.solved_empty_results as f64 / metrics.ranking_queries as f64
            },
            metrics.no_result_correct,
            metrics.no_result_total,
            metrics.no_result_false_returns,
            metrics.no_result_accuracy(),
            metrics.hard_constraint_violations,
            metrics.excluded_top5_hits,
            if metrics.label == "hybrid_rerank" {
                metrics.leakage + freshness_leakage
            } else {
                metrics.leakage
            },
            metrics.schema_version,
            metrics.index_generation,
            coverage.total_active,
            coverage.lexical_indexed,
            coverage.text_vector_indexed,
            coverage.visual_vector_indexed,
            p50_ms,
            p95_ms,
            metrics.mode_query_counts,
        );
        for hit in &metrics.excluded_details {
            println!(
                "retrieval_eval excluded {} query={} position={} key={} evidence={}",
                metrics.label,
                hit.query_id,
                hit.position,
                hit.key,
                hit.evidence.join(" | ")
            );
        }
        for (key, bucket) in &metrics.buckets {
            let (recall, hit, mrr, ndcg) = bucket.finish();
            println!(
                "  {} {} n={} recall@5={:.3} top5_hit_rate={:.3} mrr={:.3} ndcg@5={:.3} solved_empty={}",
                metrics.label, key, bucket.queries, recall, hit, mrr, ndcg, bucket.solved_empty
            );
        }
        if std::env::var_os("SHIORI_EVAL_VERBOSE").is_some() {
            for query in &metrics.queries {
                println!(
                    "retrieval_eval query {} id={} latency_ms={:.3} modes={:?} keys={:?}",
                    metrics.label, query.id, query.latency_ms, query.modes_used, query.keys
                );
            }
        }
    }
    let total_query_calls = server.calls_with_task("query_embedding");
    assert_eq!(
        total_query_calls,
        evaluation_query_calls + 8,
        "freshness probes add four text and four visual query embeddings"
    );
    println!(
        "retrieval_eval query_embedding_calls={total_query_calls} freshness_leakage={freshness_leakage}"
    );

    assert_eq!(baseline.hard_constraint_violations, 0);
    assert_eq!(text_vector.hard_constraint_violations, 0);
    assert_eq!(text_visual.hard_constraint_violations, 0);
    assert_eq!(hybrid.hard_constraint_violations, 0);
    assert_eq!(baseline.leakage, 0);
    assert_eq!(text_vector.leakage, 0);
    assert_eq!(text_visual.leakage, 0);
    assert_eq!(hybrid.leakage, 0);
    assert_eq!(freshness_leakage, 0);
    assert_eq!(hybrid.no_result_total, 1);
    assert_eq!(baseline.no_result_total, 1);
    assert_eq!(
        hybrid.no_result_correct, hybrid.no_result_total,
        "no-result queries must return no candidates"
    );
    assert_eq!(
        baseline.no_result_correct, baseline.no_result_total,
        "baseline no-result queries must return no candidates"
    );
    for metrics in [&baseline, &text_vector, &text_visual, &hybrid, &multimodal] {
        assert_eq!(metrics.no_result_false_returns, 0);
        assert_eq!(metrics.hard_constraint_violations, 0);
        assert_eq!(metrics.leakage, 0);
        assert_eq!(
            metrics.schema_version,
            shiori_core::storage::db::CURRENT_SCHEMA_VERSION
        );
        assert_eq!(metrics.coverage.as_ref().unwrap().total_active, 12);
    }
    assert_eq!(baseline.known_item_top5_hit_rate, 1.0);
    assert_eq!(baseline.exploratory_top5_usable_rate, 0.0);
    assert_eq!(text_vector.known_item_top5_hit_rate, 1.0);
    assert_eq!(text_vector.exploratory_top5_usable_rate, 0.0);
    assert_eq!(text_visual.known_item_top5_hit_rate, 1.0);
    assert_eq!(text_visual.exploratory_top5_usable_rate, 1.0);
    assert_eq!(hybrid.known_item_top5_hit_rate, 1.0);
    assert_eq!(hybrid.exploratory_top5_usable_rate, 1.0);
    assert_eq!(baseline.solved_empty_results, 5);
    assert_eq!(text_vector.solved_empty_results, 5);
    assert_eq!(text_visual.solved_empty_results, 0);
    assert_eq!(hybrid.solved_empty_results, 0);
    assert_eq!(baseline.excluded_top5_hits, 0);
    assert_eq!(text_vector.excluded_top5_hits, 0);
    assert_eq!(text_visual.excluded_top5_hits, 9);
    assert_eq!(hybrid.excluded_top5_hits, 9);
    assert_eq!(round3(baseline.recall_at_5), 0.487);
    assert_eq!(round3(baseline.top5_hit_rate), 0.615);
    assert_eq!(round3(baseline.mrr), 0.615);
    assert_eq!(round3(baseline.ndcg_at_5), 0.515);
    assert_eq!(round3(text_vector.recall_at_5), 0.487);
    assert_eq!(round3(text_vector.top5_hit_rate), 0.615);
    assert_eq!(round3(text_vector.mrr), 0.615);
    assert_eq!(round3(text_vector.ndcg_at_5), 0.515);
    assert_eq!(round3(text_visual.recall_at_5), 1.000);
    assert_eq!(round3(text_visual.top5_hit_rate), 1.000);
    assert!(
        text_visual.mrr >= 0.95,
        "text_visual mrr below threshold: {}",
        text_visual.mrr
    );
    assert!(
        text_visual.ndcg_at_5 >= 0.95,
        "text_visual ndcg below threshold: {}",
        text_visual.ndcg_at_5
    );
    assert_eq!(baseline.mode_query_counts.get("rerank"), Some(&3));
    assert_eq!(text_vector.mode_query_counts.get("text_vector"), Some(&6));
    assert_eq!(
        text_visual.mode_query_counts.get("visual_vector"),
        Some(&11)
    );
    assert_eq!(text_visual.mode_query_counts.get("rerank"), Some(&11));
    assert_eq!(hybrid.mode_query_counts.get("rerank"), Some(&11));
    assert_eq!(round3(hybrid.recall_at_5), 1.000);
    assert_eq!(round3(hybrid.top5_hit_rate), 1.000);
    assert!(
        hybrid.mrr >= 0.95,
        "hybrid mrr below threshold: {}",
        hybrid.mrr
    );
    assert!(
        hybrid.ndcg_at_5 >= 0.95,
        "hybrid ndcg below threshold: {}",
        hybrid.ndcg_at_5
    );
    assert!(
        hybrid.recall_at_5 > baseline.recall_at_5,
        "hybrid recall must improve over lexical baseline"
    );
    assert!(
        hybrid.recall_at_5 >= 0.85,
        "hybrid recall@5 below threshold: {}",
        hybrid.recall_at_5
    );
    assert!(hybrid.mrr > baseline.mrr);
    assert!(hybrid.ndcg_at_5 > baseline.ndcg_at_5);
    assert_eq!(evaluation_query_calls, 91);
    assert_eq!(total_query_calls, 99);
    proc.stop();
}

fn search_preview_mode(
    client: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    result_level: Option<SearchResultLevel>,
    kind: PreviewKind,
) -> SearchResult {
    client
        .assets_search(&SearchParams {
            query: query.map(str::to_string),
            filters,
            limit: Some(50),
            cursor: None,
            preview: Some(SearchPreviewRequest {
                kind,
                background: Some(PreviewBackground::Checkerboard),
                inline: Some(true),
                columns: (kind == PreviewKind::ContactSheet).then_some(3),
                max_size: None,
            }),
            result_level,
        })
        .expect("preview mode search")
}

#[test]
fn hybrid_preview_modes_share_card_order_and_numbering() {
    let workspace = make_workspace();
    let specs: Vec<CorpusAsset> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| {
            matches!(
                spec.key,
                "named_upward" | "named_en" | "named_red" | "n_gray_up_bottom" | "n_opaque_static"
            )
        })
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let _assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    wait_until("preview modes index coverage", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("preview modes coverage search");
        (result.retrieval.coverage.derived_features_indexed >= specs.len() as u64
            && result.retrieval.coverage.lexical_indexed >= specs.len() as u64
            && outbox_drained(&workspace.library))
        .then_some(())
    });

    let card_order = |result: &SearchResult| -> Vec<(String, String)> {
        result
            .items
            .iter()
            .map(|card| (card.asset_id.clone(), card.version_id.clone()))
            .collect()
    };
    let frame_order = |result: &SearchResult| -> Vec<(String, String, Option<String>)> {
        result
            .items
            .iter()
            .map(|card| {
                (
                    card.asset_id.clone(),
                    card.version_id.clone(),
                    card.frame_key.clone(),
                )
            })
            .collect()
    };
    let assert_numbering = |result: &SearchResult, expected_kind: PreviewKind| {
        let mut preview_by_asset: HashMap<String, String> = HashMap::new();
        for (position, card) in result.items.iter().enumerate() {
            let preview_ref = card.preview_ref.as_ref().unwrap_or_else(|| {
                panic!("missing preview_ref at card {}: {card:?}", position + 1)
            });
            let inline = card.inline_preview.as_ref().unwrap_or_else(|| {
                panic!("missing inline preview at card {}: {card:?}", position + 1)
            });
            assert_eq!(preview_ref.kind, expected_kind);
            assert_eq!(inline.preview.kind, expected_kind);
            assert_eq!(preview_ref.preview_id, inline.preview.preview_id);
            assert_eq!(preview_ref.asset_id, card.asset_id);
            assert_eq!(preview_ref.version_id, card.version_id);
            assert_eq!(inline.preview.asset_id, card.asset_id);
            assert_eq!(inline.preview.version_id, card.version_id);
            if let Some(existing) =
                preview_by_asset.insert(card.asset_id.clone(), preview_ref.preview_id.clone())
            {
                assert_eq!(
                    existing, preview_ref.preview_id,
                    "cards for the same asset must share the same preview id"
                );
            }
            assert!(!inline.preview.frames.is_empty());
            for (index, frame) in inline.preview.frames.iter().enumerate() {
                assert_eq!(frame.index, index as u32, "preview frame index");
                assert_eq!(frame.label, index as u32 + 1, "preview frame label");
                assert!(!frame.frame_key.is_empty());
            }
            if let Some(matched_frame) = &card.matched_frame_key
                && let Some(frame) = inline
                    .preview
                    .frames
                    .iter()
                    .find(|frame| &frame.frame_key == matched_frame)
            {
                assert_eq!(frame.label, frame.index + 1);
                if let Some(frame_index) = card.frame_index {
                    assert_eq!(
                        frame_index, frame.index,
                        "card frame_index must match preview numbering"
                    );
                }
                if let Some(frame_label) = card.frame_label {
                    assert_eq!(
                        frame_label, frame.label,
                        "card frame_label must match preview numbering"
                    );
                }
            }
        }
    };

    // Asset-level query returning multiple named sequences: both modes must
    // keep identical card order, index generation and numbering.
    let contact = search_preview_mode(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(SearchResultLevel::Asset),
        PreviewKind::ContactSheet,
    );
    let film = search_preview_mode(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(SearchResultLevel::Asset),
        PreviewKind::Filmstrip,
    );
    assert!(
        contact.items.len() >= 2,
        "expected multiple cards: {contact:?}"
    );
    assert_eq!(contact.index_generation, film.index_generation);
    assert_eq!(card_order(&contact), card_order(&film));
    assert_eq!(contact.retrieval.modes_used, film.retrieval.modes_used);
    assert_numbering(&contact, PreviewKind::ContactSheet);
    assert_numbering(&film, PreviewKind::Filmstrip);
    for (contact_card, film_card) in contact.items.iter().zip(&film.items) {
        let contact_frames: Vec<(&str, u32, u32)> = contact_card
            .inline_preview
            .as_ref()
            .expect("contact inline")
            .preview
            .frames
            .iter()
            .map(|frame| (frame.frame_key.as_str(), frame.index, frame.label))
            .collect();
        let film_frames: Vec<(&str, u32, u32)> = film_card
            .inline_preview
            .as_ref()
            .expect("film inline")
            .preview
            .frames
            .iter()
            .map(|frame| (frame.frame_key.as_str(), frame.index, frame.label))
            .collect();
        assert_eq!(
            contact_frames, film_frames,
            "same asset must expose the same numbered frame mapping in both preview modes"
        );
    }

    // Structured search includes both sequences and a static asset; filmstrip
    // has no preview for the static item, but card order stays identical.
    let contact_all = search_preview_mode(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(SearchResultLevel::Asset),
        PreviewKind::ContactSheet,
    );
    let film_all = search_preview_mode(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(SearchResultLevel::Asset),
        PreviewKind::Filmstrip,
    );
    assert_eq!(contact_all.items.len(), specs.len());
    assert_eq!(contact_all.index_generation, film_all.index_generation);
    assert_eq!(card_order(&contact_all), card_order(&film_all));
    assert_numbering(&contact_all, PreviewKind::ContactSheet);
    for card in &film_all.items {
        if card.facts.frame_structure_mode == FrameStructureMode::Single {
            assert!(card.preview_ref.is_none());
            assert!(card.inline_preview.is_none());
        } else {
            assert!(card.preview_ref.is_some());
            assert!(card.inline_preview.is_some());
        }
    }
    assert!(film_all.truncated);
    assert!(
        film_all
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_unavailable")
    );

    // Frame-level results: ranking/order is independent of preview mode and
    // each card's frame_label/frame_index maps to the numbered preview frame.
    let contact_frames = search_preview_mode(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(SearchResultLevel::Frame),
        PreviewKind::ContactSheet,
    );
    let film_frames = search_preview_mode(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(SearchResultLevel::Frame),
        PreviewKind::Filmstrip,
    );
    assert!(!contact_frames.items.is_empty());
    assert_eq!(
        contact_frames.index_generation,
        film_frames.index_generation
    );
    assert_eq!(frame_order(&contact_frames), frame_order(&film_frames));
    assert_numbering(&contact_frames, PreviewKind::ContactSheet);
    assert_numbering(&film_frames, PreviewKind::Filmstrip);
    for card in &contact_frames.items {
        assert_eq!(card.result_level, Some(SearchResultLevel::Frame));
        assert!(card.frame_key.is_some());
        assert!(card.frame_label.is_some());
    }
    proc.stop();
}

#[test]
fn single_cjk_query_soft_intent_and_structured_guard() {
    let workspace = make_workspace();
    let specs = corpus_specs(&workspace.root);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    wait_until("derived features", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("coverage search");
        (result.retrieval.coverage.derived_features_indexed >= 12).then_some(())
    });

    let red = search_with(
        &mut admin,
        Some("红"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("single-char red query");
    let red_ids: Vec<&str> = red
        .items
        .iter()
        .map(|card| card.asset_id.as_str())
        .collect();
    assert!(
        red_ids.contains(&assets["n_red_up"].asset_id.as_str()),
        "red query must match derived red asset: {:?}",
        red.items
    );
    assert!(
        red_ids.contains(&assets["named_red"].asset_id.as_str()),
        "red query must match named red asset: {:?}",
        red.items
    );
    for key in ["n_blue_up", "n_gray_up_bottom", "named_upward"] {
        assert!(
            !red_ids.contains(&assets[key].asset_id.as_str()),
            "red query included {}: {:?}",
            key,
            red.items
        );
    }

    let gray = search_with(
        &mut admin,
        Some("灰"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("single-char gray query");
    let gray_ids: Vec<&str> = gray
        .items
        .iter()
        .map(|card| card.asset_id.as_str())
        .collect();
    assert!(
        gray_ids.contains(&assets["n_gray_up_bottom"].asset_id.as_str()),
        "gray query must match derived gray-white asset: {:?}",
        gray.items
    );
    assert!(
        gray_ids.contains(&assets["named_upward"].asset_id.as_str()),
        "gray query must match named gray-white asset: {:?}",
        gray.items
    );
    for key in ["n_red_up", "n_blue_up", "named_red"] {
        assert!(
            !gray_ids.contains(&assets[key].asset_id.as_str()),
            "gray query included {}: {:?}",
            key,
            gray.items
        );
    }

    let unknown = search_with(
        &mut admin,
        Some("龙"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("unknown single-char query");
    assert!(
        unknown.items.is_empty(),
        "unknown single-char query must not degrade to all active assets: {:?}",
        unknown.items
    );
    assert!(!unknown.suggestions.is_empty());

    // Omitted or blank query remains a structured filter search.
    let all = search_with(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("structured all");
    assert_eq!(all.items.len(), 12);
    let mut sorted_ids: Vec<String> = all.items.iter().map(|card| card.asset_id.clone()).collect();
    let mut expected_ids = sorted_ids.clone();
    expected_ids.sort();
    assert_eq!(sorted_ids, expected_ids);
    sorted_ids.clear();

    let blank = search_with(
        &mut admin,
        Some("   "),
        SearchFilters {
            transparent: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("blank query with explicit filters");
    assert!(!blank.items.is_empty());
    assert!(
        blank
            .items
            .iter()
            .all(|card| card.facts.transparent_pixel_count > 0)
    );
    proc.stop();
}

#[test]
fn search_cursor_validation_precedes_paid_query_embeddings() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let ids: Vec<String> = specs
        .iter()
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();
    set_settings(&mut admin, 100_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 2, 2);

    let first = search_with(
        &mut admin,
        Some("灰白向上爆发"),
        SearchFilters::default(),
        Some(1),
        None,
        None,
    )
    .expect("first page");
    let valid_cursor = first.next_cursor.clone().expect("has_more cursor");
    assert!(first.has_more);

    let total_calls_before = server.calls().len();
    let usage_before = db_count(&workspace.library, "analysis_usage");
    let outbound_before = db_count(&workspace.library, "analysis_outbound_log");

    let malformed = expect_api_error(search_with(
        &mut admin,
        Some("灰白向上爆发"),
        SearchFilters::default(),
        Some(1),
        Some("not-a-cursor".to_string()),
        None,
    ));
    assert_eq!(malformed.code, ErrorCode::InvalidRequest);
    assert_eq!(malformed.details["field"], "cursor");
    assert_eq!(malformed.details["reason"], "invalid_cursor");

    let query_mismatch = expect_api_error(search_with(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(1),
        Some(valid_cursor.clone()),
        None,
    ));
    assert_eq!(query_mismatch.details["reason"], "invalid_cursor");
    let limit_mismatch = expect_api_error(search_with(
        &mut admin,
        Some("灰白向上爆发"),
        SearchFilters::default(),
        Some(2),
        Some(valid_cursor.clone()),
        None,
    ));
    assert_eq!(limit_mismatch.details["reason"], "invalid_cursor");
    let filter_mismatch = expect_api_error(search_with(
        &mut admin,
        Some("灰白向上爆发"),
        missing_metadata_filter(),
        Some(1),
        Some(valid_cursor.clone()),
        None,
    ));
    assert_eq!(filter_mismatch.details["reason"], "invalid_cursor");
    let level_mismatch = expect_api_error(search_with(
        &mut admin,
        Some("灰白向上爆发"),
        SearchFilters::default(),
        Some(1),
        Some(valid_cursor),
        Some(SearchResultLevel::Frame),
    ));
    assert_eq!(level_mismatch.details["reason"], "invalid_cursor");

    assert_eq!(
        server.calls().len(),
        total_calls_before,
        "invalid cursors must not invoke the provider"
    );
    assert_eq!(db_count(&workspace.library, "analysis_usage"), usage_before);
    assert_eq!(
        db_count(&workspace.library, "analysis_outbound_log"),
        outbound_before
    );
    proc.stop();
}

#[test]
fn frame_level_visual_route_truncates_strictly_to_top_k() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let mut specs = Vec::new();
    for index in 0..21 {
        let relative = format!("topk/f{index:02}.png");
        write_sequence_png(
            &workspace.root,
            &relative,
            1,
            [235, 235, 235],
            1,
            false,
            false,
        );
        let key: &'static str = Box::leak(format!("k{index:02}").into_boxed_str());
        specs.push(CorpusAsset {
            key,
            summary: "synthetic top-k fixture",
            relative_path: relative,
            metadata: empty_metadata(),
            frame_structure: sequence_structure(1, 12.0, false, true),
        });
    }
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let ids: Vec<String> = specs
        .iter()
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();
    set_settings(&mut admin, 100_000, 4);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::VisualEmbedding]);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let job = run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    wait_until("visual coverage", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("coverage search");
        (result.retrieval.coverage.visual_vector_indexed >= 21
            && result.retrieval.coverage.derived_features_indexed >= 21)
            .then_some(())
    });

    let mut cursor = None;
    let mut collected: Vec<(String, String)> = Vec::new();
    let mut saw_route_truncation = false;
    for _ in 0..25 {
        let result = search_with(
            &mut admin,
            Some("向上爆发特效"),
            missing_metadata_filter(),
            Some(1),
            cursor,
            Some(SearchResultLevel::Frame),
        )
        .expect("frame page");
        if result
            .truncation_reasons
            .iter()
            .any(|reason| reason == "route_top_k")
        {
            saw_route_truncation = true;
        }
        assert!(result.truncated);
        for card in &result.items {
            collected.push((
                card.asset_id.clone(),
                card.frame_key.clone().expect("frame key"),
            ));
        }
        cursor = result.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert!(cursor.is_none(), "pagination should terminate");
    assert!(
        saw_route_truncation,
        "frame-level visual route truncation must be reported"
    );
    assert_eq!(
        collected.len(),
        20,
        "only route Top-K visual frames may enter frame-level results"
    );
    let distinct: std::collections::HashSet<&String> =
        collected.iter().map(|(asset_id, _)| asset_id).collect();
    assert_eq!(distinct.len(), 20);

    // Equal similarities put the largest ID outside visual Top-K. Its lexical
    // hit must not acquire that excluded frame's similarity bonus.
    let outside = ids.iter().max().expect("21st ID");
    assert!(!distinct.contains(outside));
    let updated = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: outside.clone(),
                    expected_version: None,
                    expected_metadata_revision: 1,
                    patch: MetadataPatch {
                        title: Some("向上爆发特效".to_owned()),
                        ..Default::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("title update");
    assert_eq!(updated.items[0].status, UpdateMetadataItemStatus::Updated);
    let result = search_with(
        &mut admin,
        Some("向上爆发特效"),
        SearchFilters::default(),
        Some(5),
        None,
        None,
    )
    .expect("asset Top-K");
    let lexical_only = result
        .items
        .iter()
        .find(|card| card.asset_id == *outside)
        .expect("lexical card");
    assert!(
        lexical_only
            .reasons
            .iter()
            .any(|reason| reason.field == "title")
    );
    assert!(
        lexical_only
            .reasons
            .iter()
            .all(|reason| reason.kind != HitReasonKind::VisualVector)
    );
    let score = lexical_only
        .reasons
        .iter()
        .find(|reason| reason.field == "score")
        .expect("rerank score");
    assert!(score.detail.contains("evidence=0.1900"), "{score:?}");
    proc.stop();
}

#[test]
fn search_documents_semantic_and_alias_drift_use_fresh_data_and_rebuild() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let neutral = assets["n_gray_up_bottom"].clone();
    let named = assets["named_upward"].clone();
    wait_derived_features(&workspace.library, &neutral.version_id);
    wait_derived_features(&workspace.library, &named.version_id);

    set_settings(&mut admin, 100_000, 2);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::SemanticAnalysis]);
    set_policy(
        &mut admin,
        TaskKind::SemanticAnalysis,
        true,
        true,
        Some("stub"),
    );
    let job = run_analysis_batch(
        &mut admin,
        TaskKind::SemanticAnalysis,
        std::slice::from_ref(&neutral.asset_id),
    );
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    wait_until("initial semantic document", || {
        let db = db_conn(&workspace.library);
        let raw: Option<String> = db
            .query_row(
                "SELECT semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![neutral.asset_id],
                |row| row.get(0),
            )
            .ok();
        raw.filter(|text| text.contains("角色脚下"))
    });

    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    {
        let db = db_conn(&workspace.library);
        let digest: String = db
            .query_row(
                "SELECT input_digest FROM analysis_results
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1
                   AND version_id = ?2 AND frame_key = ''",
                rusqlite::params![neutral.asset_id, neutral.version_id],
                |row| row.get(0),
            )
            .expect("semantic digest");
        db.execute(
            "UPDATE analysis_results SET result_json = ?1
             WHERE task_kind = 'semantic_analysis' AND asset_id = ?2
               AND version_id = ?3 AND frame_key = '' AND input_digest = ?4",
            rusqlite::params![
                json!({
                    "summary": "银色星光魔法",
                    "description": "银色星光",
                    "tags": ["星光"],
                    "applicable_scenes": ["角色脚下"]
                })
                .to_string(),
                neutral.asset_id,
                neutral.version_id,
                digest
            ],
        )
        .expect("update semantic result");
    }
    let immediate_semantic = search_with(
        &mut admin,
        Some("银色星光"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("search fresh semantic while index stale");
    let semantic_card = immediate_semantic
        .items
        .iter()
        .find(|card| card.asset_id == neutral.asset_id)
        .expect("fresh semantic evidence must be searchable before rebuild");
    assert_eq!(
        semantic_card.processing.search_index,
        ProcessingState::Pending
    );
    assert!(immediate_semantic.retrieval.coverage.semantic_indexed >= 1);
    {
        let db = db_conn(&workspace.library);
        let raw: String = db
            .query_row(
                "SELECT semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![neutral.asset_id],
                |row| row.get(0),
            )
            .expect("semantic json");
        assert!(!raw.contains("银色星光"));
    }
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_until("rebuilt semantic document", || {
        let db = db_conn(&workspace.library);
        let raw: Option<String> = db
            .query_row(
                "SELECT semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![neutral.asset_id],
                |row| row.get(0),
            )
            .ok();
        raw.filter(|text| text.contains("银色星光"))
    });
    wait_until("semantic search index ready", || {
        let result = search_with(
            &mut admin,
            Some("银色星光"),
            missing_metadata_filter(),
            Some(10),
            None,
            None,
        )
        .expect("semantic search after rebuild");
        result
            .items
            .iter()
            .find(|card| card.asset_id == neutral.asset_id)
            .filter(|card| card.processing.search_index == ProcessingState::Ready)
            .cloned()
    });

    // Controlled-term alias change with the same version and metadata revision.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived for alias");
    {
        let db = db_conn(&workspace.library);
        db.execute(
            "UPDATE controlled_terms SET aliases_json = ?1 WHERE canonical = '灰白'",
            rusqlite::params![
                json!([
                    "gray",
                    "grey",
                    "gray-white",
                    "grey-white",
                    "gray white",
                    "grey white",
                    "white",
                    "silver"
                ])
                .to_string()
            ],
        )
        .expect("update controlled terms");
    }
    let immediate_alias = search_with(
        &mut admin,
        Some("silver"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("search fresh alias while index stale");
    let alias_card = immediate_alias
        .items
        .iter()
        .find(|card| card.asset_id == named.asset_id)
        .expect("fresh controlled-term alias must be searchable before rebuild");
    assert_eq!(alias_card.processing.search_index, ProcessingState::Pending);
    assert!(
        immediate_alias
            .interpretation
            .alias_matches
            .iter()
            .any(|alias| alias.canonical == "灰白" && alias.matched == "silver")
    );
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived for alias");
    wait_until("rebuilt alias document", || {
        let db = db_conn(&workspace.library);
        let raw: Option<String> = db
            .query_row(
                "SELECT aliases_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![named.asset_id],
                |row| row.get(0),
            )
            .ok();
        raw.filter(|text| text.contains("silver"))
    });
    wait_until("alias search index ready", || {
        let result = search_with(
            &mut admin,
            Some("silver"),
            SearchFilters::default(),
            Some(10),
            None,
            None,
        )
        .expect("alias search after rebuild");
        result
            .items
            .iter()
            .find(|card| card.asset_id == named.asset_id)
            .filter(|card| card.processing.search_index == ProcessingState::Ready)
            .cloned()
    });
    proc.stop();
}

#[test]
fn schema_v8_to_v9_upgrade_backfills_v2_derived_stats_and_rebuilds_documents() {
    let workspace = make_workspace();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let neutral = assets["n_gray_up_bottom"].clone();
    let named = assets["named_upward"].clone();
    wait_derived_features(&workspace.library, &neutral.version_id);
    wait_derived_features(&workspace.library, &named.version_id);
    let version_ids = vec![neutral.version_id.clone(), named.version_id.clone()];
    proc.stop();

    {
        let db = db_conn(&workspace.library);
        for version_id in &version_ids {
            db.execute(
                "UPDATE derived_outputs
                 SET cache_key = 'legacy-v1-' || cache_key,
                     processor_version = '1',
                     manifest_json = NULL
                 WHERE output_kind = 'version_stats' AND version_id = ?1",
                rusqlite::params![version_id],
            )
            .expect("downgrade derived stats");
        }
        let old_aliases = json!([
            "upward_burst",
            "upward burst",
            "gray",
            "grey",
            "gray-white",
            "grey-white",
            "burst"
        ])
        .to_string();
        db.execute(
            "UPDATE search_documents SET aliases_json = ?1 WHERE asset_id = ?2",
            rusqlite::params![old_aliases, named.asset_id],
        )
        .expect("write stale aliases");
        db.execute(
            "UPDATE controlled_terms SET aliases_json = ?1 WHERE canonical = '灰白'",
            rusqlite::params![json!(["gray", "grey", "gray-white", "grey-white"]).to_string()],
        )
        .expect("write old controlled terms");
        db.execute(
            "INSERT OR REPLACE INTO settings(key, value) VALUES ('search_documents_reconcile', 'false')",
            [],
        )
        .expect("reset reconcile flag");
        db.execute("ALTER TABLE search_documents DROP COLUMN ocr_json", [])
            .expect("drop v10 column");
        db.execute("ALTER TABLE search_documents DROP COLUMN semantic_json", [])
            .expect("drop v9 column");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS upload_files;
             DROP TABLE IF EXISTS upload_sessions;
             DROP TABLE IF EXISTS tag_promotion_tags;
             DROP TABLE IF EXISTS collection_members;
             DROP TABLE IF EXISTS collections;
             DROP TABLE IF EXISTS asset_relations;
             DROP TABLE IF EXISTS tag_promotions;
             DROP TABLE IF EXISTS field_policies;
             ALTER TABLE import_drafts DROP COLUMN upload_id;
             ALTER TABLE import_drafts DROP COLUMN source_kind;
             ALTER TABLE assets DROP COLUMN trashed_at_epoch;
             DELETE FROM settings WHERE key IN ('trash_retention_policy', 'tag_promotion_policy', 'trash_retention_seconds', 'retention_updated_at');
             DROP TABLE IF EXISTS candidate_items;
             DROP TABLE IF EXISTS candidate_sets;
             DROP TABLE IF EXISTS job_history;
             ALTER TABLE jobs DROP COLUMN cancel_requested_at;
             ALTER TABLE jobs DROP COLUMN cancel_reason;
             DROP TABLE IF EXISTS analysis_index_heads;
             DROP INDEX IF EXISTS idx_analysis_units_active_target;
             DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
             ALTER TABLE analysis_providers DROP COLUMN deployment;
             ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;
             ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;
             ALTER TABLE analysis_outbound_log DROP COLUMN external;
             ALTER TABLE analysis_usage DROP COLUMN external;
             DROP TABLE IF EXISTS asset_rights_history;
             DROP TABLE IF EXISTS asset_rights;
             DROP TABLE IF EXISTS access_rules;
             DELETE FROM settings WHERE key = 'access_generation';
             DROP TABLE IF EXISTS content_units;
             DROP TABLE IF EXISTS content_profiles;
             DROP TABLE IF EXISTS media_frames;
             DROP TABLE IF EXISTS timed_tracks;
             DROP TABLE IF EXISTS media_checkpoints;
             CREATE TABLE assets_downgraded AS SELECT * FROM assets;
             CREATE UNIQUE INDEX idx_assets_downgraded_pk ON assets_downgraded(asset_id);
             DROP TABLE assets;
             ALTER TABLE assets_downgraded RENAME TO assets;
             CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
             CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);
             DROP TABLE IF EXISTS asset_classes;
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
",
        )
        .expect("drop post-v8 schema additions");
        db.execute_batch(
            "DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version >= 9",
        )
        .expect("downgrade schema marker");
    }
    let meta_path = workspace.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(8);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        shiori_core::storage::db::CURRENT_SCHEMA_VERSION
    );
    wait_until("v2 derived features backfill", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("coverage search");
        (result.retrieval.coverage.derived_features_indexed >= 2).then_some(())
    });
    {
        let db = db_conn(&workspace.library);
        for version_id in &version_ids {
            let count: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM derived_outputs
                     WHERE version_id = ?1 AND output_kind = 'version_stats'
                       AND processor_id = 'shiori-derived-stats'
                       AND processor_version = '2'
                       AND manifest_json IS NOT NULL",
                    rusqlite::params![version_id],
                    |row| row.get(0),
                )
                .expect("v2 stats count");
            assert_eq!(count, 1, "v2 derived stats expected for {version_id}");
        }
    }
    let graph = search_with(
        &mut admin,
        Some("灰"),
        missing_metadata_filter(),
        Some(10),
        None,
        None,
    )
    .expect("derived evidence search after upgrade");
    let card = graph
        .items
        .iter()
        .find(|card| card.asset_id == neutral.asset_id)
        .expect("derived color evidence should route the neutral asset");
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Derived),
        "reasons: {:?}",
        card.reasons
    );
    wait_until("rebuilt v9 search documents", || {
        let db = db_conn(&workspace.library);
        let row: Option<(String, Option<String>)> = db
            .query_row(
                "SELECT aliases_json, semantic_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![named.asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        row.filter(|(aliases, semantic)| {
            aliases.contains("white")
                && aliases.contains("explosion")
                && semantic.as_deref() == Some("{}")
        })
        .map(|_| ())
    });
    // Authority was not modified by derived backfill or migration.
    let view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: named.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset view")
        .items[0]
        .asset
        .clone()
        .expect("asset");
    assert_eq!(view.metadata_revision, 1);
    assert_eq!(view.current_version_id, named.version_id);
    assert_eq!(view.metadata.fields.title.as_deref(), Some("向上爆发"));
    assert_eq!(view.metadata.fields.tags, named.metadata.tags);
    proc.stop();
}

#[test]
fn dimension_mismatch_notes_are_emitted_even_with_vector_hits() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let neutral = assets["n_gray_up_bottom"].clone();
    let named = assets["named_upward"].clone();
    let ids = vec![neutral.asset_id.clone(), named.asset_id.clone()];
    set_settings(&mut admin, 100_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 2, 2);
    {
        let db = db_conn(&workspace.library);
        db.execute(
            "UPDATE analysis_vectors SET dimensions = 9, vector_json = ?1
             WHERE task_kind = 'text_embedding' AND asset_id = ?2",
            rusqlite::params![
                json!([0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1]).to_string(),
                neutral.asset_id
            ],
        )
        .expect("mutate text vector dimensions");
        db.execute(
            "UPDATE analysis_vectors SET dimensions = 9, vector_json = ?1
             WHERE task_kind = 'visual_embedding' AND asset_id = ?2 AND frame_key = 'f00'",
            rusqlite::params![
                json!([0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1]).to_string(),
                neutral.asset_id
            ],
        )
        .expect("mutate visual vector dimensions");
    }
    let result = search_with(
        &mut admin,
        Some("灰白向上爆发"),
        missing_metadata_filter(),
        Some(50),
        None,
        None,
    )
    .expect("search with mixed vector dimensions");
    assert!(!result.items.is_empty());
    assert!(
        result
            .retrieval
            .modes_used
            .contains(&RetrievalMode::TextVector)
            || result
                .retrieval
                .modes_used
                .contains(&RetrievalMode::VisualVector)
    );
    assert!(
        result
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("text vector dimensions do not match")),
        "notes: {:?}",
        result.retrieval.notes
    );
    assert!(
        result
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("visual vector dimensions do not match")),
        "notes: {:?}",
        result.retrieval.notes
    );
    proc.stop();
}

#[test]
fn search_rechecks_session_and_catalog_after_query_embedding() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let specs: Vec<_> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| matches!(spec.key, "named_upward" | "named_red"))
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    set_settings(&mut admin, 100, 2);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::TextEmbedding]);
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    let ids: Vec<_> = assets.values().map(|item| item.asset_id.clone()).collect();
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 2, 0);
    admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");

    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "reader".into(),
                display_name: None,
            },
            adapter: "mcp".into(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("reader");
    let start_search = |query: &'static str| {
        let mut reader =
            ApiClient::connect_data(&workspace.runtime, issued.token.clone()).expect("reader");
        let pending = Arc::new(std::sync::Barrier::new(2));
        server.config.lock().unwrap().query_barrier = Some(Arc::clone(&pending));
        let handle = std::thread::spawn(move || {
            reader.assets_search(&SearchParams {
                query: Some(query.into()),
                ..Default::default()
            })
        });
        wait_until("query reached provider", || {
            server
                .config
                .lock()
                .unwrap()
                .query_barrier
                .is_none()
                .then_some(())
        });
        (pending, handle)
    };

    let (pending, search) = start_search("赤红下坠");
    let trash = admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: assets["named_red"].asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    pending.wait();
    assert_eq!(trash.status, BatchStatus::Succeeded);
    let result = search.join().unwrap().expect("search after deletion");
    assert!(
        result
            .items
            .iter()
            .all(|card| card.asset_id != assets["named_red"].asset_id)
    );
    assert_eq!(result.retrieval.coverage.total_active, 1);
    assert_eq!(server.calls_with_task("query_embedding"), 1);

    let (pending, search) = start_search("向上爆发");
    admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: issued.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    pending.wait();
    let error = expect_api_error(search.join().unwrap());
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    assert_eq!(error.details["reason"], "session_revoked");
    assert_eq!(server.calls_with_task("query_embedding"), 2);
    proc.stop();
}

#[test]
fn full_filename_lookup_preserves_spelling_filters_and_budget() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let mut specs = Vec::new();
    for mut spec in corpus_specs(&workspace.root) {
        let path = match spec.key {
            "named_upward" => "named/upward_burst.png",
            "n_gray_up_24fps" => "neutral/UPWARD_BURST.PNG",
            "n_blue_up" => "neutral/opaque 30fps peak.png",
            "n_red_up" => {
                spec.metadata.title = Some("upward_burst.png".into());
                "neutral/upward-burst.png"
            }
            _ => continue,
        };
        if spec.relative_path != path {
            fs::rename(
                workspace.root.join(&spec.relative_path),
                workspace.root.join(path),
            )
            .unwrap();
            spec.relative_path = path.into();
        }
        specs.push(spec);
    }
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let ids: Vec<_> = assets
        .values()
        .map(|asset| asset.asset_id.clone())
        .collect();
    set_settings(&mut admin, 100, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![
            TaskKind::TextEmbedding,
            TaskKind::VisualEmbedding,
            TaskKind::MultimodalRerank,
        ],
    );
    for task in [TaskKind::TextEmbedding, TaskKind::VisualEmbedding] {
        set_policy(&mut admin, task, true, true, Some("stub"));
        assert_eq!(
            run_analysis_batch(&mut admin, task, &ids).status,
            JobStatus::Succeeded
        );
    }
    wait_vector_coverage(&mut admin, 4, 4);
    let mut params = SearchParams {
        query: Some("  upward_burst.png  ".into()),
        limit: Some(1),
        ..Default::default()
    };
    for key in ["named_upward", "n_gray_up_24fps", "n_red_up"] {
        let page = admin.assets_search(&params).unwrap();
        assert_eq!(page.items[0].asset_id, assets[key].asset_id);
        assert_eq!(page.retrieval.modes_used, [RetrievalMode::Lexical]);
        assert!(page.items[0].reasons.iter().any(|r| r.field == "filename"));
        params.cursor = page.next_cursor;
    }
    assert!(params.cursor.is_none());
    params.query = Some("UPWARD_BURST.PNG".into());
    params.result_level = Some(SearchResultLevel::Frame);
    let frame = admin.assets_search(&params).unwrap();
    assert_eq!(frame.items[0].asset_id, assets["n_gray_up_24fps"].asset_id);
    params.filters.fps = Some(12.0);
    let filtered = admin.assets_search(&params).unwrap();
    assert_eq!(filtered.items[0].asset_id, assets["named_upward"].asset_id);
    params.query = Some("opaque 30fps peak.png".into());
    let literal = admin.assets_search(&params).unwrap();
    assert_eq!(literal.items[0].asset_id, assets["n_blue_up"].asset_id);
    assert_eq!(literal.interpretation.terms, ["opaque 30fps peak.png"]);
    assert_eq!(literal.interpretation.effective_filters, params.filters);
    assert!(literal.interpretation.soft_intents.is_empty());
    assert_eq!(server.calls_with_task("query_embedding"), 0);
    assert_eq!(server.calls_with_task("multimodal_rerank"), 0);
    params.query = Some("upward burst 12fps".into());
    admin.assets_search(&params).unwrap();
    assert_eq!(server.calls_with_task("query_embedding"), 2);
    proc.stop();
}

#[test]
fn visual_duplicates_collapse_before_paging_and_preserve_playback_variants() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let mut specs: Vec<_> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| {
            matches!(
                spec.key,
                "n_gray_up_bottom" | "n_gray_up_24fps" | "n_gray_up_8f_loop" | "n_gray_up_top"
            )
        })
        .collect();
    let mut copy = specs[0].clone();
    copy.key = "near_copy";
    copy.relative_path = "neutral/copy.png".into();
    write_sequence_png(
        &workspace.root,
        &copy.relative_path,
        7,
        [234, 234, 234],
        1,
        false,
        false,
    );
    specs.push(copy);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    set_settings(&mut admin, 100, 3);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::VisualEmbedding]);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    let ids: Vec<_> = assets.values().map(|item| item.asset_id.clone()).collect();
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 0, 5);
    for item in assets.values() {
        wait_derived_features(&workspace.library, &item.version_id);
    }
    let all = admin.assets_search(&SearchParams::default()).unwrap();
    assert_eq!(all.items.len(), 5);
    let mut cursor = None;
    let mut cards = Vec::new();
    loop {
        let page = search_with(
            &mut admin,
            Some("适合角色脚下的灰白色向上爆发特效"),
            missing_metadata_filter(),
            Some(2),
            cursor,
            None,
        )
        .expect("visual page");
        cards.extend(page.items);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(cards.len(), 4);
    let representative = cards
        .iter()
        .find(|card| {
            card.reasons
                .iter()
                .any(|reason| reason.field == "near_duplicates")
        })
        .expect("collapsed copy");
    assert!(
        [
            &assets["near_copy"].asset_id,
            &assets["n_gray_up_bottom"].asset_id
        ]
        .contains(&&representative.asset_id)
    );
    for key in ["n_gray_up_24fps", "n_gray_up_8f_loop", "n_gray_up_top"] {
        assert!(
            cards
                .iter()
                .any(|card| card.asset_id == assets[key].asset_id)
        );
    }
    proc.stop();
}

#[test]
fn multimodal_rerank_checks_shortlist_budget_and_output() {
    let workspace = make_workspace();
    let server = StubServer::start();
    let specs: Vec<_> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| {
            matches!(
                spec.key,
                "n_gray_up_bottom" | "n_gray_up_top" | "n_gray_up_24fps" | "n_gray_up_8f_loop"
            )
        })
        .collect();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let target = &assets["n_gray_up_bottom"];
    let top = &assets["n_gray_up_top"];
    let ids: Vec<_> = assets.values().map(|item| item.asset_id.clone()).collect();
    set_settings(&mut admin, 100, 2);
    configure_provider(&mut admin, &server, 1, vec![TaskKind::VisualEmbedding]);
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 0, 4);
    for item in assets.values() {
        wait_derived_features(&workspace.library, &item.version_id);
    }

    let query = "适合角色脚下的灰白色向上爆发特效 7帧 12 FPS 单次播放 峰值";
    let search = |client: &mut ApiClient| {
        search_with(
            client,
            Some(query),
            missing_metadata_filter(),
            Some(2),
            None,
            None,
        )
        .expect("shortlist")
    };
    let initial = search(&mut admin);
    assert_eq!(initial.items.len(), 2);
    assert_eq!(initial.items[0].asset_id, target.asset_id);
    assert_eq!(initial.items[0].version_id, target.version_id);
    assert_eq!(initial.items[0].matched_frame_key.as_deref(), Some("f03"));
    assert_eq!(initial.items[0].facts.playback_frame_count, Some(7));
    assert_eq!(initial.items[0].facts.fps, Some(12.0));
    assert_eq!(initial.items[0].facts.loop_play, Some(false));
    assert_eq!(server.calls_with_task("multimodal_rerank"), 0);

    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::VisualEmbedding, TaskKind::MultimodalRerank],
    );
    server.config.lock().unwrap().rerank_scores = Some(json!([0.0, 1.0]));
    let reordered = search(&mut admin);
    assert_eq!(reordered.items[0].asset_id, top.asset_id);
    assert!(
        reordered.items[0]
            .reasons
            .iter()
            .any(|reason| reason.field == "multimodal_rerank")
    );
    let call = server
        .calls()
        .into_iter()
        .find(|call| call["task_kind"] == "multimodal_rerank")
        .unwrap();
    let frames = call["input"]["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0]["version_id"], target.version_id);
    assert_eq!(frames[1]["version_id"], top.version_id);
    assert!(frames.iter().all(|frame| frame["frame_key"] == "f03"));
    let audit: String = db_conn(&workspace.library)
        .query_row(
            "SELECT detail_json FROM audit_events WHERE resource = ?1",
            [format!(
                "query:{}",
                call["unit"]["input_digest"].as_str().unwrap()
            )],
            |row| row.get(0),
        )
        .expect("audited shortlist");
    assert!(audit.contains(&target.version_id) && audit.contains(&top.version_id));
    assert!(!audit.contains("角色脚下") && !audit.contains("image_base64"));

    for bad in [json!([0.1]), json!([2.0, 0.0]), json!([0.5, "bad"])] {
        server.config.lock().unwrap().rerank_scores = Some(bad);
        let fallback = search(&mut admin);
        assert_eq!(fallback.items[0].asset_id, target.asset_id);
        assert!(
            fallback
                .retrieval
                .notes
                .iter()
                .any(|note| note.contains("provider_invalid_schema"))
        );
    }
    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    let rerank_entries: Vec<_> = usage
        .entries
        .iter()
        .filter(|entry| entry.task_kind == TaskKind::MultimodalRerank)
        .collect();
    assert_eq!(rerank_entries.len(), 4);
    assert_eq!(rerank_entries[0].status, "succeeded");
    assert!(
        rerank_entries[1..]
            .iter()
            .all(|entry| entry.status == "failed")
    );
    assert_eq!(usage.reserved_cents, 0);
    set_settings(&mut admin, usage.spent_cents + 1, 2);
    let fallback = search(&mut admin);
    assert_eq!(fallback.items[0].asset_id, target.asset_id);
    assert!(
        fallback
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("multimodal rerank unavailable: budget_exhausted"))
    );
    assert_eq!(server.calls_with_task("multimodal_rerank"), 4);
    set_settings(&mut admin, 100, 2);
    let page = |client: &mut ApiClient, cursor| {
        search_with(
            client,
            Some(query),
            missing_metadata_filter(),
            Some(1),
            cursor,
            None,
        )
    };
    server.config.lock().unwrap().rerank_scores = Some(json!([0.0, 1.0]));
    let first = page(&mut admin, None).expect("first page");
    assert_eq!(first.items[0].asset_id, top.asset_id);
    let next = first.next_cursor.expect("second page cursor");
    let second = page(&mut admin, Some(next.clone())).expect("stable ranking");
    assert_eq!(second.items[0].asset_id, target.asset_id);
    server.config.lock().unwrap().rerank_scores = Some(json!([1.0, 0.0]));
    let stale = expect_api_error(page(&mut admin, Some(next)));
    assert_eq!(stale.details["reason"], "invalid_cursor");
    let calls = server.calls_with_task("multimodal_rerank");
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        false,
        Some("stub"),
    );
    let unauthorized = search(&mut admin);
    assert!(unauthorized.items.is_empty());
    assert_eq!(server.calls_with_task("multimodal_rerank"), calls);
    proc.stop();
}
