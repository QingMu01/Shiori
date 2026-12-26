use std::collections::HashSet;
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
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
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

    fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(12);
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
                    "core did not become ready; log: {}",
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

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "condition not reached in time");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn open_db(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

/// Makes scheduler ticks fail before job reconciliation so tests can exercise
/// queued analysis cancellation without racing the background scheduler.
fn pause_analysis_scheduler_ticks(library: &Path) {
    let db = open_db(library);
    db.execute(
        "UPDATE analysis_settings SET timezone = 'invalid' WHERE id = 1",
        [],
    )
    .expect("pause scheduler ticks");
}

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    samples_root: PathBuf,
    proc: Option<CoreProc>,
    admin: ApiClient,
}

impl Workspace {
    fn start() -> Self {
        Self::start_env(&[])
    }

    fn start_env(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        fs::create_dir_all(&samples_root).expect("samples root");
        samples::write_sample_tree(&samples_root).expect("write sample tree");
        let mut envs = vec![("SHIORI_ALLOW_TEST_FAULTS", "1")];
        envs.extend_from_slice(extra_envs);
        let (proc, admin) = CoreProc::start_env(&library, &runtime, &log, &envs);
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

    fn tmp_path(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }

    fn add_import_root(&mut self) -> String {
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

    fn import_items(&mut self, items: Vec<ImportManifestItem>) -> Vec<ImportCommitItemResult> {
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

    fn import_single(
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

    fn import_sample(&mut self, code: SampleCode) -> (String, String) {
        let items = self.import_items(vec![samples::sample_manifest_item(code)]);
        let item = items.into_iter().next().expect("item");
        (
            item.asset_id.expect("asset id"),
            item.version_id.expect("version id"),
        )
    }

    fn wait_job(&mut self, job_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            let job = self
                .admin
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

    fn issue_session(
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

    fn asset(&mut self, asset_id: &str) -> AssetView {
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

fn single_spec() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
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

fn solid_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..width * height {
        rgba.extend_from_slice(&color);
    }
    encode_png(width, height, &rgba)
}

fn partial_png(width: u32, height: u32, color: [u8; 4], visible_rows: u32) -> Vec<u8> {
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

struct StubServer {
    endpoint: String,
    calls: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StubServer {
    fn start() -> Self {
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

    fn calls_with_task(&self, task: &str) -> usize {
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

fn handle_stub_connection(mut stream: TcpStream, calls: &Arc<Mutex<Vec<Value>>>) {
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

fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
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

fn configure_visual_provider(ws: &mut Workspace, server: &StubServer, concurrency: u32) {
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

fn analyze_visual(ws: &mut Workspace, asset_ids: &[String]) -> JobView {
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
fn insert_job_row(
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
    let mut db = open_db(library);
    let tx = db.transaction().expect("db tx");
    let now = "2026-12-23T10:00:00Z";
    tx.execute(
        "INSERT INTO jobs(
            job_id, kind, status, owner_kind, owner_session_id, library_visible,
            progress_completed, progress_total, result_json, error_json, attempts,
            payload_json, created_at, started_at, finished_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, NULL, 0, ?9, ?10, NULL, NULL, ?10)",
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

fn latest_audit_command(ws: &mut Workspace, command: &str) -> bool {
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

#[test]
fn schema_v15_new_library_and_v14_migration() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    let info = ws.admin.server_info().expect("server info");
    assert_eq!(info.library_schema_version, 23);
    {
        let db = open_db(&ws.library);
        for table in ["candidate_sets", "candidate_items", "job_history"] {
            let present: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "table {table}");
        }
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('jobs')
                 WHERE name IN ('cancel_requested_at', 'cancel_reason')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 2);
    }
    let library = ws.library.clone();
    ws.stop();
    // Downgrade the catalog to schema v14 by removing the v15 additions.
    {
        let db = open_db(&library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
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
             DELETE FROM settings WHERE key = \'access_generation\';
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
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade to v14");
    }
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(14);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let runtime = ws.runtime.clone();
    let log = ws.log.clone();
    let (proc, mut admin) = CoreProc::start_env(&library, &runtime, &log, &[]);
    assert_eq!(
        admin.server_info().expect("info").library_schema_version,
        23
    );
    let backups: Vec<String> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(
        backups[0].starts_with("migration-v14-to-v23-"),
        "{backups:?}"
    );
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset after migration")
        .items
        .into_iter()
        .next()
        .and_then(|item| item.asset)
        .expect("asset");
    assert_eq!(asset.current_version_id, version_id);
    proc.stop();
}

// ---------------------------------------------------------------------------
// 2. session.capabilities
// ---------------------------------------------------------------------------

#[test]
fn session_capabilities_per_tier_and_admin() {
    let mut ws = Workspace::start();
    let admin_caps = ws.admin.session_capabilities().expect("admin capabilities");
    assert!(admin_caps.is_admin);
    assert_eq!(admin_caps.effective_tier, None);
    assert!(admin_caps.session.is_none());
    assert_eq!(admin_caps.job_scope.view, JobViewScope::All);
    assert_eq!(admin_caps.job_scope.cancel, JobCancelScope::All);
    assert!(
        admin_caps
            .allowed_methods
            .iter()
            .any(|m| m == "admin.shutdown")
    );
    for method in [
        "session.capabilities",
        "candidates.create",
        "candidates.update_metadata",
        "assets.find_similar",
        "jobs.cancel",
    ] {
        assert!(
            admin_caps.allowed_methods.iter().any(|m| m == method),
            "admin missing {method}"
        );
    }
    assert_eq!(admin_caps.candidate_sets.max_sets, 16);
    assert_eq!(admin_caps.candidate_sets.max_capacity, 200);
    assert_eq!(admin_caps.candidate_sets.default_ttl_seconds, 86400);
    assert_eq!(
        admin_caps.library_id,
        ws.admin.server_info().unwrap().library_id
    );
    let admin_json = serde_json::to_string(&admin_caps).unwrap();
    assert!(!admin_json.contains("shiori_"));

    let (_, _, mut read_only) = ws.issue_session("reader", CapabilityTier::ReadOnly);
    let (_, _, mut meta_write) = ws.issue_session("writer", CapabilityTier::MetadataWrite);
    let (_, _, mut full_write) = ws.issue_session("full", CapabilityTier::FullContentWrite);

    let ro = read_only.session_capabilities().expect("ro caps");
    assert!(!ro.is_admin);
    assert_eq!(ro.effective_tier, Some(CapabilityTier::ReadOnly));
    assert_eq!(ro.job_scope.view, JobViewScope::OwnOrLibraryVisible);
    assert_eq!(ro.job_scope.cancel, JobCancelScope::Own);
    for allowed in [
        "assets.get",
        "assets.search",
        "assets.find_similar",
        "jobs.cancel",
        "candidates.create",
        "candidates.update",
        "candidates.delete",
        "session.capabilities",
    ] {
        assert!(
            ro.allowed_methods.iter().any(|m| m == allowed),
            "ro missing {allowed}"
        );
    }
    for denied in [
        "assets.update_metadata",
        "candidates.update_metadata",
        "assets.trash",
        "assets.import.commit",
        "assets.save_as",
    ] {
        assert!(
            !ro.allowed_methods.iter().any(|m| m == denied),
            "ro leaked {denied}"
        );
    }
    assert!(!ro.allowed_methods.iter().any(|m| m.starts_with("admin.")));

    let mw = meta_write.session_capabilities().expect("mw caps");
    assert!(
        mw.allowed_methods
            .iter()
            .any(|m| m == "assets.update_metadata")
    );
    assert!(
        mw.allowed_methods
            .iter()
            .any(|m| m == "candidates.update_metadata")
    );
    assert!(!mw.allowed_methods.iter().any(|m| m == "assets.trash"));
    assert!(!mw.allowed_methods.iter().any(|m| m == "assets.save_as"));

    let fw = full_write.session_capabilities().expect("fw caps");
    for allowed in [
        "assets.trash",
        "assets.import.commit",
        "assets.save_as",
        "assets.move",
    ] {
        assert!(
            fw.allowed_methods.iter().any(|m| m == allowed),
            "fw missing {allowed}"
        );
    }
    assert!(!fw.allowed_methods.iter().any(|m| m.starts_with("admin.")));
    // Tokens are never part of capabilities.
    let ro_json = serde_json::to_string(&ro).unwrap();
    assert!(!ro_json.contains("shiori_"));
    assert!(!ro_json.contains("token"));
}

// ---------------------------------------------------------------------------
// 3. candidate sets: management, isolation, limits and expiry
// ---------------------------------------------------------------------------

#[test]
fn candidate_sets_management_isolation_limits_and_expiry() {
    let mut ws = Workspace::start();
    let red_a = solid_png(64, 64, [255, 0, 0, 255]);
    let red_b = solid_png(64, 64, [250, 5, 5, 255]);
    let (asset_a, version_a) = ws.import_single("a.png", &red_a, "A", &["red"]);
    let (asset_b, _version_b) = ws.import_single("b.png", &red_b, "B", &["red"]);

    let (_, _, mut alice) = ws.issue_session("alice", CapabilityTier::ReadOnly);
    let (_, _, mut bob) = ws.issue_session("bob", CapabilityTier::ReadOnly);

    // Validation errors.
    let bad_capacity = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            capacity: Some(0),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(bad_capacity.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_capacity.details["field"], json!("capacity"));
    let bad_ttl = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            ttl_seconds: Some(30),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(bad_ttl.details["field"], json!("ttl_seconds"));
    let long_name = "n".repeat(121);
    let bad_name = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            name: Some(long_name),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(bad_name.details["reason"], json!("too_long"));
    let duplicate = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            items: Some(vec![
                CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                },
                CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: Some(version_a.clone()),
                    sequence_name: None,
                    frame_key: None,
                },
            ]),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(
        duplicate.details["reason"],
        json!("duplicate_candidate_item")
    );
    let unknown_frame = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            items: Some(vec![CandidateRefInput {
                asset_id: asset_a.clone(),
                version_id: None,
                sequence_name: None,
                frame_key: Some("f99".to_string()),
            }]),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(unknown_frame.details["reason"], json!("unknown_frame_key"));
    let over_capacity = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            capacity: Some(1),
            items: Some(vec![
                CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                },
                CandidateRefInput {
                    asset_id: asset_b.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                },
            ]),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(over_capacity.details["reason"], json!("capacity_exceeded"));

    // Alice and Bob create different ordered sets.
    let alice_set = alice
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("  alice order  ".to_string()),
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: asset_a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: asset_b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
                ..Default::default()
            },
            Some("create-key-1"),
        )
        .expect("alice create");
    assert_eq!(alice_set.name.as_deref(), Some("alice order"));
    assert_eq!(alice_set.revision, 1);
    assert_eq!(alice_set.capacity, 200);
    assert_eq!(alice_set.count, 2);
    assert_eq!(alice_set.valid_count, 2);
    assert_eq!(alice_set.invalid_count, 0);
    assert_eq!(alice_set.owner_kind, CandidateSetOwnerKind::Session);
    assert_eq!(
        alice_set.owner_session_id.as_deref(),
        Some(alice_set.owner_session_id.as_deref().unwrap())
    );
    assert_eq!(alice_set.items[0].asset_id, asset_a);
    assert_eq!(alice_set.items[1].asset_id, asset_b);
    assert!(alice_set.items[0].available);
    assert_eq!(alice_set.items[0].state, CandidateItemState::Valid);
    assert!(alice_set.items[0].asset.is_none());
    // Idempotent replay returns the same set and does not create another one.
    let replay = alice
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("  alice order  ".to_string()),
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: asset_a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: asset_b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
                ..Default::default()
            },
            Some("create-key-1"),
        )
        .expect("replay create");
    assert_eq!(replay.candidate_set_id, alice_set.candidate_set_id);
    assert_eq!(
        alice
            .candidates_list(&CandidatesListParams::default())
            .unwrap()
            .sets
            .len(),
        1
    );

    let bob_set = bob
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("bob order".to_string()),
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: asset_b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: asset_a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
                ..Default::default()
            },
            None,
        )
        .expect("bob create");
    assert_eq!(bob_set.items[0].asset_id, asset_b);
    assert_eq!(bob_set.items[1].asset_id, asset_a);

    // Ordered retrieval and include_assets.
    let fetched = alice
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            include_assets: Some(true),
        })
        .expect("get");
    assert_eq!(fetched.items.len(), 2);
    assert_eq!(fetched.items[0].asset_id, asset_a);
    let asset_view = fetched.items[0].asset.as_ref().expect("asset included");
    assert_eq!(asset_view.selected_version_id, version_a);
    assert_eq!(
        asset_view.metadata_revision,
        fetched.items[0].metadata_revision
    );
    let fetched_no_assets = alice
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            include_assets: Some(false),
        })
        .expect("get");
    assert!(fetched_no_assets.items[0].asset.is_none());

    // Cross-session access is not_found (including admin visibility).
    for error in [
        expect_api_error(bob.candidates_get(&CandidatesGetParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            include_assets: None,
        })),
        expect_api_error(bob.candidates_update(
            &CandidatesUpdateParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
                ..Default::default()
            },
            None,
        )),
        expect_api_error(bob.candidates_delete(
            &CandidatesDeleteParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
            },
            None,
        )),
        expect_api_error(bob.candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })),
    ] {
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.details["reason"], json!("candidate_set_not_found"));
    }
    assert!(
        bob.candidates_list(&CandidatesListParams::default())
            .unwrap()
            .sets
            .iter()
            .all(|set| set.candidate_set_id != alice_set.candidate_set_id)
    );
    // Admin sees both sets.
    let admin_sets = ws
        .admin
        .candidates_list(&CandidatesListParams::default())
        .unwrap();
    assert_eq!(admin_sets.sets.len(), 2);

    // Update: append, expected_revision conflict, replace ordering and capacity.
    let appended = alice
        .candidates_update(
            &CandidatesUpdateParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
                expected_revision: Some(1),
                capacity: Some(3),
                ttl_seconds: Some(120),
                name: None,
                mode: Some(CandidateUpdateMode::Append),
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: Some(version_a.clone()),
                    sequence_name: None,
                    frame_key: Some("f00".to_string()),
                }]),
            },
            Some("update-key-1"),
        )
        .expect("append");
    assert_eq!(appended.revision, 2);
    assert_eq!(appended.count, 3);
    assert_eq!(appended.capacity, 3);
    let replay_update = alice
        .candidates_update(
            &CandidatesUpdateParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
                expected_revision: Some(1),
                capacity: Some(3),
                ttl_seconds: Some(120),
                name: None,
                mode: Some(CandidateUpdateMode::Append),
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_a.clone(),
                    version_id: Some(version_a.clone()),
                    sequence_name: None,
                    frame_key: Some("f00".to_string()),
                }]),
            },
            Some("update-key-1"),
        )
        .expect("replay update");
    assert_eq!(replay_update.revision, 2);
    assert_eq!(replay_update.count, 3);
    let stale = expect_api_error(alice.candidates_update(
        &CandidatesUpdateParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            expected_revision: Some(1),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(stale.details["current"]["revision"], json!(2));
    let replaced = alice
        .candidates_update(
            &CandidatesUpdateParams {
                candidate_set_id: alice_set.candidate_set_id.clone(),
                expected_revision: Some(2),
                capacity: Some(2),
                mode: Some(CandidateUpdateMode::Replace),
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_b.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("replace");
    assert_eq!(replaced.revision, 3);
    assert_eq!(replaced.count, 1);
    assert_eq!(replaced.items[0].asset_id, asset_b);
    assert_eq!(replaced.capacity, 2);
    let append_duplicate = expect_api_error(alice.candidates_update(
        &CandidatesUpdateParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            expected_revision: Some(3),
            mode: Some(CandidateUpdateMode::Append),
            items: Some(vec![CandidateRefInput {
                asset_id: asset_b.clone(),
                version_id: None,
                sequence_name: None,
                frame_key: None,
            }]),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(
        append_duplicate.details["reason"],
        json!("duplicate_candidate_item")
    );

    // Per-session limit of 16 active sets.
    for index in 0..15 {
        alice
            .candidates_create(
                &CandidatesCreateParams {
                    name: Some(format!("extra-{index}")),
                    ..Default::default()
                },
                None,
            )
            .expect("create extra");
    }
    assert_eq!(
        alice
            .candidates_list(&CandidatesListParams::default())
            .unwrap()
            .sets
            .len(),
        16
    );
    let limit = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            name: Some("overflow".to_string()),
            ..Default::default()
        },
        None,
    ));
    assert_eq!(limit.code, ErrorCode::Conflict);
    assert_eq!(limit.details["reason"], json!("candidate_set_limit"));

    // Lazy expiry: get/update/preview/delete report candidate_set_expired and clean up.
    let expired_get = alice_set.candidate_set_id.clone();
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE candidate_sets SET expires_epoch = 1 WHERE candidate_set_id = ?1",
            rusqlite::params![expired_get],
        )
        .expect("expire set");
    }
    let error = expect_api_error(alice.candidates_get(&CandidatesGetParams {
        candidate_set_id: expired_get.clone(),
        include_assets: None,
    }));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details["reason"], json!("candidate_set_expired"));
    assert_eq!(
        alice
            .candidates_list(&CandidatesListParams::default())
            .unwrap()
            .sets
            .len(),
        15
    );

    // Delete works and is idempotent by key for a fresh set.
    let temp_set = alice
        .candidates_create(&CandidatesCreateParams::default(), None)
        .expect("create temp");
    let deleted = alice
        .candidates_delete(
            &CandidatesDeleteParams {
                candidate_set_id: temp_set.candidate_set_id.clone(),
            },
            Some("delete-key"),
        )
        .expect("delete");
    assert!(deleted.deleted);
    let replay_delete = alice
        .candidates_delete(
            &CandidatesDeleteParams {
                candidate_set_id: temp_set.candidate_set_id.clone(),
            },
            Some("delete-key"),
        )
        .expect("replay delete");
    assert_eq!(replay_delete.candidate_set_id, temp_set.candidate_set_id);
    let gone = expect_api_error(alice.candidates_get(&CandidatesGetParams {
        candidate_set_id: temp_set.candidate_set_id.clone(),
        include_assets: None,
    }));
    assert_eq!(gone.details["reason"], json!("candidate_set_not_found"));
}

