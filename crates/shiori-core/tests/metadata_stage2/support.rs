use super::*;

#[allow(unused_imports)]
pub use shiori_testkit::assert::expect_api_error;

pub(crate) fn start_core(library: &Path, runtime: &Path, log: &Path) -> (CoreServer, ApiClient) {
    start_core_env(library, runtime, log, &[])
}

pub(crate) fn start_core_env(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(&str, &str)],
) -> (CoreServer, ApiClient) {
    CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        envs,
    )
}

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) samples_root: PathBuf,
}

pub(crate) fn make_workspace() -> Workspace {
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

pub(crate) fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

pub(crate) fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    shiori_testkit::wait::wait_job_terminal(admin, job_id)
}

pub(crate) fn add_root(admin: &mut ApiClient, root: &Path) -> String {
    admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

pub(crate) struct TestSession {
    pub(crate) client: ApiClient,
    pub(crate) session_id: String,
}

pub(crate) fn issue_session(
    admin: &mut ApiClient,
    runtime: &Path,
    kind: PrincipalKind,
    subject: &str,
    tier: CapabilityTier,
) -> TestSession {
    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind,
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
        .expect("issue session");
    let session_id = issued.session.session_id.clone();
    let client = ApiClient::connect_data(runtime, &issued.token).expect("data client");
    TestSession { client, session_id }
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedAsset {
    pub(crate) asset_id: String,
    pub(crate) version_id: String,
}

pub(crate) fn single_structure() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    }
}

pub(crate) fn import_items(
    admin: &mut ApiClient,
    root_id: &str,
    items: Vec<ImportManifestItem>,
) -> Vec<ImportedAsset> {
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    assert_eq!(
        plan.failure_count, 0,
        "import plan failures: {:?}",
        plan.items
    );
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "import job: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit result");
    };
    result
        .items
        .iter()
        .map(|item| ImportedAsset {
            asset_id: item.asset_id.clone().expect("asset_id"),
            version_id: item.version_id.clone().expect("version_id"),
        })
        .collect()
}

pub(crate) fn import_static(
    admin: &mut ApiClient,
    root_id: &str,
    source: &str,
    metadata: MetadataFields,
) -> ImportedAsset {
    let mut items = import_items(
        admin,
        root_id,
        vec![ImportManifestItem {
            source: source.to_string(),
            files: None,
            metadata: Some(metadata),
            frame_structure: Some(single_structure()),
            placement: None,
        }],
    );
    items.remove(0)
}

pub(crate) fn get_asset(admin: &mut ApiClient, asset_id: &str) -> AssetView {
    admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items
        .remove(0)
        .asset
        .expect("asset")
}

pub(crate) fn update_item(
    asset_id: &str,
    revision: u64,
    patch: MetadataPatch,
) -> UpdateMetadataItem {
    UpdateMetadataItem {
        asset_id: asset_id.to_string(),
        expected_metadata_revision: revision,
        expected_version: None,
        mode: None,
        patch,
    }
}

pub(crate) fn update_patch(
    client: &mut ApiClient,
    asset_id: &str,
    revision: u64,
    patch: MetadataPatch,
) -> UpdateMetadataResult {
    client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(asset_id, revision, patch)],
            },
            None,
        )
        .expect("update_metadata")
}

// ---------------------------------------------------------------------------
// Minimal semantic provider stub
// ---------------------------------------------------------------------------

pub(crate) struct StubServer {
    pub(crate) endpoint: String,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) handle: Option<std::thread::JoinHandle<()>>,
}

impl StubServer {
    pub(crate) fn start() -> Self {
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
                        std::thread::spawn(move || handle_stub(stream));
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
            stop,
            handle: Some(handle),
        }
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

pub(crate) fn handle_stub(mut stream: TcpStream) {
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
    let task = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let frames_seen: Vec<String> = request["input"]["frame_manifest"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["frame_key"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let tags: Vec<&str> = match request.get("version").and_then(Value::as_str) {
        Some("tag-batch-1") => vec!["灰白"],
        Some("tag-batch-2") => vec!["向上爆发"],
        _ => vec!["向上爆发", "灰白", "未受控标签"],
    };
    let response = match task {
        "semantic_analysis" => json!({
            "summary": "stub semantic summary",
            "description": "stub semantic description",
            "tags": tags,
            "applicable_scenes": ["角色脚下"],
            "confidence": 0.95,
            "frames_seen": frames_seen,
        }),
        "text_embedding" => json!({ "embedding": [0.1, 0.2, 0.3, 0.4] }),
        "visual_embedding" => json!({ "embedding": [0.5, 0.6, 0.7] }),
        _ => json!({ "error": "unexpected task" }),
    };
    let status = if task == "semantic_analysis"
        || task.starts_with("text_")
        || task.starts_with("visual_")
    {
        "200 OK"
    } else {
        "400 Bad Request"
    };
    let body_bytes = serde_json::to_vec(&response).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body_bytes);
    let _ = stream.flush();
}

pub(crate) fn configure_semantic_provider(admin: &mut ApiClient, server: &StubServer) {
    configure_semantic_provider_version(admin, server, "1");
}

pub(crate) fn configure_semantic_provider_version(
    admin: &mut ApiClient,
    server: &StubServer,
    version: &str,
) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: version.to_string(),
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
        .expect("set provider");
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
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
        .expect("policy");
}

// ---------------------------------------------------------------------------
// update_metadata modes, protection, normalization, relations and atomic
// ---------------------------------------------------------------------------
