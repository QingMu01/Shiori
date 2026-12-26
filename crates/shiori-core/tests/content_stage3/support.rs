use super::*;

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) samples_root: PathBuf,
    pub(crate) core: Option<CoreServer>,
}

impl Workspace {
    pub(crate) fn start_core(&mut self) -> ApiClient {
        self.start_core_env(&[])
    }

    pub(crate) fn start_core_env(&mut self, envs: &[(&str, &str)]) -> ApiClient {
        self.stop_core();
        let (core, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &self.library,
            &self.runtime,
            &self.log,
            envs,
        );
        self.core = Some(core);
        admin
    }

    pub(crate) fn stop_core(&mut self) {
        if let Some(mut core) = self.core.take() {
            core.stop();
        }
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop_core();
    }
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
        core: None,
    }
}

pub(crate) fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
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
        .items[0]
        .asset
        .clone()
        .expect("asset present")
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

pub(crate) fn manifest_item(
    source: &str,
    placement: Option<Placement>,
    frame_structure: FrameStructureSpec,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("阶段3测试".to_string()),
            ..MetadataFields::default()
        }),
        placement,
        frame_structure: Some(frame_structure),
    }
}

pub(crate) fn plan_params(
    root_id: Option<String>,
    upload_id: Option<String>,
    items: Vec<ImportManifestItem>,
    preview_options: Option<ImportPreviewOptions>,
) -> ImportPlanParams {
    ImportPlanParams {
        root_id,
        upload_id,
        manifest: ImportManifest { items },
        preview_options,
    }
}

pub(crate) fn import_single_via_root(
    admin: &mut ApiClient,
    root_id: &str,
    source: &str,
) -> ImportedAsset {
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.to_string()),
                None,
                vec![manifest_item(source, None, single_spec())],
                None,
            ),
            None,
        )
        .expect("plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let item = &result.items[0];
    ImportedAsset {
        asset_id: item.asset_id.clone().unwrap(),
        version_id: item.version_id.clone().unwrap(),
    }
}

pub(crate) fn import_static(
    admin: &mut ApiClient,
    root_id: &str,
    metadata: MetadataFields,
) -> ImportedAsset {
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.to_string()),
                None,
                vec![ImportManifestItem {
                    source: SampleCode::D.relative_path().to_string(),
                    files: None,
                    metadata: Some(metadata),
                    placement: None,
                    frame_structure: Some(single_spec()),
                }],
                None,
            ),
            None,
        )
        .expect("plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let item = &result.items[0];
    ImportedAsset {
        asset_id: item.asset_id.clone().unwrap(),
        version_id: item.version_id.clone().unwrap(),
    }
}

pub(crate) fn import_static_at(
    admin: &mut ApiClient,
    root_id: &str,
    title: &str,
    placement_path: &str,
) -> ImportedAsset {
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.to_string()),
                None,
                vec![ImportManifestItem {
                    source: SampleCode::D.relative_path().to_string(),
                    files: None,
                    metadata: Some(MetadataFields {
                        title: Some(title.to_string()),
                        ..MetadataFields::default()
                    }),
                    placement: Some(Placement {
                        path: placement_path.to_string(),
                    }),
                    frame_structure: Some(single_spec()),
                }],
                None,
            ),
            None,
        )
        .expect("plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let item = &result.items[0];
    ImportedAsset {
        asset_id: item.asset_id.clone().unwrap(),
        version_id: item.version_id.clone().unwrap(),
    }
}

pub(crate) struct ImportedAsset {
    pub(crate) asset_id: String,
    pub(crate) version_id: String,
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

pub(crate) fn write_png(root: &Path, relative: &str, width: u32, height: u32, rgba: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, encode_png(width, height, rgba)).expect("write png");
}

pub(crate) fn empty_rgba(width: u32, height: u32) -> Vec<u8> {
    vec![0u8; (width as usize) * (height as usize) * 4]
}