// ---------------------------------------------------------------------------
// 4. candidate resolution states, preview and update_metadata writeback
// ---------------------------------------------------------------------------

#[test]
fn candidate_set_resolution_preview_and_writeback() {
    let mut ws = Workspace::start();
    let red = solid_png(64, 64, [255, 0, 0, 255]);
    let blue = solid_png(32, 32, [0, 0, 255, 255]);
    let (asset_id, version_id) = ws.import_single("red.png", &red, "Original", &["red"]);
    fs::write(ws.samples_root.join("blue.png"), &blue).unwrap();
    let (_, _, mut session) = ws.issue_session("writer", CapabilityTier::MetadataWrite);

    let set = session
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("writeback".to_string()),
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_id.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("create set");
    let captured_revision = set.items[0].metadata_revision;
    assert_eq!(captured_revision, 1);

    // Preview uses the captured version and returns a manifest.
    let preview = session
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("preview");
    assert_eq!(preview.state, CandidateItemState::Valid);
    assert_eq!(preview.asset_id, asset_id);
    assert_eq!(preview.version_id, version_id);
    assert_eq!(preview.preview.asset_id, asset_id);
    assert_eq!(preview.preview.version_id, version_id);
    assert_eq!(preview.preview.background, PreviewBackground::Dark);
    assert_eq!(preview.preview.frames.len(), 1);
    assert_eq!(preview.preview.frames[0].frame_key, "f00");

    // Valid writeback succeeds, bumps the revision and writes audit under the new command.
    let updated = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Renamed".to_string()),
                        ..Default::default()
                    },
                }],
            },
            Some("cand-update-key"),
        )
        .expect("update metadata");
    assert_eq!(updated.success_count, 1);
    assert_eq!(updated.status, BatchStatus::Succeeded);
    assert_eq!(updated.items[0].index, 0);
    assert_eq!(updated.items[0].asset_id, asset_id);
    assert!(updated.items[0].ok);
    assert!(updated.items[0].applied);
    assert_eq!(updated.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(updated.items[0].changed_fields, vec!["title".to_string()]);
    assert_eq!(updated.items[0].metadata_revision, Some(2));
    assert_eq!(
        updated.items[0]
            .metadata
            .as_ref()
            .unwrap()
            .fields
            .title
            .as_deref(),
        Some("Renamed")
    );
    assert!(latest_audit_command(&mut ws, "candidates.update_metadata"));
    // Same idempotency key replays without incrementing again.
    let replay = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Renamed".to_string()),
                        ..Default::default()
                    },
                }],
            },
            Some("cand-update-key"),
        )
        .expect("replay update metadata");
    assert_eq!(replay.items[0].metadata_revision, Some(2));
    assert_eq!(ws.asset(&asset_id).metadata_revision, 2);

    // Captured revision is now stale.
    let stale = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Stale".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("stale response");
    assert_eq!(stale.failure_count, 1);
    assert!(!stale.items[0].ok);
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleRevision
    );
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().details["current"]["metadata_revision"],
        json!(2)
    );

    // Dry run reports would_update; atomic batch aborts without writing.
    let fresh = session
        .candidates_create(
            &CandidatesCreateParams {
                items: Some(vec![CandidateRefInput {
                    asset_id: asset_id.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("fresh set");
    let dry = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: fresh.candidate_set_id.clone(),
                dry_run: Some(true),
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("dry summary".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("dry run");
    assert!(dry.dry_run);
    assert_eq!(dry.items[0].status, UpdateMetadataItemStatus::WouldUpdate);
    assert_eq!(ws.asset(&asset_id).metadata_revision, 2);

    let atomic_err = expect_api_error(session.candidates_update_metadata(
        &CandidatesUpdateMetadataParams {
            candidate_set_id: fresh.candidate_set_id.clone(),
            dry_run: None,
            atomic: Some(true),
            approval_id: None,
            items: vec![
                CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("atomic summary".to_string()),
                        ..Default::default()
                    },
                },
                CandidateUpdateMetadataItem {
                    index: 9,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("bad index".to_string()),
                        ..Default::default()
                    },
                },
            ],
        },
        None,
    ));
    assert_eq!(atomic_err.code, ErrorCode::Conflict);
    assert_eq!(atomic_err.details["reason"], json!("atomic_batch_aborted"));
    assert_eq!(ws.asset(&asset_id).metadata_revision, 2);

    // Restricted field write requires approval and binds the captured item.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let restricted = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: fresh.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("needs approval".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("restricted response");
    let restricted_error = restricted.items[0].error.as_ref().expect("error");
    assert_eq!(restricted_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        restricted_error.details["reason"],
        json!("field_restricted")
    );
    assert_eq!(restricted_error.details["approval_required"], json!(true));
    let approval_id = restricted_error.details["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    let approval = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get approval");
    assert_eq!(approval.action, "assets.update_metadata");
    assert_eq!(approval.status, ApprovalStatus::Pending);
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: Some("ok".to_string()),
            },
            None,
        )
        .expect("approve");
    let approved_result = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: fresh.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: Some(approval_id.clone()),
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("needs approval".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("approved update");
    assert_eq!(approved_result.success_count, 1);
    assert_eq!(approved_result.items[0].metadata_revision, Some(3));
    assert_eq!(
        ws.admin
            .admin_approval_get(&ApprovalGetParams { approval_id })
            .unwrap()
            .status,
        ApprovalStatus::Consumed
    );
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Open,
                allowed_kinds: Some(vec![]),
            },
            None,
        )
        .expect("reopen notes");

    // Version change: state, preview hint and writeback rejection.
    let red_now = ws.asset(&asset_id);
    assert_eq!(red_now.version.version_id, version_id);
    let root_id = ws.add_import_root();
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: version_id.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "blue.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace content");
    let current = ws.asset(&asset_id);
    let current_version = current.current_version_id.clone();
    assert_ne!(current_version, version_id);

    let changed = session
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: set.candidate_set_id.clone(),
            include_assets: None,
        })
        .expect("get changed");
    assert_eq!(changed.items[0].state, CandidateItemState::VersionChanged);
    assert_eq!(
        changed.items[0].state_reason.as_deref(),
        Some("version_changed")
    );
    assert_eq!(
        changed.items[0].current_version_id.as_deref(),
        Some(current_version.as_str())
    );
    assert_eq!(
        changed.items[0].current_metadata_revision,
        Some(current.metadata_revision)
    );
    assert!(!changed.items[0].available);
    assert!(
        changed.items[0]
            .hint
            .as_deref()
            .unwrap()
            .contains(&current_version)
    );
    assert_eq!(changed.valid_count, 0);
    assert_eq!(changed.invalid_count, 1);

    let changed_preview = session
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("changed preview");
    assert_eq!(changed_preview.state, CandidateItemState::VersionChanged);
    assert_eq!(changed_preview.version_id, version_id);
    assert_eq!(changed_preview.preview.version_id, version_id);
    assert_eq!(
        changed_preview.current_version_id.as_deref(),
        Some(current_version.as_str())
    );
    assert!(changed_preview.hint.is_some());

    let stale_version = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Stale version".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("stale version response");
    let error = stale_version.items[0].error.as_ref().expect("error");
    assert_eq!(error.code, ErrorCode::StaleVersion);
    assert_eq!(error.details["current_version_id"], json!(current_version));
    assert_eq!(error.details["state"], json!("version_changed"));
    assert!(error.details.contains_key("hint"));

    // Trashed state and preview.
    let current_now = ws.asset(&asset_id);
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: Some(current_now.current_version_id.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let trashed = session
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: set.candidate_set_id.clone(),
            include_assets: None,
        })
        .expect("get trashed");
    assert_eq!(trashed.items[0].state, CandidateItemState::Trashed);
    assert_eq!(
        trashed.items[0].state_reason.as_deref(),
        Some("asset_trashed")
    );
    let trashed_preview = session
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("trashed preview");
    assert_eq!(trashed_preview.state, CandidateItemState::Trashed);
    assert_eq!(trashed_preview.preview.version_id, version_id);
    let trashed_update = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Trashed".to_string()),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("trashed update response");
    let trashed_error = trashed_update.items[0].error.as_ref().unwrap();
    assert_eq!(trashed_error.code, ErrorCode::Conflict);
    assert_eq!(trashed_error.details["reason"], json!("asset_not_active"));

    // Missing index is a per-item failure; preview of a missing item is not_found.
    let missing_preview = expect_api_error(session.candidates_preview(&CandidatesPreviewParams {
        candidate_set_id: set.candidate_set_id.clone(),
        index: 5,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(missing_preview.code, ErrorCode::NotFound);
    assert_eq!(
        missing_preview.details["reason"],
        json!("candidate_item_not_found")
    );

    ws.admin
        .assets_restore(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore");
}

// ---------------------------------------------------------------------------
// 5. find_similar
// ---------------------------------------------------------------------------

#[test]
fn find_similar_visual_search_and_no_index_errors() {
    let mut ws = Workspace::start();
    let server = StubServer::start();
    let red = solid_png(64, 64, [255, 0, 0, 255]);
    let similar = solid_png(64, 64, [250, 5, 5, 255]);
    let partial = partial_png(64, 64, [255, 0, 0, 255], 32);
    let blue = solid_png(32, 32, [0, 0, 255, 255]);
    let near_a = solid_png(64, 64, [250, 0, 0, 255]);
    let near_b = solid_png(64, 64, [249, 0, 0, 255]);
    let near_meta = Some(MetadataFields {
        title: Some("near pair".to_string()),
        tags: vec!["near".to_string()],
        ..MetadataFields::default()
    });
    let (ref_id, ref_version) = ws.import_single("ref.png", &red, "Reference", &["red"]);
    let (similar_id, _) = ws.import_single("similar.png", &similar, "Similar red", &["red"]);
    let (partial_id, _) = ws.import_single("partial.png", &partial, "Partial red", &["red"]);
    let (blue_id, blue_version) = ws.import_single("blue.png", &blue, "Blue", &["blue"]);
    // An identical source copy (same bytes as the reference).
    let copy_path = ws.samples_root.join("copy/ref_copy.png");
    fs::create_dir_all(copy_path.parent().unwrap()).unwrap();
    fs::write(&copy_path, &red).unwrap();
    let (copy_id, _) = {
        let items = ws.import_items(vec![ImportManifestItem {
            source: "copy/ref_copy.png".to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some("Same source copy".to_string()),
                tags: vec!["red".to_string()],
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: Some(single_spec()),
        }]);
        let item = items.into_iter().next().unwrap();
        (item.asset_id.unwrap(), item.version_id.unwrap())
    };
    // Near-duplicate pair with identical metadata and different blobs.
    let near_a_path = ws.samples_root.join("near/near_a.png");
    let near_b_path = ws.samples_root.join("near/near_b.png");
    fs::create_dir_all(near_a_path.parent().unwrap()).unwrap();
    fs::write(&near_a_path, &near_a).unwrap();
    fs::write(&near_b_path, &near_b).unwrap();
    let near_items = ws.import_items(vec![
        ImportManifestItem {
            source: "near/near_a.png".to_string(),
            files: None,
            metadata: near_meta.clone(),
            placement: None,
            frame_structure: Some(single_spec()),
        },
        ImportManifestItem {
            source: "near/near_b.png".to_string(),
            files: None,
            metadata: near_meta,
            placement: None,
            frame_structure: Some(single_spec()),
        },
    ]);
    let near_ids: Vec<String> = near_items
        .into_iter()
        .map(|item| item.asset_id.unwrap())
        .collect();
    let (atlas_id, _) = ws.import_sample(SampleCode::A);

    // Before any provider is configured the query fails with a stable conflict.
    let no_provider = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(ref_id.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(no_provider.code, ErrorCode::Conflict);
    assert_eq!(
        no_provider.details["reason"],
        json!("visual_provider_unavailable")
    );
    assert!(no_provider.details.contains_key("hint"));

    configure_visual_provider(&mut ws, &server, 2);
    // Provider configured but no vectors indexed yet.
    let no_index = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(ref_id.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(no_index.code, ErrorCode::Conflict);
    assert_eq!(no_index.details["reason"], json!("visual_index_missing"));

    let analyze_ids = vec![
        ref_id.clone(),
        similar_id.clone(),
        partial_id.clone(),
        blue_id.clone(),
        copy_id.clone(),
        near_ids[0].clone(),
        near_ids[1].clone(),
        atlas_id.clone(),
    ];
    let job = analyze_visual(&mut ws, &analyze_ids);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let calls_after_batch = server.calls_with_task("visual_embedding");
    assert!(calls_after_batch >= 8);

    let reference = FindSimilarReference {
        asset_id: Some(ref_id.clone()),
        version_id: None,
        sequence_name: None,
        frame_key: None,
        candidate_set_id: None,
        index: None,
        track_id: None,
        time_ms: None,
    };
    let result = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("find similar");
    // Read-only: no provider calls were made during the query.
    assert_eq!(
        server.calls_with_task("visual_embedding"),
        calls_after_batch
    );
    assert_eq!(result.reference.asset_id, ref_id);
    assert_eq!(result.reference.version_id, ref_version);
    assert_eq!(result.reference.frames, vec!["f00".to_string()]);
    assert!(
        result
            .retrieval
            .modes_used
            .contains(&RetrievalMode::VisualVector)
    );
    assert!(result.retrieval.coverage.visual_vector_indexed >= 8);
    let ids: HashSet<String> = result
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert!(!ids.contains(&ref_id));
    assert!(
        !ids.contains(&copy_id),
        "identical source excluded by default"
    );
    assert!(ids.contains(&similar_id));
    assert!(ids.contains(&partial_id));
    assert!(ids.contains(&blue_id));
    // Near-duplicate pair collapsed into one card carrying the merge reason.
    let near_cards: Vec<&SearchCard> = result
        .items
        .iter()
        .filter(|card| near_ids.contains(&card.asset_id))
        .collect();
    assert_eq!(near_cards.len(), 1, "near duplicates must collapse");
    assert!(near_cards[0].reasons.iter().any(|reason| {
        reason.kind == HitReasonKind::Derived
            && reason.field == "near_duplicates"
            && reason.detail.contains("merged 1")
    }));
    // Deterministic ordering: similarity descending, asset_id ascending on ties.
    for pair in result.items.windows(2) {
        let left = pair[0].similar_reference.as_ref().unwrap();
        let right = pair[1].similar_reference.as_ref().unwrap();
        assert!(
            left.similarity > right.similarity
                || (left.similarity == right.similarity && pair[0].asset_id <= pair[1].asset_id),
            "ordering violated: {:?} vs {:?}",
            (left.similarity, &pair[0].asset_id),
            (right.similarity, &pair[1].asset_id)
        );
    }
    let blue_card = result
        .items
        .iter()
        .find(|card| card.asset_id == blue_id)
        .unwrap();
    let partial_card = result
        .items
        .iter()
        .find(|card| card.asset_id == partial_id)
        .unwrap();
    let similar_card = result
        .items
        .iter()
        .find(|card| card.asset_id == similar_id)
        .unwrap();
    assert!(
        similar_card.similar_reference.as_ref().unwrap().similarity
            >= partial_card.similar_reference.as_ref().unwrap().similarity
    );
    assert!(
        partial_card.similar_reference.as_ref().unwrap().similarity
            > blue_card.similar_reference.as_ref().unwrap().similarity
    );
    for card in &result.items {
        let reason = &card.reasons[0];
        assert_eq!(reason.kind, HitReasonKind::Similar);
        let matched = card.similar_reference.as_ref().unwrap();
        assert_eq!(matched.reference_asset_id, ref_id);
        assert_eq!(matched.reference_version_id, ref_version);
        assert_eq!(matched.reference_frame_key.as_deref(), Some("f00"));
        assert!(reason.detail.contains(&ref_id));
        assert!(reason.detail.contains(&ref_version));
    }

    // exclude_same_asset=false includes the reference asset.
    let with_self = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: None,
            cursor: None,
        })
        .expect("with self");
    assert!(with_self.items.iter().any(|card| card.asset_id == ref_id));
    let self_card = with_self
        .items
        .iter()
        .find(|card| card.asset_id == ref_id)
        .unwrap();
    assert!((self_card.similar_reference.as_ref().unwrap().similarity - 1.0).abs() < 1e-6);

    // include_identical_sources=true includes the identical source copy.
    let with_identical = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: Some(true),
            cursor: None,
        })
        .expect("with identical");
    assert!(
        with_identical
            .items
            .iter()
            .any(|card| card.asset_id == copy_id)
    );

    // Filters apply before Top-K.
    let filtered = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: Some(SearchFilters {
                tags: Some(vec!["red".to_string()]),
                ..Default::default()
            }),
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("filtered");
    assert!(!filtered.items.iter().any(|card| card.asset_id == blue_id));
    let width_filtered = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(20),
            filters: Some(SearchFilters {
                width: Some(32),
                ..Default::default()
            }),
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("width filtered");
    assert_eq!(width_filtered.items.len(), 1);
    assert_eq!(width_filtered.items[0].asset_id, blue_id);
    assert_eq!(width_filtered.items[0].version_id, blue_version);

    // Frame granularity, with reference frame selection.
    let frame_result = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(atlas_id.clone()),
                version_id: None,
                sequence_name: Some("default".to_string()),
                frame_key: Some("f02".to_string()),
                candidate_set_id: None,
                index: None,
                track_id: None,
                time_ms: None,
            },
            granularity: Some(FindSimilarGranularity::Frame),
            limit: Some(10),
            filters: None,
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: None,
            cursor: None,
        })
        .expect("frame similar");
    assert_eq!(frame_result.reference.frame_key.as_deref(), Some("f02"));
    assert_eq!(frame_result.reference.frames, vec!["f02".to_string()]);
    assert_eq!(frame_result.reference.sequence.as_deref(), Some("default"));
    assert!(!frame_result.items.is_empty());
    for (index, card) in frame_result.items.iter().enumerate() {
        assert_eq!(card.result_level, Some(SearchResultLevel::Frame));
        assert!(card.frame_key.is_some());
        let matched = card.similar_reference.as_ref().unwrap();
        assert_eq!(matched.reference_frame_key.as_deref(), Some("f02"));
        if index > 0 {
            let prev = frame_result.items[index - 1]
                .similar_reference
                .as_ref()
                .unwrap();
            let current = matched;
            assert!(
                prev.similarity > current.similarity
                    || (prev.similarity == current.similarity
                        && frame_result.items[index - 1].asset_id <= card.asset_id)
            );
        }
    }
    // The reference frame itself should be a top hit when same asset is allowed.
    assert!(
        frame_result
            .items
            .iter()
            .any(|card| { card.asset_id == atlas_id && card.frame_key.as_deref() == Some("f02") })
    );

    // Inline numbered preview on similar cards.
    let previewed = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(1),
            filters: None,
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::ContactSheet,
                background: Some(PreviewBackground::Dark),
                inline: Some(true),
                columns: Some(2),
                max_size: None,
            }),
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("previewed similar");
    assert_eq!(previewed.items.len(), 1);
    assert!(previewed.items[0].preview_ref.is_some());
    let inline = previewed.items[0]
        .inline_preview
        .as_ref()
        .expect("inline preview");
    assert_eq!(inline.preview.asset_id, previewed.items[0].asset_id);
    assert_eq!(inline.preview.version_id, previewed.items[0].version_id);
    assert_eq!(inline.preview.background, PreviewBackground::Dark);
    assert_eq!(inline.preview.frames[0].label, 1);

    // Cursor pagination and tamper rejection.
    let page1 = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(1),
            filters: None,
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: None,
            cursor: None,
        })
        .expect("page1");
    assert!(page1.has_more);
    let cursor = page1.next_cursor.clone().expect("cursor");
    let page2 = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: Some(1),
            filters: None,
            preview: None,
            exclude_same_asset: Some(false),
            include_identical_sources: None,
            cursor: Some(cursor.clone()),
        })
        .expect("page2");
    assert_ne!(page1.items[0].asset_id, page2.items[0].asset_id);
    let tampered = format!("{}x", cursor.trim_end_matches('='));
    let invalid_cursor = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: reference.clone(),
        granularity: None,
        limit: Some(1),
        filters: None,
        preview: None,
        exclude_same_asset: Some(false),
        include_identical_sources: None,
        cursor: Some(tampered),
    }));
    assert_eq!(invalid_cursor.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_cursor.details["reason"], json!("invalid_cursor"));
    let mismatched = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: reference.clone(),
        granularity: None,
        limit: Some(2),
        filters: None,
        preview: None,
        exclude_same_asset: Some(false),
        include_identical_sources: None,
        cursor: Some(cursor.clone()),
    }));
    assert_eq!(mismatched.details["reason"], json!("invalid_cursor"));

    // Candidate set reference carries state/hints and still uses the captured version.
    let (_, _, mut session) = ws.issue_session("similar-user", CapabilityTier::ReadOnly);
    let set = session
        .candidates_create(
            &CandidatesCreateParams {
                items: Some(vec![CandidateRefInput {
                    asset_id: ref_id.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("candidate set");
    let from_candidate = session
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: None,
                version_id: None,
                sequence_name: None,
                frame_key: None,
                candidate_set_id: Some(set.candidate_set_id.clone()),
                index: Some(0),
                track_id: None,
                time_ms: None,
            },
            granularity: None,
            limit: Some(5),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("candidate similar");
    assert_eq!(from_candidate.reference.asset_id, ref_id);
    assert_eq!(from_candidate.reference.version_id, ref_version);
    assert_eq!(
        from_candidate.reference.candidate_set_id.as_deref(),
        Some(set.candidate_set_id.as_str())
    );
    assert_eq!(from_candidate.reference.candidate_index, Some(0));
    assert_eq!(
        from_candidate.reference.candidate_state,
        Some(CandidateItemState::Valid)
    );
    assert!(!from_candidate.items.is_empty());
    // Another session cannot use the candidate set as reference.
    let (_, _, mut other) = ws.issue_session("other-user", CapabilityTier::ReadOnly);
    let cross = expect_api_error(other.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some(set.candidate_set_id.clone()),
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(cross.code, ErrorCode::NotFound);

    // After replacing the reference asset content, the candidate reference reports version_changed
    // while the query still uses the captured version's vector space.
    let root_id = ws.add_import_root();
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: ref_id.clone(),
                expected_version: ref_version.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "blue.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace reference content");
    let changed_ref = session
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: None,
                version_id: None,
                sequence_name: None,
                frame_key: None,
                candidate_set_id: Some(set.candidate_set_id),
                index: Some(0),
                track_id: None,
                time_ms: None,
            },
            granularity: None,
            limit: Some(5),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("changed candidate reference");
    assert_eq!(changed_ref.reference.version_id, ref_version);
    assert_eq!(
        changed_ref.reference.candidate_state,
        Some(CandidateItemState::VersionChanged)
    );
    assert_eq!(
        changed_ref.reference.state_reason.as_deref(),
        Some("version_changed")
    );
    assert!(changed_ref.reference.hint.is_some());
    assert!(!changed_ref.items.is_empty());
    // Invalid reference shape is rejected.
    let bad_reference = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(ref_id),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some("x".to_string()),
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(bad_reference.details["reason"], json!("invalid_reference"));
}

// ---------------------------------------------------------------------------
// 6. jobs.cancel & job_history
// ---------------------------------------------------------------------------

#[test]
fn jobs_cancel_queued_terminal_visibility_and_running_export() {
    let gate_tmp = tempfile::tempdir().expect("gate tempdir");
    let gate_dir = gate_tmp.path().join("export-gate");
    let gate_env = gate_dir.to_string_lossy().into_owned();
    let mut ws = Workspace::start_env(&[
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str()),
    ]);
    pause_analysis_scheduler_ticks(&ws.library);
    let (asset_id, _) = ws.import_sample(SampleCode::D);
    let (session_a_id, _, mut session_a) = ws.issue_session("cancel-a", CapabilityTier::ReadOnly);
    let (session_b_id, _, _session_b) = ws.issue_session("cancel-b", CapabilityTier::ReadOnly);

    // Blocker export keeps the worker busy while a queued job is cancelled.
    let target_dir = ws.tmp_path("export-blocker");
    fs::create_dir_all(&target_dir).unwrap();
    let blocker = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("blocker".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("submit blocker");
    wait_until(Duration::from_secs(5), || {
        ws.admin
            .jobs_get(&GetJobParams {
                job_id: blocker.job_id.clone(),
            })
            .map(|job| job.status == JobStatus::Running)
            .unwrap_or(false)
    });

    // Insert a queued session-owned job directly while the worker is busy.
    let queued_job_id = "018f4c2a-0000-7000-8000-000000000501";
    insert_job_row(
        &ws.library,
        queued_job_id,
        "export_assets",
        "queued",
        "session",
        Some(&session_a_id),
        false,
        json!({}),
        None,
        &[(0, None)],
    );
    let cancelled = session_a
        .jobs_cancel(&CancelJobParams {
            job_id: queued_job_id.to_string(),
            reason: Some("no longer needed".to_string()),
        })
        .expect("cancel queued");
    assert_eq!(cancelled.previous_status, JobStatus::Queued);
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    assert_eq!(cancelled.cancel_outcome, JobCancelOutcome::Cancelled);
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.reason.as_deref(), Some("no longer needed"));
    assert!(cancelled.published_outputs.is_empty());
    let view = session_a
        .jobs_get(&GetJobParams {
            job_id: queued_job_id.to_string(),
        })
        .expect("job view");
    assert_eq!(view.status, JobStatus::Cancelled);
    assert_eq!(view.cancel_reason.as_deref(), Some("no longer needed"));
    let kinds: Vec<&str> = view
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert_eq!(kinds, vec!["queued", "cancelled"]);
    let again = session_a
        .jobs_cancel(&CancelJobParams {
            job_id: queued_job_id.to_string(),
            reason: None,
        })
        .expect("cancel again");
    assert_eq!(again.cancel_outcome, JobCancelOutcome::AlreadyCancelled);
    assert_eq!(again.status, JobStatus::Cancelled);
    assert!(again.cancelled);
    assert_eq!(again.previous_status, JobStatus::Cancelled);

    // Queued analysis job cancels its queued units without dispatching them.
    let analysis_job_id = "018f4c2a-0000-7000-8000-000000000502";
    let unit_asset = asset_id.clone();
    let unit_version = ws.asset(&asset_id).current_version_id.clone();
    insert_job_row(
        &ws.library,
        analysis_job_id,
        "analysis_batch",
        "queued",
        "session",
        Some(&session_a_id),
        false,
        json!({ "task_kind": "visual_embedding", "reused_count": 0 }),
        None,
        &[(0, Some(1))],
    );
    {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest, trigger,
                status, wait_reason, attempts, job_id, created_at, updated_at
             ) VALUES ('visual_embedding', ?1, ?2, 'f00', ?3, 'manual',
                       'queued', NULL, 0, ?4, ?5, ?5)",
            rusqlite::params![
                unit_asset,
                unit_version,
                "0".repeat(64),
                analysis_job_id,
                "2026-12-23T10:00:00Z",
            ],
        )
        .expect("insert analysis unit");
    }
    let cancelled_analysis = session_a
        .jobs_cancel(&CancelJobParams {
            job_id: analysis_job_id.to_string(),
            reason: Some("stop".to_string()),
        })
        .expect("cancel queued analysis");
    assert_eq!(
        cancelled_analysis.cancel_outcome,
        JobCancelOutcome::Cancelled
    );
    {
        let db = open_db(&ws.library);
        let (status, error_json): (String, Option<String>) = db
            .query_row(
                "SELECT status, error_json FROM analysis_units WHERE job_id = ?1",
                rusqlite::params![analysis_job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "skipped");
        assert!(error_json.unwrap().contains("job_cancelled"));
    }

    // Visibility: visible admin-owned job is out_of_scope, hidden other session job not_found.
    let admin_visible_job = "018f4c2a-0000-7000-8000-000000000503";
    insert_job_row(
        &ws.library,
        admin_visible_job,
        "export_assets",
        "succeeded",
        "admin",
        None,
        true,
        json!({}),
        None,
        &[],
    );
    let out_of_scope = expect_api_error(session_a.jobs_cancel(&CancelJobParams {
        job_id: admin_visible_job.to_string(),
        reason: None,
    }));
    assert_eq!(out_of_scope.code, ErrorCode::OutOfScope);
    assert_eq!(out_of_scope.details["reason"], json!("job_not_owned"));
    let hidden_other_job = "018f4c2a-0000-7000-8000-000000000504";
    insert_job_row(
        &ws.library,
        hidden_other_job,
        "export_assets",
        "succeeded",
        "session",
        Some(&session_b_id),
        false,
        json!({}),
        None,
        &[],
    );
    let hidden = expect_api_error(session_a.jobs_cancel(&CancelJobParams {
        job_id: hidden_other_job.to_string(),
        reason: None,
    }));
    assert_eq!(hidden.code, ErrorCode::NotFound);
    let missing = expect_api_error(session_a.jobs_cancel(&CancelJobParams {
        job_id: "018f4c2a-0000-7000-8000-0000000005ff".to_string(),
        reason: None,
    }));
    assert_eq!(missing.code, ErrorCode::NotFound);

    let blocker_gate = gate_dir.join(&blocker.job_id);
    fs::create_dir_all(&blocker_gate).expect("create export gate dir");
    fs::write(blocker_gate.join("release-1"), b"release").expect("release export gate");
    // Wait for the blocker export to finish; terminal jobs return published outputs.
    let blocker_done = ws.wait_job(&blocker.job_id);
    assert_eq!(
        blocker_done.status,
        JobStatus::Succeeded,
        "{blocker_done:?}"
    );
    let blocker_history: Vec<&str> = blocker_done
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert_eq!(blocker_history, vec!["queued", "started", "succeeded"]);
    let terminal = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: blocker.job_id.clone(),
            reason: None,
        })
        .expect("cancel terminal");
    assert_eq!(terminal.cancel_outcome, JobCancelOutcome::AlreadyTerminal);
    assert_eq!(terminal.previous_status, JobStatus::Succeeded);
    assert_eq!(terminal.status, JobStatus::Succeeded);
    assert!(!terminal.cancelled);
    assert_eq!(terminal.published_outputs.len(), 1);
    assert_eq!(terminal.published_outputs[0].kind, "delivery");
    assert_eq!(terminal.published_outputs[0].id, blocker.delivery_id);
    // Published output is preserved.
    assert!(target_dir.join("blocker").join("manifest.json").exists());
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: blocker.delivery_id.clone(),
            include_manifest: Some(false),
        })
        .expect("delivery after terminal cancel");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);

    // Running export cancellation: request stops the job before publishing.
    let run_target = ws.tmp_path("export-cancel-target");
    fs::create_dir_all(&run_target).unwrap();
    let running = session_a
        .assets_export(
            &ExportParams {
                target_dir: run_target.to_string_lossy().into_owned(),
                relative_dir: Some("cancelled".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("submit running export");
    wait_until(Duration::from_secs(5), || {
        session_a
            .jobs_get(&GetJobParams {
                job_id: running.job_id.clone(),
            })
            .map(|job| job.status == JobStatus::Running)
            .unwrap_or(false)
    });
    let request = session_a
        .jobs_cancel(&CancelJobParams {
            job_id: running.job_id.clone(),
            reason: Some("abort".to_string()),
        })
        .expect("cancel running");
    assert_eq!(request.cancel_outcome, JobCancelOutcome::CancelRequested);
    assert_eq!(request.status, JobStatus::Running);
    assert!(!request.cancelled);
    let running_gate = gate_dir.join(&running.job_id);
    fs::create_dir_all(&running_gate).expect("create export gate dir");
    fs::write(running_gate.join("release-1"), b"release").expect("release export gate");
    let cancelled_running = ws.wait_job(&running.job_id);
    assert_eq!(
        cancelled_running.status,
        JobStatus::Cancelled,
        "{cancelled_running:?}"
    );
    assert!(cancelled_running.cancel_requested_at.is_some());
    assert_eq!(cancelled_running.cancel_reason.as_deref(), Some("abort"));
    let run_kinds: Vec<&str> = cancelled_running
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert!(run_kinds.contains(&"cancel_requested"));
    assert!(run_kinds.contains(&"cancelled"));
    assert!(!run_target.join("cancelled").exists());
    let cancelled_delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: running.delivery_id.clone(),
            include_manifest: Some(false),
        })
        .expect("cancelled delivery");
    assert_eq!(cancelled_delivery.delivery.status, DeliveryStatus::Failed);
    assert!(
        cancelled_delivery
            .delivery
            .error
            .as_ref()
            .map(|error| error.details.get("reason") == Some(&json!("job_cancelled")))
            .unwrap_or(false)
    );
}

