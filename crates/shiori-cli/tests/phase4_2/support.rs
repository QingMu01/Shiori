use super::*;

pub(crate) fn cli_runner() -> CliRunner {
    for_shiori_bin(shiori_testkit::shiori_cli_bin!())
}

pub(crate) fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    let runtime = runtime.to_string_lossy();
    let mut full: Vec<&str> = vec!["--runtime-dir", runtime.as_ref()];
    full.extend_from_slice(args);
    cli_runner().run(&full)
}

pub(crate) fn run_json(runtime: &Path, args: &[&str]) -> Value {
    parse_json(&run_shiori(runtime, args))
}

pub(crate) struct CoreGuard {
    pub(crate) runtime: PathBuf,
}

impl Drop for CoreGuard {
    fn drop(&mut self) {
        let _ = run_shiori(&self.runtime, &["core", "stop", "--json"]);
    }
}

pub(crate) fn start_core(tmp: &Path) -> (PathBuf, PathBuf, CoreGuard) {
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

pub(crate) fn wait_job(runtime: &Path, job_id: &str) -> JobView {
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
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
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

pub(crate) fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in bytes {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

pub(crate) fn png_chunk(kind: &[u8; 4], data: &[u8], output: &mut Vec<u8>) {
    output.extend_from_slice(&(data.len() as u32).to_be_bytes());
    output.extend_from_slice(kind);
    output.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    output.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

pub(crate) fn make_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

pub(crate) fn seed_assets(runtime: &Path, tmp: &Path, assets: &[(&str, &str)]) -> Vec<String> {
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
pub(crate) struct StubState {
    pub(crate) calls: Vec<Value>,
    pub(crate) block_task: Option<String>,
    pub(crate) block_started: usize,
    pub(crate) released: bool,
}

pub(crate) struct Stub {
    pub(crate) endpoint: String,
    pub(crate) state: Arc<(Mutex<StubState>, Condvar)>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) handle: Option<std::thread::JoinHandle<()>>,
}

impl Stub {
    pub(crate) fn start() -> Self {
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

    pub(crate) fn calls(&self) -> Vec<Value> {
        self.state.0.lock().unwrap().calls.clone()
    }

    pub(crate) fn calls_with_task_model(&self, task: &str, model: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| {
                call.get("task_kind").and_then(Value::as_str) == Some(task)
                    && call.get("model").and_then(Value::as_str) == Some(model)
            })
            .count()
    }

    pub(crate) fn block_task(&self, task: &str) {
        let (lock, cvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        state.block_task = Some(task.to_string());
        state.block_started = 0;
        state.released = false;
        cvar.notify_all();
    }

    pub(crate) fn wait_block_started(&self, timeout: Duration) -> bool {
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

    pub(crate) fn release(&self) {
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

pub(crate) fn handle_stub_connection(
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
pub(crate) fn provider_set_args<'a>(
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

pub(crate) fn configure_settings(runtime: &Path, budget: &str, concurrency: &str) {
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

pub(crate) fn set_policy(runtime: &Path, task_kind: &str, provider_id: &str, outbound: bool) {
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

pub(crate) fn submit_text_batch(runtime: &Path) -> String {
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

pub(crate) fn find_provider<'a>(providers: &'a [Value], provider_id: &str) -> &'a Value {
    providers
        .iter()
        .find(|provider| provider["provider_id"] == provider_id)
        .unwrap_or_else(|| panic!("provider {provider_id} missing"))
}
