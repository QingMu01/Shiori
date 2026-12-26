//! Inline preview observability counts on `assets.search` and
//! `assets.find_similar` results.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::json;
use shiori_api::{
    AddImportRootParams, AnalysisBatchParams, AnalysisPolicy, AnalysisProviderDeployment,
    AnalysisProviderKind, AnalysisTrigger, ApiClient, AssetClass, CapabilityTier,
    FindSimilarParams, FindSimilarReference, FindSimilarResult, GetJobParams, ImportCommitParams,
    ImportPlanParams, IssueSessionParams, JobResult, JobStatus, JobView, PreviewBackground,
    PreviewKind, PrincipalKind, PrincipalRef, SearchFilters, SearchParams, SearchPreviewRequest,
    SearchResult, SetAnalysisProviderParams, SetAnalysisSettingsParams, Size, TaskKind,
};
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

struct CoreProc {
    child: Child,
    runtime: PathBuf,
    finished: bool,
}

impl CoreProc {
    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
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
        let mut proc = Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            finished: false,
        };
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = proc.child.try_wait().expect("try_wait") {
                proc.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&proc.runtime)
                && client.admin_server_info().is_ok()
            {
                return (proc, client);
            }
            assert!(
                Instant::now() < deadline,
                "core did not become ready; log: {}",
                fs::read_to_string(log).unwrap_or_default()
            );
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    samples_root: PathBuf,
}

fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        samples_root,
    }
}

#[derive(Clone, Debug)]
struct ImportedAsset {
    asset_id: String,
    version_id: String,
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            return job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job:?}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn import_samples(
    admin: &mut ApiClient,
    workspace: &Workspace,
) -> HashMap<SampleCode, ImportedAsset> {
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: workspace.samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id;
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: samples::sample_manifest(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job failed: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit job result");
    };
    SampleCode::ALL
        .iter()
        .zip(result.items)
        .map(|(code, item)| {
            (
                *code,
                ImportedAsset {
                    asset_id: item.asset_id.expect("asset id"),
                    version_id: item.version_id.expect("version id"),
                },
            )
        })
        .collect()
}

fn wait_index_ready(workspace: &Workspace) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(mut admin) = ApiClient::connect_admin(&workspace.runtime)
            && let Ok(result) = admin.assets_search(&SearchParams::default())
            && result.retrieval.coverage.total_active == 4
            && result.retrieval.coverage.lexical_indexed == 4
            && result.retrieval.coverage.derived_features_indexed == 4
            && result
                .items
                .iter()
                .all(|item| item.processing.search_index == shiori_api::ProcessingState::Ready)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "search index did not become ready"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn issue_session(admin: &mut ApiClient, subject: &str, tier: CapabilityTier) -> String {
    admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: subject.to_string(),
                display_name: Some(format!("{subject}-display")),
            },
            adapter: "mcp".to_string(),
            client_name: Some(format!("{subject}-client")),
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session")
        .token
}

fn target_filters() -> SearchFilters {
    SearchFilters {
        transparent: Some(true),
        cell_size: Some(Size {
            width: 64,
            height: 64,
        }),
        playback_frame_count: Some(7),
        fps: Some(12.0),
        loop_play: Some(false),
        ..SearchFilters::default()
    }
}

fn preview(inline: bool) -> SearchPreviewRequest {
    SearchPreviewRequest {
        kind: PreviewKind::ContactSheet,
        background: Some(PreviewBackground::Checkerboard),
        inline: Some(inline),
        columns: Some(2),
        max_size: None,
    }
}

fn search(
    data: &mut ApiClient,
    filters: SearchFilters,
    preview: Option<SearchPreviewRequest>,
) -> SearchResult {
    data.assets_search(&SearchParams {
        query: None,
        filters,
        limit: None,
        cursor: None,
        preview,
        result_level: None,
    })
    .expect("search")
}

