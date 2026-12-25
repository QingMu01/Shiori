use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use shiori_core::test_support::{SeedAssetSpec, seed_imported_asset};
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
    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
        let file = File::create(log).expect("create core log");
        let err_file = file.try_clone().expect("clone log file");
        let child = Command::new(core_bin())
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file))
            .spawn()
            .expect("spawn shiori-core");
        let mut proc = Self {
            child,
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        };
        let client = proc.wait_ready();
        (proc, client)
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

#[derive(Clone, Debug, Default)]
enum StubBehavior {
    #[default]
    Auto,
    Json(Value),
}

#[derive(Default)]
struct StubConfig {
    calls: Vec<Value>,
    behavior: StubBehavior,
}

struct StubServer {
    endpoint: String,
    config: Arc<Mutex<StubConfig>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    calls: Arc<AtomicUsize>,
}

impl StubServer {
    fn start() -> Self {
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

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn calls(&self) -> Vec<Value> {
        self.config.lock().unwrap().calls.clone()
    }

    fn set_json(&self, value: Value) {
        self.config.lock().unwrap().behavior = StubBehavior::Json(value);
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

fn handle_stub_connection(
    mut stream: TcpStream,
    config: &Arc<Mutex<StubConfig>>,
    calls: &Arc<AtomicUsize>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut chunk = [0u8; 65536];
    let mut header_end = None;
    let mut content_length = 0usize;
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
    let body = &raw[end..end + content_length.min(raw.len().saturating_sub(end))];
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return;
    };
    let task_kind = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    calls.fetch_add(1, Ordering::SeqCst);
    let behavior = {
        let mut state = config.lock().unwrap();
        state.calls.push(request.clone());
        state.behavior.clone()
    };
    let response = match behavior {
        StubBehavior::Json(value) => value,
        StubBehavior::Auto => match task_kind.as_str() {
            "semantic_analysis" => {
                let frame_keys: Vec<String> = request["input"]["frame_manifest"]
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
                // A local label on a later sheet must refer to the frame on that sheet.
                let peak = frame_keys
                    .iter()
                    .position(|key| key == "f128")
                    .map_or(999, |index| index + 1);
                json!({
                    "summary": "银白能量上升",
                    "description": "银白能量由下向上展开",
                    "tags": ["银白", "语义标记"],
                    "applicable_scenes": ["角色脚下"],
                    "stage_hints": {
                        "start_frame": "f000",
                        "peak_frame": peak,
                        "fade_frame": "f255"
                    },
                    "confidence": 0.8,
                    "frames_seen": frame_keys,
                })
            }
            "text_embedding" => json!({ "embedding": [0.1, 0.2, 0.3, 0.4] }),
            "visual_embedding" => json!({ "embedding": [0.5, 0.6, 0.7] }),
            _ => json!({ "error": "unknown task" }),
        },
    };
    let body_bytes = serde_json::to_vec(&response).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body_bytes);
    let _ = stream.flush();
}

fn write_grid_png(path: &Path, width: u32, height: u32) {
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height {
        for x in 0..width {
            let index = ((y as usize) * width as usize + x as usize) * 4;
            rgba[index] = (x % 256) as u8;
            rgba[index + 1] = (y % 256) as u8;
            rgba[index + 2] = ((x / 64 + y / 64) % 256) as u8;
            rgba[index + 3] = 255;
        }
    }
    let file = File::create(path).expect("create grid png");
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(&rgba).expect("png data");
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
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn wait_until<T>(label: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = f() {
            return value;
        }
        assert!(Instant::now() < deadline, "timeout waiting for {label}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn configure_provider(
    admin: &mut ApiClient,
    endpoint: &str,
    version: &str,
    cost: u64,
    services: Vec<TaskKind>,
) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: endpoint.to_string(),
                model: "stub-model".to_string(),
                version: version.to_string(),
                capabilities: services,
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

fn set_settings(admin: &mut ApiClient, budget: u64, concurrency: u32) {
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(budget),
                max_concurrency: Some(concurrency),
            },
            None,
        )
        .expect("settings");
}

fn set_semantic_policy(admin: &mut ApiClient) {
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::SemanticAnalysis,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: true,
            },
            None,
        )
        .expect("semantic policy");
}