#[test]
fn jobs_cancel_running_analysis_cooperative_stop() {
    let mut ws = Workspace::start_env(&[
        ("SHIORI_TEST_ANALYSIS_DISPATCH_DELAY_MS", "900"),
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
    ]);
    let server = StubServer::start();
    let (asset_id, _) = ws.import_sample(SampleCode::A);
    configure_visual_provider(&mut ws, &server, 1);
    let submit = ws
        .admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::VisualEmbedding,
                asset_ids: Some(vec![asset_id.clone()]),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("submit batch");
    // Wait until one unit is running and the job is marked running (scheduler
    // dispatch delay holds it there).
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&ws.library);
        let running: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE job_id = ?1 AND status = 'running'",
                rusqlite::params![submit.job_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let job_running: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE job_id = ?1 AND status = 'running'",
                rusqlite::params![submit.job_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        running >= 1 && job_running == 1
    });
    let cancel = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: submit.job_id.clone(),
            reason: Some("stop analysis".to_string()),
        })
        .expect("cancel analysis");
    assert_eq!(cancel.cancel_outcome, JobCancelOutcome::CancelRequested);
    assert!(!cancel.cancelled);
    let finished = ws.wait_job(&submit.job_id);
    assert_eq!(finished.status, JobStatus::Cancelled, "{finished:?}");
    let kinds: Vec<&str> = finished
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert!(kinds.contains(&"cancel_requested"));
    assert!(kinds.contains(&"cancelled"));
    // Queued units were cancelled without dispatch; only the in-flight call ran.
    {
        let db = open_db(&ws.library);
        let skipped: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_units
                 WHERE job_id = ?1 AND status = 'skipped'
                   AND error_json LIKE '%job_cancelled%'",
                rusqlite::params![submit.job_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(skipped >= 1, "queued units must be skipped");
    }
    let calls = server.calls_with_task("visual_embedding");
    assert!(calls >= 1, "in-flight call should settle");
    assert!(calls < 7, "queued frames must not be dispatched: {calls}");
}

