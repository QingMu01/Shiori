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
    pub(crate) manifest_path: PathBuf,
}

pub(crate) fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [
                sample_manifest_json(SampleCode::A),
                sample_manifest_json(SampleCode::B),
                sample_manifest_json(SampleCode::C),
                sample_manifest_json(SampleCode::D),
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        samples_root,
        manifest_path,
    }
}

pub(crate) fn sample_manifest_json(code: SampleCode) -> Value {
    let mut item = json!({
        "source": code.relative_path(),
        "metadata": samples::sample_metadata(code),
        "frame_structure": samples::sample_frame_structure(code),
    });
    // Ensure field ordering/shape matches the DTO.
    let _ = &mut item;
    item
}

pub(crate) fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

pub(crate) fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0))
        .expect("count query")
}

pub(crate) fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) {
    let deadline = shiori_testkit::wait::Deadline::new(shiori_testkit::wait::scaled(timeout));
    loop {
        if condition() {
            return;
        }
        assert!(!deadline.expired(), "condition not met before timeout");
        std::thread::sleep(shiori_testkit::wait::poll_interval());
    }
}

pub(crate) fn wait_job(admin: &mut ApiClient, job_id: &str) -> shiori_api::JobView {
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

pub(crate) fn issue_session(
    admin: &mut ApiClient,
    subject: &str,
    tier: CapabilityTier,
) -> IssueSessionResult {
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
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedAsset {
    pub(crate) asset_id: String,
    pub(crate) version_id: String,
}

pub(crate) fn import_manifest(
    admin: &mut ApiClient,
    root_id: &str,
    manifest: ImportManifest,
) -> (String, Vec<ImportedAsset>) {
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                manifest,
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
    let job_id = commit.job_id.clone();
    let job = wait_job(admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job failed: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit job result");
    };
    let assets = result
        .items
        .iter()
        .map(|item| ImportedAsset {
            asset_id: item.asset_id.clone().expect("asset id"),
            version_id: item.version_id.clone().expect("version id"),
        })
        .collect();
    (job_id, assets)
}

pub(crate) fn import_samples(
    admin: &mut ApiClient,
    workspace: &Workspace,
) -> HashMap<SampleCode, ImportedAsset> {
    let root_id = add_root(admin, &workspace.samples_root);
    let manifest_bytes = fs::read(&workspace.manifest_path).expect("read manifest");
    let manifest: ImportManifest = serde_json::from_slice(&manifest_bytes).expect("manifest");
    let (_job, assets) = import_manifest(admin, &root_id, manifest);
    SampleCode::ALL
        .iter()
        .zip(assets)
        .map(|(code, asset)| (*code, asset))
        .collect()
}

pub(crate) fn wait_index_ready(library: &Path, expected_docs: i64) {
    wait_until(Duration::from_secs(10), || {
        let db = open_db(library);
        count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) == 0
            && count(&db, "SELECT COUNT(*) FROM search_documents") == expected_docs
    });
}

pub(crate) fn wait_search_coverage(client: &mut ApiClient, expected_active: u64) {
    wait_until(Duration::from_secs(10), || {
        match client.assets_search(&SearchParams::default()) {
            Ok(result) => {
                result.retrieval.coverage.total_active == expected_active
                    && result.retrieval.coverage.lexical_indexed == expected_active
                    && result
                        .items
                        .iter()
                        .all(|item| item.processing.search_index == name_ready())
            }
            Err(_) => false,
        }
    });
}

pub(crate) fn name_ready() -> shiori_api::ProcessingState {
    shiori_api::ProcessingState::Ready
}

pub(crate) fn target_filters() -> SearchFilters {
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

pub(crate) fn search(
    client: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    limit: Option<u32>,
    cursor: Option<String>,
    preview: Option<SearchPreviewRequest>,
) -> Result<shiori_api::SearchResult, ClientError> {
    client.assets_search(&SearchParams {
        query: query.map(str::to_string),
        filters,
        limit,
        cursor,
        preview,
        result_level: None,
    })
}

pub(crate) fn search_ids(result: &shiori_api::SearchResult) -> Vec<String> {
    result
        .items
        .iter()
        .map(|item| item.asset_id.clone())
        .collect()
}

pub(crate) fn decode_b64(value: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .expect("base64 decode")
}

pub(crate) fn encode_png_for_search(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

pub(crate) fn write_png_for_search(root: &Path, relative: &str, width: u32, height: u32) -> String {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            rgba.extend_from_slice(&[
                ((x * 3 + y) % 251) as u8,
                ((x + y * 5) % 251) as u8,
                ((x * 7 + y * 11) % 251) as u8,
                255,
            ]);
        }
    }
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, encode_png_for_search(width, height, &rgba)).unwrap();
    shiori_core::process::auth::sha256_hex(&rgba)
}
