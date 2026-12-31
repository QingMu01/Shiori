use super::*;

pub(crate) fn wait_until(timeout: Duration, check: impl FnMut() -> bool) {
    shiori_testkit::wait::wait_for("condition", timeout, check);
}

pub(crate) fn open_db(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

/// Makes scheduler ticks fail before job reconciliation so tests can exercise
/// queued analysis cancellation without racing the background scheduler.
pub(crate) fn pause_analysis_scheduler_ticks(library: &Path) {
    let db = open_db(library);
    db.execute(
        "UPDATE analysis_settings SET timezone = 'invalid' WHERE id = 1",
        [],
    )
    .expect("pause scheduler ticks");
}

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) samples_root: PathBuf,
    pub(crate) proc: Option<CoreServer>,
    pub(crate) admin: ApiClient,
}

impl Workspace {
    pub(crate) fn start() -> Self {
        Self::start_env(&[])
    }

    pub(crate) fn start_env(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        fs::create_dir_all(&samples_root).expect("samples root");
        samples::write_sample_tree(&samples_root).expect("write sample tree");
        let mut envs = vec![("SHIORI_ALLOW_TEST_FAULTS", "1")];
        envs.extend_from_slice(extra_envs);
        let (proc, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &library,
            &runtime,
            &log,
            &envs,
        );
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            samples_root,
            proc: Some(proc),
            admin,
        }
    }

    pub(crate) fn tmp_path(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }

    pub(crate) fn stop(&mut self) {
        if let Some(mut process) = self.proc.take() {
            process.stop();
        }
    }

    pub(crate) fn add_import_root(&mut self) -> String {
        let existing = self
            .admin
            .admin_import_root_list()
            .expect("list roots")
            .roots;
        if let Some(root) = existing.into_iter().next() {
            return root.root_id;
        }
        self.admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.samples_root.to_string_lossy().into_owned(),
                    label: Some("samples".to_string()),
                },
                None,
            )
            .expect("add root")
            .root
            .root_id
    }

    pub(crate) fn import_items(
        &mut self,
        items: Vec<ImportManifestItem>,
    ) -> Vec<ImportCommitItemResult> {
        let root_id = self.add_import_root();
        let plan = self
            .admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest { items },
                    preview_options: None,
                },
                None,
            )
            .expect("plan import");
        assert_eq!(plan.failure_count, 0, "plan failed: {:?}", plan.items);
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id,
                },
                None,
            )
            .expect("commit import");
        let job = self.wait_job(&commit.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        match job.result.expect("job result") {
            JobResult::ImportCommit(result) => result.items,
            other => panic!("unexpected result {other:?}"),
        }
    }

    pub(crate) fn import_single(
        &mut self,
        relative: &str,
        bytes: &[u8],
        title: &str,
        tags: &[&str],
    ) -> (String, String) {
        let path = self.samples_root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("sample parent");
        }
        fs::write(&path, bytes).expect("write sample");
        let item = ImportManifestItem {
            source: relative.to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some(title.to_string()),
                tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: Some(single_spec()),
        };
        let items = self.import_items(vec![item]);
        let item = items.into_iter().next().expect("item");
        (
            item.asset_id.expect("asset id"),
            item.version_id.expect("version id"),
        )
    }

    pub(crate) fn import_sample(&mut self, code: SampleCode) -> (String, String) {
        let items = self.import_items(vec![samples::sample_manifest_item(code)]);
        let item = items.into_iter().next().expect("item");
        (
            item.asset_id.expect("asset id"),
            item.version_id.expect("version id"),
        )
    }

    pub(crate) fn wait_job(&mut self, job_id: &str) -> JobView {
        shiori_testkit::wait::wait_job_terminal(&mut self.admin, job_id)
    }

    pub(crate) fn issue_session(
        &mut self,
        principal_id: &str,
        tier: CapabilityTier,
    ) -> (String, String, ApiClient) {
        let issued = self
            .admin
            .admin_session_issue(&IssueSessionParams {
                principal: PrincipalRef {
                    kind: PrincipalKind::Ai,
                    id: principal_id.to_string(),
                    display_name: None,
                },
                adapter: "test".to_string(),
                client_name: None,
                tier: Some(tier),
                scope: None,
                ttl_seconds: Some(3600),
                quota: None,
            })
            .expect("issue session");
        let client =
            ApiClient::connect_data(&self.runtime, issued.token.clone()).expect("connect data");
        (issued.session.session_id, issued.token, client)
    }

    pub(crate) fn asset(&mut self, asset_id: &str) -> AssetView {
        self.admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.to_string(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .expect("assets.get")
            .items
            .into_iter()
            .next()
            .and_then(|item| item.asset)
            .expect("asset")
    }
}

pub(crate) fn single_spec() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    }
}

pub(crate) fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

pub(crate) fn solid_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..width * height {
        rgba.extend_from_slice(&color);
    }
    encode_png(width, height, &rgba)
}