#[test]
fn job_history_records_retry_on_restart_recovery() {
    let mut ws = Workspace::start();
    let job_id = "018f4c2a-0000-7000-8000-000000000601";
    insert_job_row(
        &ws.library,
        job_id,
        "save_as",
        "running",
        "admin",
        None,
        true,
        json!({}),
        None,
        &[(0, None)],
    );
    ws.stop();
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE jobs SET started_at = '2026-12-23T10:00:00Z', attempts = 1 WHERE job_id = ?1",
            rusqlite::params![job_id],
        )
        .unwrap();
    }
    let (proc, mut admin) = CoreProc::start_env(
        &ws.library,
        &ws.runtime,
        &ws.log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let job = loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("job view");
        if job.status.is_terminal() {
            break job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job:?}");
        std::thread::sleep(Duration::from_millis(30));
    };
    let kinds: Vec<&str> = job
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert!(kinds.contains(&"retry"), "retry history missing: {kinds:?}");
    assert!(
        kinds.contains(&"started"),
        "started history missing: {kinds:?}"
    );
    assert!(
        kinds.contains(&"failed") || kinds.contains(&"succeeded"),
        "terminal history missing: {kinds:?}"
    );
    let interrupted_retry = job
        .history
        .iter()
        .find(|entry| {
            entry.kind == "retry" && entry.detail.get("reason") == Some(&json!("interrupted"))
        })
        .expect("interrupted retry history");
    assert_eq!(interrupted_retry.detail["attempt"], json!(1));
    assert_eq!(interrupted_retry.detail["error_code"], json!("internal"));
    let first_started = job
        .history
        .iter()
        .find(|entry| entry.kind == "started")
        .expect("started history");
    assert_eq!(first_started.detail["attempt"], json!(2));
    proc.stop();
}