fn result_json_keys_present<T: serde::Serialize>(value: &T) -> (bool, bool) {
    let json = serde_json::to_value(value).expect("serialize result");
    let object = json.as_object().expect("result object");
    (
        object.contains_key("inline_preview_returned"),
        object.contains_key("inline_preview_omitted"),
    )
}

/// Trivial deterministic visual embedding endpoint; every image maps to the
/// same vector so all candidates are mutually similar.
struct VisualStub {
    endpoint: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl VisualStub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        respond_embedding(stream);
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint: format!("http://{addr}"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for VisualStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn respond_embedding(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;
    while header_end.is_none() || raw.len() < header_end.unwrap() + content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let text = String::from_utf8_lossy(&raw[..pos]);
                    for line in text.lines().skip(1) {
                        if let Some((name, value)) = line.split_once(':')
                            && name.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    let body = serde_json::to_vec(&json!({
        "embedding": [1.0, 0.5, 0.25, 0.0]
    }))
    .unwrap_or_default();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn configure_visual_provider(admin: &mut ApiClient, endpoint: String) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint,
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
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("set settings");
    admin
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

fn analyze_visual(admin: &mut ApiClient, asset_ids: &[String]) -> JobView {
    let submit = admin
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
    wait_job(admin, &submit.job_id)
}

#[test]
fn inline_preview_counts_on_normal_search_and_omitted_when_not_requested() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace);
    let token = issue_session(&mut admin, "counts-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &token).expect("data");

    // No preview request: both count fields are omitted from serialized JSON.
    let plain = search(&mut data, target_filters(), None);
    assert_eq!(plain.items.len(), 1);
    assert_eq!(plain.items[0].asset_id, assets[&SampleCode::A].asset_id);
    assert_eq!(plain.inline_preview_returned, None);
    assert_eq!(plain.inline_preview_omitted, None);
    assert_eq!(result_json_keys_present(&plain), (false, false));

    // preview.inline=false still omits the count fields.
    let non_inline = search(&mut data, target_filters(), Some(preview(false)));
    assert_eq!(non_inline.items.len(), 1);
    assert!(non_inline.items[0].preview_ref.is_some());
    assert!(non_inline.items[0].inline_preview.is_none());
    assert_eq!(non_inline.inline_preview_returned, None);
    assert_eq!(non_inline.inline_preview_omitted, None);
    assert_eq!(result_json_keys_present(&non_inline), (false, false));

    // Single-card inline search returns one inline preview and no omissions.
    let inline = search(&mut data, target_filters(), Some(preview(true)));
    assert_eq!(inline.items.len(), 1);
    assert!(inline.items[0].inline_preview.is_some());
    assert_eq!(inline.inline_preview_returned, Some(1));
    assert_eq!(inline.inline_preview_omitted, Some(0));
    assert!(!inline.truncated);
    assert!(inline.truncation_reasons.is_empty());
    assert_eq!(result_json_keys_present(&inline), (true, true));

    // Multi-card inline search counts every returned card.
    let sequence_filter = SearchFilters {
        asset_class: Some(AssetClass::FrameSequence),
        ..SearchFilters::default()
    };
    let multiple = search(&mut data, sequence_filter, Some(preview(true)));
    assert_eq!(multiple.items.len(), 3);
    assert!(
        multiple
            .items
            .iter()
            .all(|card| card.inline_preview.is_some())
    );
    assert_eq!(multiple.inline_preview_returned, Some(3));
    assert_eq!(multiple.inline_preview_omitted, Some(0));
    assert!(!multiple.truncated);

    proc.stop();
}

#[test]
fn inline_preview_counts_when_derived_paused() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let _assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace);
    let token = issue_session(&mut admin, "counts-paused-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &token).expect("data");

    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused = search(&mut data, target_filters(), Some(preview(true)));
    assert_eq!(paused.items.len(), 1);
    assert!(paused.items[0].preview_ref.is_some());
    assert!(paused.items[0].inline_preview.is_none());
    assert_eq!(paused.inline_preview_returned, Some(0));
    assert_eq!(paused.inline_preview_omitted, Some(1));
    assert!(paused.truncated);
    assert!(
        paused
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_not_ready")
    );

    let sequence_filter = SearchFilters {
        asset_class: Some(AssetClass::FrameSequence),
        ..SearchFilters::default()
    };
    let paused_multiple = search(&mut data, sequence_filter.clone(), Some(preview(true)));
    assert_eq!(paused_multiple.items.len(), 3);
    assert_eq!(paused_multiple.inline_preview_returned, Some(0));
    assert_eq!(paused_multiple.inline_preview_omitted, Some(3));
    assert!(paused_multiple.truncated);

    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let resumed = search(&mut data, sequence_filter.clone(), Some(preview(true)));
        if resumed.inline_preview_returned == Some(3) {
            assert_eq!(resumed.inline_preview_omitted, Some(0));
            assert!(!resumed.truncated);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "inline previews did not resume: {resumed:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    proc.stop();
}

#[test]
fn find_similar_inline_preview_counts() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace);
    let token = issue_session(&mut admin, "similar-counts-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &token).expect("data");

    let stub = VisualStub::start();
    configure_visual_provider(&mut admin, stub.endpoint.clone());
    let asset_ids: Vec<String> = assets
        .values()
        .map(|asset| asset.asset_id.clone())
        .collect();
    let job = analyze_visual(&mut admin, &asset_ids);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");

    let reference = || FindSimilarReference {
        asset_id: Some(assets[&SampleCode::A].asset_id.clone()),
        version_id: Some(assets[&SampleCode::A].version_id.clone()),
        sequence_name: None,
        frame_key: None,
        candidate_set_id: None,
        index: None,
        track_id: None,
        time_ms: None,
    };

    let inline = data
        .assets_find_similar(&FindSimilarParams {
            reference: reference(),
            granularity: None,
            limit: Some(10),
            filters: None,
            preview: Some(preview(true)),
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("inline find similar");
    assert!(!inline.items.is_empty());
    assert!(
        inline
            .items
            .iter()
            .all(|card| card.inline_preview.is_some())
    );
    assert_eq!(
        inline.inline_preview_returned,
        Some(inline.items.len() as u32)
    );
    assert_eq!(inline.inline_preview_omitted, Some(0));
    assert!(!inline.truncated);
    assert_eq!(result_json_keys_present(&inline), (true, true));

    let plain: FindSimilarResult = data
        .assets_find_similar(&FindSimilarParams {
            reference: reference(),
            granularity: None,
            limit: Some(10),
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("plain find similar");
    assert_eq!(plain.inline_preview_returned, None);
    assert_eq!(plain.inline_preview_omitted, None);
    assert_eq!(result_json_keys_present(&plain), (false, false));

    let non_inline = data
        .assets_find_similar(&FindSimilarParams {
            reference: reference(),
            granularity: None,
            limit: Some(10),
            filters: None,
            preview: Some(preview(false)),
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("non-inline find similar");
    assert_eq!(non_inline.inline_preview_returned, None);
    assert_eq!(non_inline.inline_preview_omitted, None);
    assert_eq!(result_json_keys_present(&non_inline), (false, false));

    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused = data
        .assets_find_similar(&FindSimilarParams {
            reference: reference(),
            granularity: None,
            limit: Some(10),
            filters: None,
            preview: Some(preview(true)),
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("paused find similar");
    assert_eq!(paused.items.len(), inline.items.len());
    assert!(
        paused
            .items
            .iter()
            .all(|card| card.inline_preview.is_none())
    );
    assert_eq!(paused.inline_preview_returned, Some(0));
    assert_eq!(
        paused.inline_preview_omitted,
        Some(paused.items.len() as u32)
    );
    assert!(paused.truncated);
    assert!(
        paused
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_not_ready")
    );

    proc.stop();
}
