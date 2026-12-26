use super::*;

#[derive(Clone, Debug)]
pub(crate) enum StubMode {
    Normal,
    Raw(Value),
    Status(u16),
    Slow(u64),
}

pub(crate) struct ProviderStub {
    pub(crate) endpoint: String,
    calls: Arc<Mutex<Vec<Value>>>,
    mode: Arc<Mutex<StubMode>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ProviderStub {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mode = Arc::new(Mutex::new(StubMode::Normal));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_calls = Arc::clone(&calls);
        let thread_mode = Arc::clone(&mode);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let calls = Arc::clone(&thread_calls);
                        let mode = Arc::clone(&thread_mode);
                        std::thread::spawn(move || handle_provider_request(stream, &calls, &mode));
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
            calls,
            mode,
            stop,
            handle: Some(handle),
        }
    }

    pub(crate) fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }

    pub(crate) fn set_mode(&self, mode: StubMode) {
        *self.mode.lock().unwrap() = mode;
    }
}

impl Drop for ProviderStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) fn handle_provider_request(
    mut stream: TcpStream,
    calls: &Arc<Mutex<Vec<Value>>>,
    mode: &Arc<Mutex<StubMode>>,
) {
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
    let current = mode.lock().unwrap().clone();
    match current {
        StubMode::Slow(ms) => {
            std::thread::sleep(Duration::from_millis(ms));
        }
        StubMode::Status(code) => {
            let _ = write_http(&mut stream, code, b"{}");
            return;
        }
        StubMode::Raw(value) => {
            let bytes = serde_json::to_vec(&value).unwrap();
            let _ = write_http(&mut stream, 200, &bytes);
            return;
        }
        StubMode::Normal => {}
    }
    let task_kind = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let input = request.get("input").cloned().unwrap_or_else(|| json!({}));
    let response = match task_kind {
        "transcription" => transcription_response(&input),
        "ocr" => ocr_response(&input),
        "visual_embedding" => embedding_response(&input, 12),
        "text_embedding" | "query_embedding" => embedding_response(&input, 8),
        "semantic_analysis" => json!({
            "summary": "stub semantic summary",
            "tags": ["stub"],
        }),
        _ => json!({"embedding": [1.0, 0.0, 0.0, 0.0]}),
    };
    let bytes = serde_json::to_vec(&response).unwrap();
    let _ = write_http(&mut stream, 200, &bytes);
}

pub(crate) fn write_http(stream: &mut TcpStream, status: u16, body: &[u8]) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

pub(crate) fn decode_base64(value: &Value, field: &str) -> Vec<u8> {
    value
        .get(field)
        .and_then(Value::as_str)
        .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
        .unwrap_or_default()
}

pub(crate) fn analyze_wav(bytes: &[u8]) -> (u32, Vec<i16>) {
    let mut sample_rate = 16_000u32;
    let mut offset = 12usize;
    let mut data = Vec::new();
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let payload = offset + 8;
        if id == b"fmt " && payload + 16 <= bytes.len() {
            sample_rate = u32::from_le_bytes([
                bytes[payload + 4],
                bytes[payload + 5],
                bytes[payload + 6],
                bytes[payload + 7],
            ]);
        } else if id == b"data" {
            let end = payload.saturating_add(size).min(bytes.len());
            data = bytes[payload..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|chunk| i16::from_le_bytes(*chunk))
                .collect();
            break;
        }
        offset = payload.saturating_add(size + (size % 2));
    }
    (sample_rate, data)
}