#[test]
fn analysis_job_started_history_records_real_attempt() {
    let mut ws = Workspace::start();
    let job_id = "018f4c2a-0000-7000-8000-000000000602";
    insert_job_row(
        &ws.library,
        job_id,
        "analysis_batch",
        "queued",
        "admin",
        None,
        true,
        json!({ "task_kind": "visual_embedding", "reused_count": 0 }),
        None,
        &[],
    );
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE jobs SET attempts = 2 WHERE job_id = ?1",
            rusqlite::params![job_id],
        )
        .unwrap();
    }
    let job = ws.wait_job(job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let started = job
        .history
        .iter()
        .find(|entry| entry.kind == "started")
        .expect("started history");
    assert_eq!(started.detail["attempt"], json!(3));
}

#[test]
fn candidate_update_metadata_idempotency_and_prerequisite_order() {
    let mut ws = Workspace::start();
    let red = solid_png(32, 32, [200, 0, 0, 255]);
    let green = solid_png(32, 32, [0, 200, 0, 255]);
    let (asset_a, _) = ws.import_single("red.png", &red, "Red", &["red"]);
    let (asset_b, _) = ws.import_single("green.png", &green, "Green", &["green"]);
    let (_, _, mut session) = ws.issue_session("candidate-idem", CapabilityTier::MetadataWrite);

    let create_set = |session: &mut ApiClient, items: Vec<CandidateRefInput>| {
        session
            .candidates_create(
                &CandidatesCreateParams {
                    items: Some(items),
                    ..Default::default()
                },
                None,
            )
            .expect("create set")
    };
    let item_for = |asset_id: &str| CandidateRefInput {
        asset_id: asset_id.to_string(),
        version_id: None,
        sequence_name: None,
        frame_key: None,
    };
    let update_params = |set_id: &str, title: &str| CandidatesUpdateMetadataParams {
        candidate_set_id: set_id.to_string(),
        dry_run: None,
        atomic: None,
        approval_id: None,
        items: vec![CandidateUpdateMetadataItem {
            index: 0,
            mode: None,
            patch: MetadataPatch {
                title: Some(title.to_string()),
                ..Default::default()
            },
        }],
    };

    // Successful writeback, then delete the set: same-key replay still returns
    // the stored result; same key with different params is a conflict.
    let set = create_set(&mut session, vec![item_for(&asset_a)]);
    let params = update_params(&set.candidate_set_id, "Renamed");
    let first = session
        .candidates_update_metadata(&params, Some("cand-idem-delete"))
        .expect("first update");
    assert_eq!(first.success_count, 1);
    assert_eq!(ws.asset(&asset_a).metadata_revision, 2);
    session
        .candidates_delete(
            &CandidatesDeleteParams {
                candidate_set_id: set.candidate_set_id.clone(),
            },
            None,
        )
        .expect("delete set");
    let replay_after_delete = session
        .candidates_update_metadata(&params, Some("cand-idem-delete"))
        .expect("replay after delete");
    assert_eq!(replay_after_delete, first);
    assert_eq!(ws.asset(&asset_a).metadata_revision, 2);
    let different = update_params(&set.candidate_set_id, "Different");
    let conflict =
        expect_api_error(session.candidates_update_metadata(&different, Some("cand-idem-delete")));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );

    // Expired and lazily deleted set: same-key replay still returns the stored
    // result.
    let set2 = create_set(&mut session, vec![item_for(&asset_b)]);
    let params2 = update_params(&set2.candidate_set_id, "Expiring");
    let write2 = session
        .candidates_update_metadata(&params2, Some("cand-idem-expire"))
        .expect("write before expiry");
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE candidate_sets SET expires_epoch = 1 WHERE candidate_set_id = ?1",
            rusqlite::params![set2.candidate_set_id],
        )
        .unwrap();
    }
    let expired = expect_api_error(session.candidates_get(&CandidatesGetParams {
        candidate_set_id: set2.candidate_set_id.clone(),
        include_assets: None,
    }));
    assert_eq!(expired.code, ErrorCode::NotFound);
    assert_eq!(expired.details["reason"], json!("candidate_set_expired"));
    let replay_after_expiry = session
        .candidates_update_metadata(&params2, Some("cand-idem-expire"))
        .expect("replay after expiry");
    assert_eq!(replay_after_expiry, write2);

    // Approval replay returns the stored result without re-consuming or
    // rejecting the already consumed approval.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let set3 = create_set(&mut session, vec![item_for(&asset_a)]);
    let approval_params = CandidatesUpdateMetadataParams {
        candidate_set_id: set3.candidate_set_id.clone(),
        dry_run: None,
        atomic: None,
        approval_id: None,
        items: vec![CandidateUpdateMetadataItem {
            index: 0,
            mode: None,
            patch: MetadataPatch {
                notes: Some("approved note".to_string()),
                ..Default::default()
            },
        }],
    };
    let restricted = session
        .candidates_update_metadata(&approval_params, None)
        .expect("restricted response");
    let approval_id = restricted.items[0]
        .error
        .as_ref()
        .and_then(|error| error.details.get("approval_id"))
        .and_then(Value::as_str)
        .expect("approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve");
    let approved_params = CandidatesUpdateMetadataParams {
        approval_id: Some(approval_id.clone()),
        ..approval_params
    };
    let approved = session
        .candidates_update_metadata(&approved_params, Some("cand-idem-approval"))
        .expect("approved update");
    assert_eq!(approved.success_count, 1);
    let revision_after_approval = ws.asset(&asset_a).metadata_revision;
    let approval_replay = session
        .candidates_update_metadata(&approved_params, Some("cand-idem-approval"))
        .expect("approval replay");
    assert_eq!(approval_replay, approved);
    assert_eq!(
        ws.asset(&asset_a).metadata_revision,
        revision_after_approval
    );
    assert_eq!(
        ws.admin
            .admin_approval_get(&ApprovalGetParams { approval_id })
            .unwrap()
            .status,
        ApprovalStatus::Consumed
    );
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Open,
                allowed_kinds: Some(vec![]),
            },
            None,
        )
        .expect("reopen notes");

    // Invalid patch/self-relation errors precede candidate state errors.
    let set4 = create_set(&mut session, vec![item_for(&asset_b)]);
    let b_view = ws.asset(&asset_b);
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_b.clone(),
                    expected_version: Some(b_view.current_version_id.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash b");
    let self_relation = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set4.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        relations_add: Some(vec![RelationRef {
                            kind: RelationKind::References,
                            asset_id: asset_b.clone(),
                        }]),
                        ..Default::default()
                    },
                }],
            },
            None,
        )
        .expect("self relation response");
    assert_eq!(self_relation.failure_count, 1);
    let error = self_relation.items[0]
        .error
        .as_ref()
        .expect("self relation error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("relations"));
    assert_eq!(error.details["reason"], json!("self_relation"));
    let mut bad_patch = MetadataPatch::default();
    bad_patch
        .unknown
        .insert("bogus_field".to_string(), json!("value"));
    let unknown_field = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set4.candidate_set_id,
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: bad_patch,
                }],
            },
            None,
        )
        .expect("unknown patch field response");
    let error = unknown_field.items[0].error.as_ref().expect("patch error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("bogus_field"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));

    // Version-changed state also lets an invalid patch win.
    let set5 = create_set(&mut session, vec![item_for(&asset_a)]);
    let a_view = ws.asset(&asset_a);
    let root_id = ws.add_import_root();
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_a.clone(),
                expected_version: a_view.current_version_id.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "green.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace content");
    let mut bad_patch = MetadataPatch::default();
    bad_patch
        .unknown
        .insert("bogus_field".to_string(), json!("value"));
    let version_changed_patch = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: set5.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: bad_patch,
                }],
            },
            None,
        )
        .expect("version changed invalid patch");
    let error = version_changed_patch.items[0]
        .error
        .as_ref()
        .expect("patch error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("bogus_field"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));

    // Set visibility/ownership precedes envelope/approval validation.
    let (_, _, mut other) = ws.issue_session("candidate-other", CapabilityTier::MetadataWrite);
    let valid_patch = MetadataPatch {
        title: Some("Other".to_string()),
        ..Default::default()
    };
    let two_items = CandidatesUpdateMetadataParams {
        candidate_set_id: set5.candidate_set_id.clone(),
        dry_run: None,
        atomic: None,
        approval_id: Some("missing-approval".to_string()),
        items: vec![
            CandidateUpdateMetadataItem {
                index: 0,
                mode: None,
                patch: valid_patch.clone(),
            },
            CandidateUpdateMetadataItem {
                index: 0,
                mode: None,
                patch: valid_patch,
            },
        ],
    };
    let hidden = expect_api_error(other.candidates_update_metadata(&two_items, None));
    assert_eq!(hidden.code, ErrorCode::NotFound);
    assert_eq!(hidden.details["reason"], json!("candidate_set_not_found"));
}

