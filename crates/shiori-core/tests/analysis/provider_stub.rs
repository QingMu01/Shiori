use super::*;

#[derive(Clone, Debug, Default)]
pub(crate) enum StubBehavior {
    #[default]
    Auto,
    Json(Value),
    Status(u16, Value),
    Raw(Vec<u8>),
    RawHttp(Vec<u8>),
    TooLarge,
    SlowDrip {
        interval_ms: u64,
        chunks: usize,
    },
}

#[derive(Default)]
pub(crate) struct StubConfig {
    pub(crate) calls: Vec<Value>,
    pub(crate) headers: Vec<HashMap<String, String>>,
    pub(crate) active: usize,
    pub(crate) max_active: usize,
    pub(crate) fail_tasks: Vec<String>,
    pub(crate) fail_frames: Vec<String>,
    pub(crate) fail_limit: usize,
    pub(crate) delay_ms: u64,
    pub(crate) delay_contains: Vec<(String, u64)>,
    pub(crate) behavior: StubBehavior,
}

pub(crate) struct StubServer {
    pub(crate) endpoint: String,
    pub(crate) config: Arc<Mutex<StubConfig>>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) handle: Option<std::thread::JoinHandle<()>>,
    pub(crate) calls: Arc<AtomicUsize>,
}

impl StubServer {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let config = Arc::new(Mutex::new(StubConfig::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let server_config = Arc::clone(&config);
        let server_stop = Arc::clone(&stop);
        let server_calls = Arc::clone(&calls);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let config = Arc::clone(&server_config);
                        let calls = Arc::clone(&server_calls);
                        std::thread::spawn(move || {
                            handle_stub_connection(stream, &config, &calls);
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
            calls,
        }
    }

    pub(crate) fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub(crate) fn calls(&self) -> Vec<Value> {
        self.config.lock().unwrap().calls.clone()
    }

    pub(crate) fn headers(&self) -> Vec<HashMap<String, String>> {
        self.config.lock().unwrap().headers.clone()
    }

    pub(crate) fn max_active(&self) -> usize {
        self.config.lock().unwrap().max_active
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

pub(crate) fn handle_stub_connection(
    mut stream: TcpStream,
    config: &Arc<Mutex<StubConfig>>,
    calls: &Arc<AtomicUsize>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;
    let mut request_headers = HashMap::new();
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    header_end = Some(end);
                    let text = String::from_utf8_lossy(&raw[..pos]);
                    for line in text.lines().skip(1) {
                        if let Some((name, value)) = line.split_once(':') {
                            let name = name.trim().to_ascii_lowercase();
                            let value = value.trim().to_string();
                            if name == "content-length" {
                                content_length = value.parse().unwrap_or(0);
                            }
                            request_headers.insert(name, value);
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
    let body = &raw[end..end + content_length.min(raw.len().saturating_sub(end))];
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return;
    };
    let task_kind = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let frame_key = request
        .pointer("/unit/frame_key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let input_text = request
        .pointer("/input/text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    calls.fetch_add(1, Ordering::SeqCst);
    let (fail_now, sleep_ms, frame_keys, behavior) = {
        let mut state = config.lock().unwrap();
        state.calls.push(request.clone());
        state.headers.push(request_headers.clone());
        state.active += 1;
        state.max_active = state.max_active.max(state.active);
        let matches = state.fail_tasks.contains(&task_kind)
            || (!frame_key.is_empty() && state.fail_frames.contains(&frame_key));
        let fail_now = matches && state.fail_limit > 0;
        if fail_now && state.fail_limit != usize::MAX {
            state.fail_limit -= 1;
        }
        let frame_keys = request["input"]["frame_manifest"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        item.get("frame_key")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut sleep_ms = state.delay_ms;
        for (needle, delay) in &state.delay_contains {
            if input_text.contains(needle) {
                sleep_ms = *delay;
            }
        }
        (fail_now, sleep_ms, frame_keys, state.behavior.clone())
    };
    if sleep_ms > 0 {
        std::thread::sleep(Duration::from_millis(sleep_ms));
    }
    if fail_now {
        {
            let mut state = config.lock().unwrap();
            state.active = state.active.saturating_sub(1);
        }
        let body_bytes =
            serde_json::to_vec(&json!({ "error": "stub failure" })).unwrap_or_default();
        let head = format!(
            "HTTP/1.1 500 Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body_bytes.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&body_bytes);
        let _ = stream.flush();
        return;
    }
    match behavior {
        StubBehavior::RawHttp(bytes) => {
            {
                let mut state = config.lock().unwrap();
                state.active = state.active.saturating_sub(1);
            }
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
            return;
        }
        StubBehavior::SlowDrip {
            interval_ms,
            chunks,
        } => {
            {
                let mut state = config.lock().unwrap();
                state.active = state.active.saturating_sub(1);
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {chunks}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.flush();
            for _ in 0..chunks {
                if stream.write_all(b" ").is_err() {
                    break;
                }
                let _ = stream.flush();
                std::thread::sleep(Duration::from_millis(interval_ms));
            }
            return;
        }
        StubBehavior::TooLarge => {
            {
                let mut state = config.lock().unwrap();
                state.active = state.active.saturating_sub(1);
            }
            let body_bytes = vec![b' '; 4_400_000];
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body_bytes.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body_bytes);
            let _ = stream.flush();
            return;
        }
        _ => {}
    }
    let (status, response_body, raw_body) = match behavior {
        StubBehavior::Auto => {
            let response = match task_kind.as_str() {
                "semantic_analysis" => (
                    200,
                    json!({
                        "summary": "stub semantic summary",
                        "description": "stub semantic description",
                        "tags": ["向上爆发", "灰白"],
                        "applicable_scenes": ["角色脚下"],
                        "confidence": 0.87,
                        "frames_seen": frame_keys
                    }),
                ),
                "text_embedding" => (200, json!({ "embedding": [0.1, 0.2, 0.3, 0.4] })),
                "visual_embedding" => (200, json!({ "embedding": [0.5, 0.6, 0.7] })),
                "ocr" => {
                    let width = request["input"]["width"]
                        .as_u64()
                        .map(|value| value.clamp(1, 8))
                        .unwrap_or(1);
                    let height = request["input"]["height"]
                        .as_u64()
                        .map(|value| value.clamp(1, 8))
                        .unwrap_or(1);
                    let label = if frame_key.is_empty() {
                        "frame"
                    } else {
                        frame_key.as_str()
                    };
                    (
                        200,
                        json!({
                            "frame_key": frame_key,
                            "regions": [{
                                "text": format!("OCR {label}"),
                                "region": {
                                    "x": 0,
                                    "y": 0,
                                    "width": width,
                                    "height": height,
                                },
                                "confidence": 0.91,
                            }],
                            "frames_seen": [frame_key],
                        }),
                    )
                }
                _ => (400, json!({ "error": "unknown task" })),
            };
            (
                response.0,
                serde_json::to_vec(&response.1).unwrap_or_default(),
                false,
            )
        }
        StubBehavior::Json(value) => (200, serde_json::to_vec(&value).unwrap_or_default(), false),
        StubBehavior::Status(status, value) => (
            status,
            serde_json::to_vec(&value).unwrap_or_default(),
            false,
        ),
        StubBehavior::Raw(bytes) => (200, bytes, true),
        StubBehavior::RawHttp(_) | StubBehavior::SlowDrip { .. } | StubBehavior::TooLarge => {
            unreachable!()
        }
    };
    {
        let mut state = config.lock().unwrap();
        state.active = state.active.saturating_sub(1);
    }
    let content_type = if raw_body {
        "text/plain"
    } else {
        "application/json"
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        if (200..300).contains(&status) {
            "OK"
        } else {
            "Error"
        },
        content_type,
        response_body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response_body);
    let _ = stream.flush();
}

pub(crate) fn validate_provider_request(request: &Value) {
    let object = request.as_object().expect("request object");
    let task_kind = object
        .get("task_kind")
        .and_then(Value::as_str)
        .expect("task_kind");
    assert!(
        matches!(
            task_kind,
            "semantic_analysis" | "text_embedding" | "visual_embedding" | "ocr"
        ),
        "unexpected task_kind {task_kind}"
    );
    assert!(
        object
            .get("model")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty())
    );
    assert!(
        object
            .get("version")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty())
    );
    let unit = object.get("unit").and_then(Value::as_object).expect("unit");
    assert!(
        uuid::Uuid::parse_str(
            unit.get("asset_id")
                .and_then(Value::as_str)
                .expect("unit asset_id")
        )
        .is_ok()
    );
    assert!(
        uuid::Uuid::parse_str(
            unit.get("version_id")
                .and_then(Value::as_str)
                .expect("unit version_id")
        )
        .is_ok()
    );
    assert_hex64(
        unit.get("input_digest").expect("unit input_digest"),
        "unit.input_digest",
    );
    let unit_kind = unit
        .get("unit_kind")
        .and_then(Value::as_str)
        .expect("unit_kind");
    let input = object
        .get("input")
        .and_then(Value::as_object)
        .expect("input");
    match task_kind {
        "semantic_analysis" => {
            assert_eq!(unit_kind, "asset");
            assert!(unit.get("frame_key").is_none());
            assert_eq!(
                input.get("asset_id").and_then(Value::as_str),
                unit.get("asset_id").and_then(Value::as_str)
            );
            assert_eq!(
                input.get("version_id").and_then(Value::as_str),
                unit.get("version_id").and_then(Value::as_str)
            );
            assert_hex64(
                input.get("input_digest").expect("input digest"),
                "semantic.input_digest",
            );
            assert_eq!(input.get("input_digest"), unit.get("input_digest"));
            assert!(matches!(
                input.get("asset_class").and_then(Value::as_str),
                Some("static_image" | "frame_sequence")
            ));
            assert!(matches!(
                input.get("preview_kind").and_then(Value::as_str),
                Some("contact_sheet" | "filmstrip")
            ));
            assert!(
                input
                    .get("image_base64")
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.len() > 20)
            );
            assert_eq!(input.get("mime").and_then(Value::as_str), Some("image/png"));
            assert!(
                input
                    .get("width")
                    .and_then(Value::as_u64)
                    .is_some_and(|v| v > 0)
            );
            assert!(
                input
                    .get("height")
                    .and_then(Value::as_u64)
                    .is_some_and(|v| v > 0)
            );
            let manifest = input
                .get("frame_manifest")
                .and_then(Value::as_array)
                .expect("frame_manifest");
            assert!(!manifest.is_empty());
            for (index, entry) in manifest.iter().enumerate() {
                let entry = entry.as_object().expect("frame manifest entry");
                assert_eq!(
                    entry.get("index").and_then(Value::as_u64),
                    Some(index as u64)
                );
                assert_eq!(
                    entry.get("label").and_then(Value::as_u64),
                    Some(index as u64 + 1)
                );
                assert!(entry.get("frame_key").and_then(Value::as_str).is_some());
                assert!(entry.get("empty").and_then(Value::as_bool).is_some());
                if let Some(time_ms) = entry.get("time_ms") {
                    assert!(time_ms.is_u64());
                }
            }
        }
        "text_embedding" => {
            assert_eq!(unit_kind, "asset");
            assert!(unit.get("frame_key").is_none());
            assert_hex64(
                input.get("input_digest").expect("text digest"),
                "text.input_digest",
            );
            assert_eq!(input.get("input_digest"), unit.get("input_digest"));
            assert!(input.get("text").and_then(Value::as_str).is_some());
            let fields = input
                .get("fields")
                .and_then(Value::as_object)
                .expect("fields");
            for field in [
                "title",
                "summary",
                "description",
                "category",
                "series",
                "notes",
            ] {
                assert_string_or_null(fields.get(field).expect(field), field);
            }
            for field in ["applicable_scenes", "avoid_scenes", "tags"] {
                assert!(
                    fields
                        .get(field)
                        .and_then(Value::as_array)
                        .is_some_and(|items| items.iter().all(Value::is_string)),
                    "fields.{field} must be string[]"
                );
            }
            assert!(
                input
                    .get("aliases")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().all(Value::is_string))
            );
            assert_string_or_null(
                input.get("semantic_summary").expect("semantic_summary"),
                "semantic_summary",
            );
            assert!(
                input
                    .get("semantic_tags")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().all(Value::is_string))
            );
        }
        "visual_embedding" => {
            assert_eq!(unit_kind, "frame");
            assert!(unit.get("frame_key").and_then(Value::as_str).is_some());
            assert_eq!(
                input.get("frame_key").and_then(Value::as_str),
                unit.get("frame_key").and_then(Value::as_str)
            );
            assert_hex64(
                input.get("input_digest").expect("visual digest"),
                "visual.input_digest",
            );
            assert_eq!(input.get("input_digest"), unit.get("input_digest"));
            assert!(
                input
                    .get("image_base64")
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.len() > 20)
            );
            assert_eq!(input.get("mime").and_then(Value::as_str), Some("image/png"));
            assert!(
                input
                    .get("width")
                    .and_then(Value::as_u64)
                    .is_some_and(|v| v > 0)
            );
            assert!(
                input
                    .get("height")
                    .and_then(Value::as_u64)
                    .is_some_and(|v| v > 0)
            );
            assert_hex64(
                input.get("source_digest").expect("source_digest"),
                "source_digest",
            );
            let frame = input
                .get("frame")
                .and_then(Value::as_object)
                .expect("frame");
            assert!(frame.get("source_file").and_then(Value::as_str).is_some());
            assert!(frame.get("rect").and_then(Value::as_object).is_some());
            assert!(frame.get("rotated").and_then(Value::as_bool).is_some());
            assert_object_or_null(frame.get("trim").expect("trim"), "frame.trim");
            assert_object_or_null(
                frame.get("source_size").expect("source_size"),
                "frame.source_size",
            );
            assert_object_or_null(frame.get("pivot").expect("pivot"), "frame.pivot");
            assert!(frame.get("empty").and_then(Value::as_bool).is_some());
            assert!(frame.get("fingerprint").and_then(Value::as_str).is_some());
            assert_hex64(
                frame.get("pixel_sha256").expect("pixel_sha256"),
                "frame.pixel_sha256",
            );
            if let Some(ordinal) = frame.get("source_file_ordinal") {
                assert!(ordinal.is_u64());
            }
        }
        "ocr" => {
            assert_eq!(unit_kind, "frame");
            let frame_key = unit
                .get("frame_key")
                .and_then(Value::as_str)
                .expect("ocr unit frame_key");
            assert!(!frame_key.is_empty());
            assert_eq!(
                input.get("frame_key").and_then(Value::as_str),
                Some(frame_key)
            );
            assert_hex64(
                input.get("input_digest").expect("ocr digest"),
                "ocr.input_digest",
            );
            assert_eq!(input.get("input_digest"), unit.get("input_digest"));
            assert!(
                input
                    .get("image_base64")
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.len() > 20)
            );
            assert_eq!(input.get("mime").and_then(Value::as_str), Some("image/png"));
            assert!(
                input
                    .get("width")
                    .and_then(Value::as_u64)
                    .is_some_and(|v| v > 0)
            );
            assert!(
                input
                    .get("height")
                    .and_then(Value::as_u64)
                    .is_some_and(|v| v > 0)
            );
            assert_hex64(
                input.get("source_digest").expect("source_digest"),
                "source_digest",
            );
            let frame = input
                .get("frame")
                .and_then(Value::as_object)
                .expect("frame");
            assert!(frame.get("source_file").and_then(Value::as_str).is_some());
            assert!(frame.get("rect").and_then(Value::as_object).is_some());
            assert!(frame.get("rotated").and_then(Value::as_bool).is_some());
            assert_object_or_null(frame.get("trim").expect("trim"), "frame.trim");
            assert_object_or_null(
                frame.get("source_size").expect("source_size"),
                "frame.source_size",
            );
            assert_object_or_null(frame.get("pivot").expect("pivot"), "frame.pivot");
            assert!(frame.get("empty").and_then(Value::as_bool).is_some());
            assert!(frame.get("fingerprint").and_then(Value::as_str).is_some());
            assert_hex64(
                frame.get("pixel_sha256").expect("pixel_sha256"),
                "frame.pixel_sha256",
            );
            if let Some(ordinal) = frame.get("source_file_ordinal") {
                assert!(ordinal.is_u64());
            }
        }
        _ => unreachable!(),
    }
}

pub(crate) fn assert_hex64(value: &Value, field: &str) {
    let text = value
        .as_str()
        .unwrap_or_else(|| panic!("{field} must be a string"));
    assert_eq!(text.len(), 64, "{field} must be a sha256 hex digest");
    assert!(
        text.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{field} must be hex"
    );
}

pub(crate) fn assert_string_or_null(value: &Value, field: &str) {
    assert!(
        value.is_null() || value.is_string(),
        "{field} must be a string or null, got {value}"
    );
}

pub(crate) fn assert_object_or_null(value: &Value, field: &str) {
    assert!(
        value.is_null() || value.is_object(),
        "{field} must be an object or null, got {value}"
    );
}