pub(crate) fn partial_png(width: u32, height: u32, color: [u8; 4], visible_rows: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for _ in 0..width {
            if y < visible_rows {
                rgba.extend_from_slice(&color);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    encode_png(width, height, &rgba)
}

// ---------------------------------------------------------------------------
// Deterministic visual embedding provider stub
// ---------------------------------------------------------------------------

pub(crate) struct StubServer {
    pub(crate) endpoint: String,
    pub(crate) calls: Arc<Mutex<Vec<Value>>>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) handle: Option<std::thread::JoinHandle<()>>,
}

impl StubServer {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let server_calls = Arc::clone(&calls);
        let server_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let calls = Arc::clone(&server_calls);
                        std::thread::spawn(move || handle_stub_connection(stream, &calls));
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
            stop,
            handle: Some(handle),
        }
    }

    pub(crate) fn calls_with_task(&self, task: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.get("task_kind").and_then(Value::as_str) == Some(task))
            .count()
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

pub(crate) fn handle_stub_connection(mut stream: TcpStream, calls: &Arc<Mutex<Vec<Value>>>) {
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
    calls.lock().unwrap().push(request.clone());
    let task_kind = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let (status, response) = if task_kind == "visual_embedding" {
        let image = request["input"]["image_base64"]
            .as_str()
            .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
            .unwrap_or_default();
        let embedding: Vec<Value> = visual_vector_from_png(&image)
            .into_iter()
            .map(|value| json!((value * 1000.0).round() / 1000.0))
            .collect();
        (200, json!({ "embedding": embedding }))
    } else {
        (400, json!({ "error": "unsupported task" }))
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

pub(crate) fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).ok()?;
    let raw = &buffer[..info.buffer_size()];
    let pixels = (info.width as usize) * (info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw[..pixels * 4].to_vec(),
        png::ColorType::Rgb => {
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

pub(crate) fn configure_visual_provider(ws: &mut Workspace, server: &StubServer, concurrency: u32) {
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-visual".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set provider");
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(concurrency),
            },
            None,
        )
        .expect("set settings");
    ws.admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::VisualEmbedding,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: true,
            },
            None,
        )
        .expect("set policy");
}

pub(crate) fn analyze_visual(ws: &mut Workspace, asset_ids: &[String]) -> JobView {
    let submit = ws
        .admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::VisualEmbedding,
                asset_ids: Some(asset_ids.to_vec()),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("batch submit");
    ws.wait_job(&submit.job_id)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_job_row(
    library: &Path,
    job_id: &str,
    kind: &str,
    status: &str,
    owner_kind: &str,
    owner_session_id: Option<&str>,
    library_visible: bool,
    payload: Value,
    result: Option<Value>,
    job_items: &[(u32, Option<u64>)],
) {
    insert_job_row_with_attempts(
        library,
        job_id,
        kind,
        status,
        owner_kind,
        owner_session_id,
        library_visible,
        payload,
        result,
        0,
        job_items,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_job_row_with_attempts(
    library: &Path,
    job_id: &str,
    kind: &str,
    status: &str,
    owner_kind: &str,
    owner_session_id: Option<&str>,
    library_visible: bool,
    payload: Value,
    result: Option<Value>,
    attempts: i64,
    job_items: &[(u32, Option<u64>)],
) {
    let mut db = open_db(library);
    let tx = db.transaction().expect("db tx");
    let now = "2026-12-23T10:00:00Z";
    tx.execute(
        "INSERT INTO jobs(
            job_id, kind, status, owner_kind, owner_session_id, library_visible,
            progress_completed, progress_total, result_json, error_json, attempts,
            payload_json, created_at, started_at, finished_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, NULL, ?11, ?9, ?10, NULL, NULL, ?10)",
        rusqlite::params![
            job_id,
            kind,
            status,
            owner_kind,
            owner_session_id,
            if library_visible { 1i64 } else { 0i64 },
            job_items.len() as i64,
            result.map(|value| value.to_string()),
            payload.to_string(),
            now,
            attempts,
        ],
    )
    .expect("insert job");
    for (index, unit_id) in job_items {
        tx.execute(
            "INSERT INTO job_items(job_id, item_index, payload_json, status, updated_at, unit_id)
             VALUES (?1, ?2, '{}', 'pending', ?3, ?4)",
            rusqlite::params![job_id, *index as i64, now, unit_id.map(|v| v as i64)],
        )
        .expect("insert job item");
    }
    tx.execute(
        "INSERT INTO job_history(job_id, at, kind, detail_json)
         VALUES (?1, ?2, 'queued', '{}')",
        rusqlite::params![job_id, now],
    )
    .expect("insert job history");
    tx.commit().expect("commit job insert");
}

pub(crate) fn latest_audit_command(ws: &mut Workspace, command: &str) -> bool {
    let db = open_db(&ws.library);
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE command = ?1",
            rusqlite::params![command],
            |row| row.get(0),
        )
        .unwrap_or(0);
    count > 0
}

// ---------------------------------------------------------------------------
// 1. schema v15 & v14 -> v15 migration
// ---------------------------------------------------------------------------

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}