#[test]
fn find_similar_reference_shape_errors_are_uniform() {
    let mut ws = Workspace::start();
    let cases = [
        FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: Some(String::new()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some("set".to_string()),
            index: None,
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some(String::new()),
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: Some("asset".to_string()),
            version_id: Some(String::new()),
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        FindSimilarReference {
            asset_id: Some("asset".to_string()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some("set".to_string()),
            index: Some(0),
            track_id: None,
            time_ms: None,
        },
    ];
    for reference in cases {
        let error = expect_api_error(ws.admin.assets_find_similar(&FindSimilarParams {
            reference: reference.clone(),
            granularity: None,
            limit: None,
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{reference:?}");
        assert_eq!(error.details["field"], json!("reference"), "{reference:?}");
        assert_eq!(
            error.details["reason"],
            json!("invalid_reference"),
            "{reference:?}"
        );
    }
}

#[test]
fn candidate_update_metadata_respects_session_max_batch_size() {
    let mut ws = Workspace::start();
    let red = solid_png(32, 32, [200, 0, 0, 255]);
    let green = solid_png(32, 32, [0, 200, 0, 255]);
    let (asset_a, _) = ws.import_single("quota-red.png", &red, "Quota Red", &["red"]);
    let (asset_b, _) = ws.import_single("quota-green.png", &green, "Quota Green", &["green"]);
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "quota-writer".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: Some(SessionQuota {
                max_batch_size: Some(1),
                ..Default::default()
            }),
        })
        .expect("issue quota session");
    let mut session =
        ApiClient::connect_data(&ws.runtime, issued.token.clone()).expect("connect data");
    let set = session
        .candidates_create(
            &CandidatesCreateParams {
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: asset_a,
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: asset_b,
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
                ..Default::default()
            },
            None,
        )
        .expect("create set");
    let error = expect_api_error(session.candidates_update_metadata(
        &CandidatesUpdateMetadataParams {
            candidate_set_id: set.candidate_set_id,
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![
                CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("One".to_string()),
                        ..Default::default()
                    },
                },
                CandidateUpdateMetadataItem {
                    index: 1,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Two".to_string()),
                        ..Default::default()
                    },
                },
            ],
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::RateLimited);
    assert_eq!(error.details["limit"], json!("max_batch_size"));
    assert_eq!(error.details["retry_after_ms"], json!(0));
}

#[test]
fn jobs_cancel_running_import_preserves_partial_outputs() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_BLOB_FINALIZE_DELAY_MS", "600")]);
    let root_id = ws.add_import_root();
    for (name, color) in [
        ("c1.png", [210, 10, 10, 255]),
        ("c2.png", [10, 210, 10, 255]),
        ("c3.png", [10, 10, 210, 255]),
    ] {
        fs::write(ws.samples_root.join(name), solid_png(32, 32, color)).unwrap();
    }
    let (_, _, mut session) = ws.issue_session("import-cancel", CapabilityTier::FullContentWrite);
    let items: Vec<ImportManifestItem> = ["c1.png", "c2.png", "c3.png"]
        .iter()
        .enumerate()
        .map(|(index, source)| ImportManifestItem {
            source: (*source).to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some(format!("Cancel import {index}")),
                tags: vec!["cancel".to_string()],
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: Some(single_spec()),
        })
        .collect();
    let plan = session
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
    assert_eq!(plan.failure_count, 0, "{plan:?}");
    let commit = session
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit import");
    let job_id = commit.job_id.clone();
    wait_until(Duration::from_secs(10), || {
        let db = open_db(&ws.library);
        let succeeded: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status = 'succeeded'",
                rusqlite::params![job_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        succeeded >= 1
    });
    let cancel = session
        .jobs_cancel(&CancelJobParams {
            job_id: job_id.clone(),
            reason: Some("stop import".to_string()),
        })
        .expect("cancel running import");
    assert_eq!(cancel.cancel_outcome, JobCancelOutcome::CancelRequested);
    let finished = ws.wait_job(&job_id);
    assert_eq!(finished.status, JobStatus::Cancelled, "{finished:?}");
    assert_eq!(finished.progress.completed, finished.progress.total);
    let history_kinds: Vec<&str> = finished
        .history
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect();
    assert!(history_kinds.contains(&"queued"));
    assert!(history_kinds.contains(&"started"));
    assert!(history_kinds.contains(&"cancel_requested"));
    assert!(history_kinds.contains(&"cancelled"));

    let mut succeeded_items = Vec::new();
    {
        let db = open_db(&ws.library);
        let mut statement = db
            .prepare(
                "SELECT item_index, status, result_json FROM job_items
                 WHERE job_id = ?1 ORDER BY item_index",
            )
            .unwrap();
        let rows: Vec<(i64, String, Option<String>)> = statement
            .query_map(rusqlite::params![job_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 3);
        for (_index, status, result_json) in rows {
            assert_ne!(status, "pending");
            let result_json = result_json.expect("item result present");
            let item: ImportCommitItemResult =
                serde_json::from_str(&result_json).expect("import item result");
            if status == "succeeded" {
                assert!(item.ok);
                succeeded_items.push(item.asset_id.clone().expect("asset id"));
            } else {
                assert_eq!(status, "failed");
                assert!(!item.ok);
                let error = item.error.as_ref().expect("item error");
                assert_eq!(error.details["reason"], json!("job_cancelled"));
            }
        }
    }
    assert!(!succeeded_items.is_empty());
    let import_result = match finished.result.as_ref().expect("job result") {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert_eq!(import_result.items.len(), 3);
    assert_eq!(import_result.success_count as usize, succeeded_items.len());
    assert_eq!(import_result.failure_count, 3 - import_result.success_count);
    assert!(import_result.failure_count >= 1);
    for asset_id in &succeeded_items {
        assert_eq!(ws.asset(asset_id).asset_id, *asset_id);
    }
    let again = session
        .jobs_cancel(&CancelJobParams {
            job_id,
            reason: None,
        })
        .expect("cancel finished import");
    assert_eq!(again.cancel_outcome, JobCancelOutcome::AlreadyCancelled);
    assert_eq!(again.published_outputs.len(), succeeded_items.len());
    let mut published_ids: Vec<String> = again
        .published_outputs
        .iter()
        .map(|output| output.id.clone())
        .collect();
    published_ids.sort();
    let mut expected_ids = succeeded_items.clone();
    expected_ids.sort();
    assert_eq!(published_ids, expected_ids);
    assert!(
        again
            .published_outputs
            .iter()
            .all(|output| output.kind == "asset")
    );
}

#[test]
fn jobs_cancel_queued_save_as_import_and_analysis_cleanup() {
    let gate_tmp = tempfile::tempdir().expect("gate tempdir");
    let gate_dir = gate_tmp.path().join("export-gate");
    let gate_env = gate_dir.to_string_lossy().into_owned();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str())]);
    pause_analysis_scheduler_ticks(&ws.library);
    let (asset_id, version_id) = ws.import_sample(SampleCode::D);
    let target_dir = ws.tmp_path("cancel-queue-blocker");
    fs::create_dir_all(&target_dir).unwrap();
    let blocker = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("blocker".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("submit blocker");
    wait_until(Duration::from_secs(5), || {
        ws.admin
            .jobs_get(&GetJobParams {
                job_id: blocker.job_id.clone(),
            })
            .map(|job| job.status == JobStatus::Running)
            .unwrap_or(false)
    });

    // Queued save_as: pending item becomes failed, no result summary.
    let save_job = "018f4c2a-0000-7000-8000-000000000511";
    insert_job_row(
        &ws.library,
        save_job,
        "save_as",
        "queued",
        "admin",
        None,
        true,
        json!({}),
        None,
        &[(0, None)],
    );
    let cancelled_save = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: save_job.to_string(),
            reason: Some("cancel save".to_string()),
        })
        .expect("cancel queued save_as");
    assert_eq!(cancelled_save.cancel_outcome, JobCancelOutcome::Cancelled);
    assert!(cancelled_save.published_outputs.is_empty());
    let save_view = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: save_job.to_string(),
        })
        .expect("save job view");
    assert_eq!(save_view.status, JobStatus::Cancelled);
    assert_eq!(
        save_view
            .history
            .iter()
            .map(|entry| entry.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["queued", "cancelled"]
    );
    {
        let db = open_db(&ws.library);
        let (status, result_json): (String, Option<String>) = db
            .query_row(
                "SELECT status, result_json FROM job_items
                 WHERE job_id = ?1 AND item_index = 0",
                rusqlite::params![save_job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "failed");
        assert!(result_json.unwrap().contains("job_cancelled"));
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM job_items WHERE job_id = ?1 AND status = 'pending'",
                rusqlite::params![save_job],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 0);
    }
    let save_again = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: save_job.to_string(),
            reason: None,
        })
        .expect("cancel save again");
    assert_eq!(
        save_again.cancel_outcome,
        JobCancelOutcome::AlreadyCancelled
    );
    assert!(save_again.published_outputs.is_empty());

    // Queued import with one prior success: pending becomes failed and the
    // stored summary/new cancel response exposes the published asset.
    let import_job = "018f4c2a-0000-7000-8000-000000000512";
    insert_job_row(
        &ws.library,
        import_job,
        "import_commit",
        "queued",
        "admin",
        None,
        true,
        json!({ "draft_id": "draft-cancel" }),
        None,
        &[(0, None), (1, None)],
    );
    {
        let db = open_db(&ws.library);
        let succeeded_item = ImportCommitItemResult {
            index: 0,
            source: "done.png".to_string(),
            ok: true,
            asset_id: Some(asset_id.clone()),
            version_id: Some(version_id.clone()),
            error: None,
        };
        db.execute(
            "UPDATE job_items
             SET status = 'succeeded', result_json = ?1, asset_id = ?2, payload_json = ?3
             WHERE job_id = ?4 AND item_index = 0",
            rusqlite::params![
                serde_json::to_string(&succeeded_item).unwrap(),
                asset_id,
                json!({ "source": "done.png" }).to_string(),
                import_job,
            ],
        )
        .unwrap();
        db.execute(
            "UPDATE job_items SET payload_json = ?1
             WHERE job_id = ?2 AND item_index = 1",
            rusqlite::params![json!({ "source": "pending.png" }).to_string(), import_job,],
        )
        .unwrap();
    }
    let cancelled_import = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: import_job.to_string(),
            reason: Some("cancel import".to_string()),
        })
        .expect("cancel queued import");
    assert_eq!(cancelled_import.cancel_outcome, JobCancelOutcome::Cancelled);
    assert!(cancelled_import.published_outputs.is_empty());
    let import_view = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: import_job.to_string(),
        })
        .expect("import job view");
    assert_eq!(import_view.status, JobStatus::Cancelled);
    assert_eq!(import_view.progress.completed, 2);
    let import_result = match import_view.result.as_ref().expect("import result") {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert_eq!(import_result.success_count, 1);
    assert_eq!(import_result.failure_count, 1);
    assert_eq!(import_result.items.len(), 2);
    assert_eq!(
        import_result.items[0].asset_id.as_deref(),
        Some(asset_id.as_str())
    );
    let failed_item = &import_result.items[1];
    assert!(!failed_item.ok);
    assert_eq!(failed_item.source, "pending.png");
    assert_eq!(
        failed_item.error.as_ref().unwrap().details["reason"],
        json!("job_cancelled")
    );
    let import_again = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: import_job.to_string(),
            reason: None,
        })
        .expect("cancel import again");
    assert_eq!(
        import_again.cancel_outcome,
        JobCancelOutcome::AlreadyCancelled
    );
    assert_eq!(import_again.published_outputs.len(), 1);
    assert_eq!(import_again.published_outputs[0].kind, "asset");
    assert_eq!(import_again.published_outputs[0].id, asset_id);

    // Queued analysis: units skipped, pending item failed, summary preserved.
    let analysis_job = "018f4c2a-0000-7000-8000-000000000513";
    insert_job_row(
        &ws.library,
        analysis_job,
        "analysis_batch",
        "queued",
        "admin",
        None,
        true,
        json!({ "task_kind": "visual_embedding", "reused_count": 0 }),
        None,
        &[(0, Some(7))],
    );
    {
        let db = open_db(&ws.library);
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest, trigger,
                status, wait_reason, attempts, job_id, created_at, updated_at
             ) VALUES ('visual_embedding', ?1, ?2, 'f00', ?3, 'manual',
                       'queued', NULL, 0, ?4, ?5, ?5)",
            rusqlite::params![
                asset_id,
                version_id,
                "0".repeat(64),
                analysis_job,
                "2026-12-23T10:00:00Z",
            ],
        )
        .unwrap();
    }
    let cancelled_analysis = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: analysis_job.to_string(),
            reason: Some("cancel analysis".to_string()),
        })
        .expect("cancel queued analysis");
    assert_eq!(
        cancelled_analysis.cancel_outcome,
        JobCancelOutcome::Cancelled
    );
    assert!(cancelled_analysis.published_outputs.is_empty());
    let analysis_view = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: analysis_job.to_string(),
        })
        .expect("analysis job view");
    assert_eq!(analysis_view.status, JobStatus::Cancelled);
    assert_eq!(analysis_view.progress.completed, 1);
    let analysis_result = match analysis_view.result.as_ref().expect("analysis result") {
        JobResult::AnalysisBatch(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert_eq!(analysis_result.counts.total, 1);
    assert_eq!(analysis_result.counts.succeeded, 0);
    assert_eq!(analysis_result.counts.failed, 1);
    {
        let db = open_db(&ws.library);
        let (status, result_json): (String, Option<String>) = db
            .query_row(
                "SELECT status, result_json FROM job_items
                 WHERE job_id = ?1 AND item_index = 0",
                rusqlite::params![analysis_job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "failed");
        let parsed: Value = serde_json::from_str(&result_json.unwrap()).unwrap();
        assert_eq!(parsed["status"], json!("failed"));
        assert_eq!(parsed["error"]["reason"], json!("job_cancelled"));
        let unit_status: String = db
            .query_row(
                "SELECT status FROM analysis_units WHERE job_id = ?1",
                rusqlite::params![analysis_job],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unit_status, "skipped");
    }
    assert_eq!(
        analysis_view
            .history
            .iter()
            .map(|entry| entry.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["queued", "cancelled"]
    );
    let analysis_again = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: analysis_job.to_string(),
            reason: None,
        })
        .expect("cancel analysis again");
    assert_eq!(
        analysis_again.cancel_outcome,
        JobCancelOutcome::AlreadyCancelled
    );
    assert_eq!(analysis_again.published_outputs.len(), 1);
    assert_eq!(analysis_again.published_outputs[0].kind, "analysis_results");
    assert!(
        analysis_again.published_outputs[0]
            .summary
            .contains("failed=1")
    );

    let blocker_gate = gate_dir.join(&blocker.job_id);
    fs::create_dir_all(&blocker_gate).expect("create export gate dir");
    fs::write(blocker_gate.join("release-1"), b"release").expect("release export gate");
    let blocker_done = ws.wait_job(&blocker.job_id);
    assert_eq!(blocker_done.status, JobStatus::Succeeded);
}

#[test]
fn save_as_cancel_cleans_staging_and_closes_item() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_BLOB_FINALIZE_DELAY_MS", "800")]);
    let (asset_id, _) = ws.import_sample(SampleCode::A);
    let submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::All),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: None,
                }),
                placement: Some(Placement {
                    path: "/saved/cancel-staging".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("submit save_as");
    let job_id = submit.job_id.clone();
    let derived_dir = ws
        .library
        .join("derived")
        .join("jobs")
        .join("save_as")
        .join(&job_id);
    wait_until(Duration::from_secs(10), || {
        fs::read_dir(&derived_dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false)
    });
    let cancel = ws
        .admin
        .jobs_cancel(&CancelJobParams {
            job_id: job_id.clone(),
            reason: Some("cancel save_as".to_string()),
        })
        .expect("cancel save_as");
    assert_eq!(cancel.cancel_outcome, JobCancelOutcome::CancelRequested);
    let finished = ws.wait_job(&job_id);
    assert_eq!(finished.status, JobStatus::Cancelled, "{finished:?}");
    assert!(
        !derived_dir.exists(),
        "save_as staging directory must be removed on cancel"
    );
    {
        let db = open_db(&ws.library);
        let (status, result_json): (String, Option<String>) = db
            .query_row(
                "SELECT status, result_json FROM job_items
                 WHERE job_id = ?1 AND item_index = 0",
                rusqlite::params![job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "failed");
        assert!(result_json.unwrap().contains("job_cancelled"));
    }
}