pub(crate) fn transcription_response(input: &Value) -> Value {
    let wav = decode_base64(input, "audio_base64");
    let (sample_rate, samples) = analyze_wav(&wav);
    let chunk_start = input.get("start_ms").and_then(Value::as_u64).unwrap_or(0);
    let chunk_end = input.get("end_ms").and_then(Value::as_u64).unwrap_or(0);
    let expected_duration = input
        .get("duration_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if expected_duration != chunk_end.saturating_sub(chunk_start) {
        return json!({"segments": []});
    }
    let window = (sample_rate as usize * 50 / 1000).max(1);
    let mut spans: Vec<(u64, u64, f64)> = Vec::new();
    let mut index = 0usize;
    while index < samples.len() {
        let end = (index + window).min(samples.len());
        let slice = &samples[index..end];
        let sum_sq: f64 = slice.iter().map(|value| f64::from(*value).powi(2)).sum();
        let rms = (sum_sq / slice.len().max(1) as f64).sqrt();
        if rms > 1000.0 {
            let mut crossings = 0usize;
            let mut previous = slice[0] >= 0;
            for sample in slice.iter().skip(1) {
                let positive = *sample >= 0;
                if positive != previous {
                    crossings += 1;
                }
                previous = positive;
            }
            let duration_s = slice.len() as f64 / f64::from(sample_rate);
            let freq = if duration_s > 0.0 {
                crossings as f64 / (2.0 * duration_s)
            } else {
                0.0
            };
            let start_ms = chunk_start + (index as u64 * 1000 / u64::from(sample_rate));
            let end_ms = chunk_start + (end as u64 * 1000 / u64::from(sample_rate));
            spans.push((start_ms, end_ms, freq));
        }
        index = end;
    }
    // Merge adjacent active windows into continuous spans.
    let mut merged: Vec<(u64, u64, f64)> = Vec::new();
    for (start, end, freq) in spans {
        if let Some(last) = merged.last_mut()
            && start <= last.1.saturating_add(60)
        {
            last.1 = last.1.max(end);
            last.2 = last.2.max(freq);
            continue;
        }
        merged.push((start, end, freq));
    }
    let segments: Vec<Value> = merged
        .into_iter()
        .filter(|(start, end, _)| end > start && *end <= chunk_end)
        .map(|(start, end, freq)| {
            let word = if (250.0..=1200.0).contains(&freq) {
                "orchid"
            } else {
                "signal"
            };
            json!({"start_ms": start, "end_ms": end, "text": word})
        })
        .collect();
    json!({"language": "en", "segments": segments})
}

pub(crate) fn decode_png_input(
    input: &Value,
) -> Option<shiori_core::preview::media::DecodedPixels> {
    let bytes = decode_base64(input, "image_base64");
    shiori_core::preview::media::decode_png_bytes(&bytes).ok()
}

pub(crate) fn ocr_response(input: &Value) -> Value {
    let frame_key = input.get("frame_key").and_then(Value::as_str).unwrap_or("");
    let regions = if let Some(pixels) = decode_png_input(input) {
        let first = &pixels.rgba[0..3];
        if first[0] < 50 && first[1] < 60 && first[2] > 200 {
            vec![json!({
                "text": "signboard",
                "region": {"x": 0, "y": 0, "width": pixels.width, "height": pixels.height},
                "confidence": 0.92,
            })]
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    json!({"frame_key": frame_key, "regions": regions})
}

pub(crate) fn embedding_response(input: &Value, dimensions: usize) -> Value {
    let mut vector = vec![0.0f64; dimensions];
    if let Some(pixels) = decode_png_input(input) {
        let idx = |x: u32, y: u32| -> [u8; 3] {
            let offset = ((y * pixels.width + x) * 4) as usize;
            [
                pixels.rgba[offset],
                pixels.rgba[offset + 1],
                pixels.rgba[offset + 2],
            ]
        };
        let first = idx(0, 0);
        let last = idx(
            pixels.width.saturating_sub(1),
            pixels.height.saturating_sub(1),
        );
        let center = idx(pixels.width / 2, pixels.height / 2);
        let values = [first, last, center, [128, 128, 128]];
        for (slot, point) in values.iter().enumerate() {
            if slot * 3 + 2 < dimensions {
                vector[slot * 3] = f64::from(point[0]) / 255.0;
                vector[slot * 3 + 1] = f64::from(point[1]) / 255.0;
                vector[slot * 3 + 2] = f64::from(point[2]) / 255.0;
            }
        }
    } else if let Some(text) = input.get("text").and_then(Value::as_str) {
        for (index, byte) in text.bytes().enumerate().take(dimensions) {
            vector[index] = f64::from(byte) / 255.0;
        }
    }
    json!({"embedding": vector})
}

// ---------------------------------------------------------------------------
// Helpers for tests
// ---------------------------------------------------------------------------
