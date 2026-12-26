use super::*;

#[derive(Default)]
pub(crate) struct StubConfig {
    pub(crate) calls: Vec<Value>,
    pub(crate) active: usize,
    pub(crate) max_active: usize,
    pub(crate) fail_tasks: Vec<String>,
    pub(crate) fail_limit: usize,
    pub(crate) delay_ms: u64,
    pub(crate) semantic_summary: Option<String>,
    pub(crate) query_barrier: Option<Arc<std::sync::Barrier>>,
    pub(crate) rerank_scores: Option<Value>,
}

pub(crate) struct StubServer {
    pub(crate) endpoint: String,
    pub(crate) config: Arc<Mutex<StubConfig>>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) handle: Option<std::thread::JoinHandle<()>>,
}

impl StubServer {
    pub(crate) fn start() -> Self {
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

    pub(crate) fn calls(&self) -> Vec<Value> {
        self.config.lock().unwrap().calls.clone()
    }

    pub(crate) fn calls_with_task(&self, task: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some(task))
            .count()
    }

    pub(crate) fn set_fail_tasks(&self, tasks: &[&str], limit: usize) {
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

pub(crate) fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

pub(crate) fn semantic_vector_from_text(text: &str) -> Vec<f32> {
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

pub(crate) fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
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

pub(crate) fn visual_vector_from_png(bytes: &[u8]) -> Vec<f32> {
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

pub(crate) fn validate_stub_request(task_kind: &str, request: &Value) -> Result<(), String> {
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

pub(crate) fn handle_stub_connection(mut stream: TcpStream, config: &Arc<Mutex<StubConfig>>) {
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