fn import_manifest(
    admin: &mut ApiClient,
    root: &Path,
    items: Vec<ImportManifestItem>,
) -> HashMap<String, (String, String)> {
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("test".to_string()),
            },
            None,
        )
        .expect("add root")
        .root
        .root_id;
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items },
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
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit import")
        .job_id;
    let job = wait_job(admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "import job: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("import result") else {
        panic!("expected import_commit result");
    };
    result
        .items
        .into_iter()
        .filter_map(|item| Some((item.source, (item.asset_id?, item.version_id?))))
        .collect()
}

fn search(admin: &mut ApiClient, query: &str) -> SearchResult {
    admin
        .assets_search(&SearchParams {
            query: Some(query.to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search")
}

fn wait_search_ready(admin: &mut ApiClient) {
    wait_until("search index covered", || {
        let result = search(admin, "角色脚下");
        (result.retrieval.coverage.lexical_indexed >= 1).then_some(())
    });
}

fn assert_manifest_matches_segment(call: &Value, target_total: usize) -> Vec<u32> {
    let input = call.get("input").and_then(Value::as_object).expect("input");
    let segment = input
        .get("segment")
        .and_then(Value::as_object)
        .expect("segment metadata");
    let indices: Vec<u32> = segment
        .get("frame_indices")
        .and_then(Value::as_array)
        .expect("frame_indices")
        .iter()
        .map(|value| value.as_u64().expect("index") as u32)
        .collect();
    assert_eq!(
        segment.get("total_frames").and_then(Value::as_u64),
        Some(target_total as u64)
    );
    let manifest = input
        .get("frame_manifest")
        .and_then(Value::as_array)
        .expect("frame_manifest");
    assert!(!manifest.is_empty());
    assert!(manifest.len() <= 64, "manifest must not exceed 64 entries");
    assert_eq!(manifest.len(), indices.len());
    for (position, entry) in manifest.iter().enumerate() {
        assert_eq!(entry["index"].as_u64(), Some(position as u64));
        assert_eq!(entry["label"].as_u64(), Some(position as u64 + 1));
        assert!(
            entry["frame_key"]
                .as_str()
                .is_some_and(|key| !key.is_empty())
        );
    }
    let width = input["width"].as_u64().expect("width");
    let height = input["height"].as_u64().expect("height");
    assert!(width > 0 && height > 0);
    assert!(width <= 8192 && height <= 8192, "preview dimension limit");
    assert!(width * height <= 16_777_216, "preview pixel limit");
    assert!(
        input["image_base64"]
            .as_str()
            .is_some_and(|text| text.len() > 20)
    );
    indices
}

fn seed_workspace() -> (TempDir, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    (tmp, library, runtime, log)
}

#[test]
fn long_sequence_semantic_segments_budget_restart_and_search() {
    let (tmp, library, runtime, log) = seed_workspace();
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).expect("root");
    let source = root.join("long_grid.png");
    write_grid_png(&source, 2048, 2048);
    let frames: Vec<String> = (0..256).map(|index| format!("f{index:03}")).collect();
    let metadata = MetadataFields {
        title: Some("Long Burst".to_string()),
        summary: Some("long sequence source metadata".to_string()),
        tags: vec!["long".to_string()],
        ..MetadataFields::default()
    };
    let frame_structure = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: 16,
            rows: 16,
            origin: [0, 0],
            cell: [128, 128],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: frames.clone(),
            fps: Some(12.0),
            frame_durations_ms: None,
            loop_play: true,
            pivot: None,
        }]),
    };
    let seeded = seed_imported_asset(
        &library,
        &SeedAssetSpec {
            source_path: &source,
            source_name: "long_grid.png",
            frame_structure: &frame_structure,
            metadata: &metadata,
        },
    )
    .expect("seed long sequence asset");
    let asset_id = seeded.asset_id.clone();
    let version_id = seeded.version_id.clone();

    let server = StubServer::start();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    configure_provider(
        &mut admin,
        &server.endpoint,
        "1",
        3,
        vec![TaskKind::SemanticAnalysis],
    );
    set_settings(&mut admin, 6, 1);
    set_semantic_policy(&mut admin);
    wait_search_ready(&mut admin);

    let scope = AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: Some(vec![asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };
    let preview = admin.analysis_batch_preview(&scope).expect("preview");
    assert_eq!(preview.eligible_assets, 1);
    assert_eq!(preview.pending_units, 5);
    assert_eq!(preview.estimated_calls, 5);
    assert_eq!(preview.estimated_cost_cents, 15);

    // Budget allows exactly two calls; the third segment waits for budget.
    let submit = admin.analysis_batch_submit(&scope, None).expect("submit");
    assert_eq!(submit.unit_count, 5);
    let job = wait_job(&mut admin, &submit.job_id);
    assert!(
        matches!(job.status, JobStatus::Partial | JobStatus::Failed),
        "budget limited job: {job:?}"
    );
    let Some(JobResult::AnalysisBatch(result)) = &job.result else {
        panic!("expected analysis_batch result");
    };
    assert_eq!(result.counts.total, 5);
    assert_eq!(result.counts.succeeded, 2);
    assert_eq!(result.counts.waiting, 3);
    assert_eq!(server.call_count(), 2, "exactly two provider calls");

    let calls = server.calls();
    let first_keys = assert_manifest_matches_segment(&calls[0], 256);
    let second_keys = assert_manifest_matches_segment(&calls[1], 256);
    assert_eq!(calls[0]["unit"]["unit_kind"], json!("segment"));
    assert_eq!(calls[0]["unit"]["frame_key"], json!("seg:0000"));
    assert_eq!(calls[1]["unit"]["unit_kind"], json!("segment"));
    assert_eq!(calls[1]["unit"]["frame_key"], json!("seg:0001"));
    assert_eq!(calls[0]["input"]["segment"]["index"], json!(0));
    assert_eq!(calls[0]["input"]["segment"]["count"], json!(5));
    assert_eq!(
        calls[0]["input"]["segment"]["kind"],
        json!("representative")
    );
    assert_eq!(calls[0]["input"]["preview_kind"], json!("contact_sheet"));
    assert_eq!(first_keys.len(), 16);
    assert_eq!(first_keys.first(), Some(&0));
    assert_eq!(first_keys.last(), Some(&255));
    assert_eq!(calls[1]["input"]["segment"]["index"], json!(1));
    assert_eq!(calls[1]["input"]["segment"]["count"], json!(5));
    assert_eq!(calls[1]["input"]["segment"]["kind"], json!("range"));
    assert_eq!(second_keys.len(), 64);
    assert_eq!(calls[1]["input"]["preview_kind"], json!("contact_sheet"));
    for call in &calls {
        assert_eq!(call["task_kind"], json!("semantic_analysis"));
        assert_eq!(call["input"]["input_digest"], call["unit"]["input_digest"]);
        assert_eq!(call["input"]["segment"]["total_frames"], json!(256));
        assert!(call["input"]["frame_manifest"].as_array().unwrap().len() <= 64);
    }
    assert_eq!(
        calls[0]["input"]["segment"]["frame_indices"]
            .as_array()
            .unwrap()
            .len(),
        16
    );

    let usage = admin
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage");
    assert_eq!(usage.spent_cents, 6);
    assert_eq!(usage.reserved_cents, 0);
    assert_eq!(usage.entries.len(), 2);
    assert!(
        usage
            .entries
            .iter()
            .all(|entry| entry.status == "succeeded")
    );
    {
        let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
        let outbound: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_outbound_log
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1 AND outcome = 'succeeded'",
                rusqlite::params![asset_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(outbound, 2);
        let audits: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM audit_events
                 WHERE command = 'analysis.provider.call' AND resource = ?1 AND result = 'succeeded'",
                rusqlite::params![format!("asset:{asset_id}")],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(audits, 2);
    }

    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage partial");
    let semantic = &coverage.tasks[0];
    assert_eq!(semantic.covered_assets, 0);
    assert_eq!(semantic.partial_assets, 1);
    assert_eq!(semantic.units_total, 5);
    assert_eq!(semantic.units_succeeded, 2);
    assert_eq!(semantic.waiting.get("waiting_budget"), Some(&3));
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 1);
    assert_eq!(coverage.semantic_partial_sequences.len(), 1);
    let partial = &coverage.semantic_partial_sequences[0];
    assert_eq!(partial.asset_id, asset_id);
    assert_eq!(partial.version_id, version_id);
    assert_eq!(partial.processed_frames, 80);
    assert_eq!(partial.applicable_frames, 256);
    assert_eq!(partial.processed_segments, 2);
    assert_eq!(partial.applicable_segments, 5);
    assert_eq!(partial.frames_seen.len(), 80);
    let interval_sum: u32 = partial
        .coverage_intervals
        .iter()
        .map(|interval| interval.frame_count)
        .sum();
    assert_eq!(interval_sum, 80);
    let mut seen_by_target = std::collections::BTreeSet::new();
    for interval in &partial.coverage_intervals {
        assert!(interval.start_index <= interval.end_index);
        assert_eq!(
            interval.frame_count,
            interval.end_index - interval.start_index + 1
        );
        assert_eq!(
            interval.start_frame_key,
            frames[interval.start_index as usize]
        );
        assert_eq!(interval.end_frame_key, frames[interval.end_index as usize]);
        for index in interval.start_index..=interval.end_index {
            seen_by_target.insert(index);
        }
    }
    let seen_indices: std::collections::BTreeSet<u32> = first_keys
        .iter()
        .chain(second_keys.iter())
        .copied()
        .collect();
    assert_eq!(seen_by_target, seen_indices);

    // Partial semantic evidence remains searchable and reports partial coverage.
    let partial_search = wait_until("partial semantic search", || {
        let result = search(&mut admin, "角色脚下");
        let card = result.items.iter().find(|card| card.asset_id == asset_id)?;
        let has_semantic = card
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Semantic);
        has_semantic.then_some(result)
    });
    assert_eq!(partial_search.retrieval.coverage.semantic_indexed, 1);
    assert_eq!(partial_search.retrieval.coverage.semantic_partial, 1);
    assert!(
        partial_search
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("semantic analysis coverage is partial")),
        "notes: {:?}",
        partial_search.retrieval.notes
    );

    // Restart preserves completed segments and only the remaining segment runs.
    proc.stop();
    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    let coverage_after_restart = wait_until("partial coverage after restart", || {
        let coverage = admin2
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("coverage after restart");
        (coverage.semantic_partial_sequences.len() == 1).then_some(coverage)
    });
    assert_eq!(
        coverage_after_restart.semantic_partial_sequences[0].processed_frames,
        80
    );
    set_settings(&mut admin2, 100, 1);
    let resume_preview = admin2
        .analysis_batch_preview(&scope)
        .expect("resume preview");
    assert_eq!(resume_preview.reusable_units, 2);
    assert_eq!(resume_preview.pending_units, 3);
    assert_eq!(resume_preview.estimated_calls, 3);
    assert_eq!(resume_preview.estimated_cost_cents, 9);
    let resume = admin2
        .analysis_batch_submit(&scope, None)
        .expect("resume submit");
    assert_eq!(resume.unit_count, 3);
    assert_eq!(resume.reused_count, 2);
    let resume_job = wait_job(&mut admin2, &resume.job_id);
    assert_eq!(resume_job.status, JobStatus::Succeeded, "{resume_job:?}");
    assert_eq!(
        server.call_count(),
        5,
        "only the missing segments are called"
    );
    let calls = server.calls();
    let third_keys = assert_manifest_matches_segment(&calls[2], 256);
    let fourth_keys = assert_manifest_matches_segment(&calls[3], 256);
    let fifth_keys = assert_manifest_matches_segment(&calls[4], 256);
    for (call, expected_key, expected_index) in [
        (&calls[2], "seg:0002", 2),
        (&calls[3], "seg:0003", 3),
        (&calls[4], "seg:0004", 4),
    ] {
        assert_eq!(call["unit"]["frame_key"], json!(expected_key));
        assert_eq!(call["input"]["segment"]["index"], json!(expected_index));
        assert_eq!(call["input"]["segment"]["kind"], json!("range"));
    }
    assert_eq!(third_keys.len(), 64);
    assert_eq!(fourth_keys.len(), 64);
    assert_eq!(fifth_keys.len(), 48);
    let all_indices: std::collections::BTreeSet<u32> = first_keys
        .iter()
        .chain(second_keys.iter())
        .chain(third_keys.iter())
        .chain(fourth_keys.iter())
        .chain(fifth_keys.iter())
        .copied()
        .collect();
    let expected_indices: std::collections::BTreeSet<u32> = (0..256).collect();
    assert_eq!(all_indices, expected_indices);

    let usage = admin2
        .analysis_usage(&AnalysisUsageParams::default())
        .expect("usage complete");
    assert_eq!(usage.spent_cents, 15);
    assert_eq!(usage.entries.len(), 5);
    let coverage = admin2
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage complete");
    let semantic = &coverage.tasks[0];
    assert_eq!(semantic.covered_assets, 1);
    assert_eq!(semantic.partial_assets, 0);
    assert_eq!(semantic.units_total, 5);
    assert_eq!(semantic.units_succeeded, 5);
    assert!(coverage.semantic_partial_sequences.is_empty());
    let complete_search = wait_until("complete semantic search", || {
        let result = search(&mut admin2, "角色脚下");
        (result.retrieval.coverage.semantic_indexed == 1
            && result.retrieval.coverage.semantic_partial == 0)
            .then_some(result)
    });
    assert!(
        complete_search
            .items
            .iter()
            .any(|card| card.asset_id == asset_id)
    );
    assert!(
        !complete_search
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("semantic analysis coverage is partial"))
    );
    let peak_frames = admin2
        .assets_search(&SearchParams {
            query: Some("峰值 银白".to_string()),
            filters: SearchFilters::default(),
            limit: Some(10),
            cursor: None,
            preview: None,
            result_level: Some(SearchResultLevel::Frame),
        })
        .expect("peak frame search");
    let peak_card = peak_frames
        .items
        .iter()
        .find(|card| card.asset_id == asset_id && card.frame_key.as_deref() == Some("f128"))
        .unwrap_or_else(|| panic!("peak frame card missing: {:?}", peak_frames.items));
    assert!(peak_card.reasons.iter().any(|reason| {
        reason.kind == HitReasonKind::Frame
            && reason.field == "stage"
            && reason.detail.contains("semantic_hint")
    }));

    // Switching provider identity invalidates old results without deleting them.
    configure_provider(
        &mut admin2,
        &server.endpoint,
        "2",
        3,
        vec![TaskKind::SemanticAnalysis],
    );
    let coverage_switched = wait_until("coverage after provider switch", || {
        let coverage = admin2
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("coverage switched");
        (coverage.tasks[0].covered_assets == 0 && coverage.tasks[0].partial_assets == 0)
            .then_some(coverage)
    });
    assert_eq!(
        coverage_switched
            .machine_suggestions
            .assets_with_suggestions,
        0
    );
    let stale_search = search(&mut admin2, "角色脚下");
    assert!(stale_search.items.iter().all(|card| {
        card.asset_id != asset_id
            || !card
                .reasons
                .iter()
                .any(|reason| reason.kind == HitReasonKind::Semantic)
    }));
    assert_eq!(stale_search.retrieval.coverage.semantic_indexed, 0);
    {
        let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
        let rows: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM analysis_results
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1",
                rusqlite::params![asset_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 5, "old segment results remain in derived storage");
    }
    proc2.stop();
}