pub(crate) fn fill_rect(
    rgba: &mut [u8],
    width: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    color: [u8; 4],
) {
    for row in y..y + h {
        for column in x..x + w {
            let index = ((row as usize) * (width as usize) + column as usize) * 4;
            rgba[index..index + 4].copy_from_slice(&color);
        }
    }
}

pub(crate) fn fill_description(
    client: &mut ApiClient,
    asset_id: &str,
    expected_revision: u64,
    expected_version: &str,
    text: &str,
    dry_run: bool,
) -> UpdateMetadataResult {
    client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: dry_run.then_some(true),
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.to_string(),
                    expected_metadata_revision: expected_revision,
                    expected_version: Some(expected_version.to_string()),
                    mode: Some(MetadataUpdateMode::FillMissing),
                    patch: MetadataPatch {
                        description: Some(text.to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("fill description")
}

pub(crate) fn search_asset_ids(client: &mut ApiClient, query: &str) -> Vec<String> {
    client
        .assets_search(&SearchParams {
            query: Some(query.to_string()),
            ..SearchParams::default()
        })
        .expect("search")
        .items
        .into_iter()
        .map(|item| item.asset_id)
        .collect()
}

// ---------------------------------------------------------------------------
// Upload-session tests
// ---------------------------------------------------------------------------

pub(crate) fn upload_chunked(
    admin: &mut ApiClient,
    upload_id: &str,
    path: &str,
    bytes: &[u8],
) -> UploadPutResult {
    let max_chunk = 1_000_000usize;
    let mut offset = 0u64;
    let mut last = None;
    for chunk in bytes.chunks(max_chunk) {
        let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
        last = Some(
            admin
                .admin_upload_session_put(
                    &UploadPutParams {
                        upload_id: upload_id.to_string(),
                        path: path.to_string(),
                        offset,
                        data_base64: encoded,
                    },
                    None,
                )
                .expect("upload put"),
        );
        offset += chunk.len() as u64;
    }
    last.expect("non-empty data")
}

pub(crate) fn upload_file_from_path(
    admin: &mut ApiClient,
    upload_id: &str,
    path: &str,
    source: &Path,
) {
    let bytes = fs::read(source).expect("read source");
    upload_chunked(admin, upload_id, path, &bytes);
}

pub(crate) fn detect_candidate_grid(candidate: &DetectFrameStructureCandidate) -> GridSpec {
    candidate
        .frame_structure
        .grid
        .clone()
        .expect("grid candidate")
}

pub(crate) fn fps_spec(fps: f64) -> FrameStructureSpec {
    let mut structure = samples::sample_frame_structure(SampleCode::A);
    structure.sequences.as_mut().unwrap()[0].fps = Some(fps);
    structure
}

pub(crate) fn blob_path_for(library: &Path, sha256: &str) -> PathBuf {
    library
        .join("blobs")
        .join(&sha256[..2])
        .join(&sha256[2..4])
        .join(sha256)
}

pub(crate) fn asset_get_item(admin: &mut ApiClient, asset_id: &str) -> AssetGetItemResult {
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
        .into_iter()
        .next()
        .unwrap()
}

pub(crate) fn settings_search(admin: &mut ApiClient, query: Option<&str>) -> Vec<String> {
    admin
        .assets_search(&SearchParams {
            query: query.map(str::to_string),
            ..SearchParams::default()
        })
        .expect("search")
        .items
        .into_iter()
        .map(|item| item.asset_id)
        .collect()
}

// ---------------------------------------------------------------------------
// batch dry_run sequential conflict simulation
// ---------------------------------------------------------------------------

pub(crate) fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    shiori_testkit::wait::wait_job_terminal(admin, job_id)
}

pub(crate) fn wait_until(description: &str, mut check: impl FnMut() -> bool) {
    shiori_testkit::wait::wait_for(
        description,
        shiori_testkit::wait::scaled(Duration::from_secs(10)),
        &mut check,
    );
}