#[test]
fn semantic_frames_seen_validation_and_partial_coverage() {
    let (tmp, library, runtime, log) = seed_workspace();
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    let server = StubServer::start();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let imported = import_manifest(
        &mut admin,
        &samples_root,
        vec![ImportManifestItem {
            source: SampleCode::A.relative_path().to_string(),
            files: None,
            metadata: Some(samples::sample_metadata(SampleCode::A)),
            frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
            placement: None,
        }],
    );
    let (asset_id, version_id) = imported
        .get(SampleCode::A.relative_path())
        .expect("imported sample")
        .clone();
    configure_provider(
        &mut admin,
        &server.endpoint,
        "1",
        1,
        vec![TaskKind::SemanticAnalysis],
    );
    set_settings(&mut admin, 100, 1);
    set_semantic_policy(&mut admin);
    wait_search_ready(&mut admin);

    let scope = AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: Some(vec![asset_id.clone()]),
        retry_failed: Some(false),
        asset_class: None,
        collection_id: None,
    };

    // A response that saw only a subset of the manifest is valid and partial.
    server.set_json(json!({
        "summary": "partial semantic summary",
        "tags": ["partialtag"],
        "applicable_scenes": ["角色脚下"],
        "frames_seen": ["f00", "f02", "f04"]
    }));
    let submit = admin
        .analysis_batch_submit(&scope, None)
        .expect("partial submit");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    {
        let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
        let result_json: String = db
            .query_row(
                "SELECT result_json FROM analysis_results
                 WHERE task_kind = 'semantic_analysis' AND asset_id = ?1
                   AND version_id = ?2 AND frame_key = ''",
                rusqlite::params![asset_id, version_id],
                |row| row.get(0),
            )
            .expect("stored semantic result");
        let stored: Value = serde_json::from_str(&result_json).expect("stored json");
        assert_eq!(stored["frames_seen"], json!(["f00", "f02", "f04"]));
        let intervals = stored["coverage_intervals"].as_array().expect("intervals");
        assert_eq!(intervals.len(), 3);
        assert_eq!(intervals[0]["start_index"], json!(0));
        assert_eq!(intervals[0]["end_index"], json!(0));
        assert_eq!(intervals[0]["start_frame_key"], json!("f00"));
        assert_eq!(intervals[1]["start_index"], json!(2));
        assert_eq!(intervals[1]["end_index"], json!(2));
        assert_eq!(intervals[1]["start_frame_key"], json!("f02"));
        assert_eq!(intervals[2]["start_index"], json!(4));
        assert_eq!(intervals[2]["end_index"], json!(4));
        assert_eq!(intervals[2]["end_frame_key"], json!("f04"));
    }
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    let semantic = &coverage.tasks[0];
    assert_eq!(semantic.covered_assets, 0);
    assert_eq!(semantic.partial_assets, 1);
    assert_eq!(semantic.units_succeeded, 1);
    assert_eq!(coverage.semantic_partial_sequences.len(), 1);
    let partial = &coverage.semantic_partial_sequences[0];
    assert_eq!(partial.processed_frames, 3);
    assert_eq!(partial.applicable_frames, 7);
    assert_eq!(partial.processed_segments, 1);
    assert_eq!(partial.applicable_segments, 1);
    assert_eq!(partial.frames_seen, vec!["f00", "f02", "f04"]);
    assert_eq!(partial.coverage_intervals.len(), 3);

    let partial_search = wait_until("partial frames search", || {
        let result = search(&mut admin, "角色脚下");
        result
            .items
            .iter()
            .any(|card| card.asset_id == asset_id)
            .then_some(result)
    });
    assert_eq!(partial_search.retrieval.coverage.semantic_indexed, 1);
    assert_eq!(partial_search.retrieval.coverage.semantic_partial, 1);

    // Omitting frames_seen defaults to every frame in the request manifest.
    configure_provider(
        &mut admin,
        &server.endpoint,
        "2",
        1,
        vec![TaskKind::SemanticAnalysis],
    );
    server.set_json(json!({
        "summary": "complete semantic summary",
        "tags": ["completetag"],
        "applicable_scenes": ["角色脚下"]
    }));
    let submit = admin
        .analysis_batch_submit(&scope, None)
        .expect("complete submit");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage complete");
    assert_eq!(coverage.tasks[0].covered_assets, 1);
    assert_eq!(coverage.tasks[0].partial_assets, 0);
    assert!(coverage.semantic_partial_sequences.is_empty());
    let complete_search = wait_until("complete search", || {
        let result = search(&mut admin, "角色脚下");
        (result.retrieval.coverage.semantic_indexed == 1
            && result.retrieval.coverage.semantic_partial == 0)
            .then_some(result)
    });
    assert!(
        complete_search
            .items
            .iter()
            .any(|card| card.asset_id == asset_id)
    );

    // Invalid frames_seen responses are rejected as provider_invalid_schema.
    let valid_result_count = |asset_id: &str| -> i64 {
        let db = rusqlite::Connection::open(library.join("catalog.db")).expect("db");
        db.query_row(
            "SELECT COUNT(*) FROM analysis_results
             WHERE task_kind = 'semantic_analysis' AND asset_id = ?1",
            rusqlite::params![asset_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    let before_invalid = valid_result_count(&asset_id);
    let too_many: Vec<String> = (0..65).map(|_| "f00".to_string()).collect();
    let invalid_cases: Vec<(&str, Value)> = vec![
        (
            "empty frames_seen",
            json!({ "summary": "bad", "frames_seen": [] }),
        ),
        (
            "non-string frames_seen",
            json!({ "summary": "bad", "frames_seen": [1] }),
        ),
        (
            "blank frame key",
            json!({ "summary": "bad", "frames_seen": [""] }),
        ),
        (
            "control character frame key",
            json!({ "summary": "bad", "frames_seen": ["f00\n"] }),
        ),
        (
            "duplicate frame key",
            json!({ "summary": "bad", "frames_seen": ["f00", "f00"] }),
        ),
        (
            "unknown frame key",
            json!({ "summary": "bad", "frames_seen": ["f99"] }),
        ),
        (
            "too many frame keys",
            json!({ "summary": "bad", "frames_seen": too_many }),
        ),
    ];
    for (index, (label, response)) in invalid_cases.into_iter().enumerate() {
        configure_provider(
            &mut admin,
            &server.endpoint,
            &format!("invalid-{index}"),
            1,
            vec![TaskKind::SemanticAnalysis],
        );
        server.set_json(response);
        let submit = admin
            .analysis_batch_submit(&scope, None)
            .expect("invalid submit");
        let job = wait_job(&mut admin, &submit.job_id);
        assert_eq!(job.status, JobStatus::Failed, "{label}: {job:?}");
        let Some(JobResult::AnalysisBatch(result)) = &job.result else {
            panic!("expected analysis_batch");
        };
        assert_eq!(result.counts.total, 1, "{label}");
        assert_eq!(result.counts.failed, 1, "{label}");
        assert_eq!(
            result.items[0].error.as_ref().expect("unit error").reason,
            "provider_invalid_schema",
            "{label}"
        );
        assert_eq!(
            valid_result_count(&asset_id),
            before_invalid,
            "{label}: invalid responses must not overwrite stored results"
        );
    }

    // A failed semantic unit can be retried explicitly and then completes coverage.
    configure_provider(
        &mut admin,
        &server.endpoint,
        "retry",
        1,
        vec![TaskKind::SemanticAnalysis],
    );
    server.set_json(json!({ "summary": "bad", "frames_seen": ["f00", "f00"] }));
    let failed = admin
        .analysis_batch_submit(&scope, None)
        .expect("failed submit");
    let failed_job = wait_job(&mut admin, &failed.job_id);
    assert_eq!(failed_job.status, JobStatus::Failed, "{failed_job:?}");
    server.set_json(json!({
        "summary": "retried semantic summary",
        "tags": ["retrytag"],
        "applicable_scenes": ["角色脚下"]
    }));
    let retry_scope = AnalysisBatchParams {
        retry_failed: Some(true),
        ..scope.clone()
    };
    let retry_preview = admin
        .analysis_batch_preview(&retry_scope)
        .expect("retry preview");
    assert_eq!(retry_preview.pending_units, 1);
    assert_eq!(retry_preview.reusable_units, 0);
    let retry = admin
        .analysis_batch_submit(&retry_scope, None)
        .expect("retry submit");
    let retry_job = wait_job(&mut admin, &retry.job_id);
    assert_eq!(retry_job.status, JobStatus::Succeeded, "{retry_job:?}");
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage retried");
    assert_eq!(coverage.tasks[0].covered_assets, 1);
    assert_eq!(coverage.tasks[0].partial_assets, 0);
    assert!(coverage.semantic_partial_sequences.is_empty());
    proc.stop();
}
