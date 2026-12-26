use super::*;

pub(crate) const SAMPLE_PIXEL_HASHES: [&str; 8] = [
    "3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52",
    "2b4bd25b83fef3767f27a3ea2496b5a94eb1fdbe42bfe1d3b9713a4ddf665104",
    "6b81b27b943fc5d8eb2f7263388c128ea7b5b0fe425b0c8553925468564772eb",
    "2d511a289c7378aafd4ce5aaf288aea6ae0a0b0522064cd10127fa95525c08e9",
    "43e5e70944294fa15078c266290be095d22b8a38ce38d730f341f35ceebf660c",
    "4f392fdb4787806faebd80787c4933fafceaf1af951cd953652105b415ef1594",
    "8cb1064e2eb3576148dd2350986a8d24b802e86f1c442e7986f178452db511a5",
    "4fe7b59af6de3b665b67788cc2f99892ab827efae3a467342b3bb4e3bc8e5bfe",
];

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) samples_root: PathBuf,
    pub(crate) out_roots: PathBuf,
}

pub(crate) fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    let out_roots = tmp.path().join("out-roots");
    samples::write_sample_tree(&samples_root).expect("write samples");
    fs::create_dir_all(&out_roots).expect("out roots dir");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        samples_root,
        out_roots,
    }
}

pub(crate) fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

pub(crate) fn add_import_root(admin: &mut ApiClient, root: &Path) -> String {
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

pub(crate) fn export_params(
    target_dir: &Path,
    relative_dir: Option<&str>,
    asset_id: &str,
) -> ExportParams {
    ExportParams {
        target_dir: target_dir.to_string_lossy().into_owned(),
        relative_dir: relative_dir.map(str::to_string),
        spec: None,
        items: vec![ExportItemRequest {
            asset_id: asset_id.to_string(),
            version_id: None,
        }],
    }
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

pub(crate) fn wait_export_stage_ready(gate_dir: &Path, job_id: &str, attempt: u32) {
    let ready = gate_dir.join(job_id).join(format!("ready-{attempt}"));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        ready.is_file(),
        "export attempt {attempt} did not reach the stage gate"
    );
}

pub(crate) fn release_export_stage_gate(gate_dir: &Path, job_id: &str, attempt: u32) {
    let job_dir = gate_dir.join(job_id);
    fs::create_dir_all(&job_dir).expect("create export stage gate dir");
    fs::write(job_dir.join(format!("release-{attempt}")), b"release")
        .expect("release export stage gate");
}

pub(crate) fn start_export_gated_core(
    workspace: &Workspace,
    gate_dir: &Path,
) -> (CoreServer, ApiClient) {
    let gate_env = gate_dir.to_string_lossy().into_owned();
    start_core(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str()),
        ],
    )
}

pub(crate) fn import_samples(
    admin: &mut ApiClient,
    root_id: &str,
    codes: &[SampleCode],
) -> BTreeMap<String, (String, String)> {
    let items: Vec<ImportManifestItem> = codes
        .iter()
        .map(|code| samples::sample_manifest_item(*code))
        .collect();
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                upload_id: None,
                manifest: ImportManifest { items },
                preview_options: None,
            },
            None,
        )
        .expect("import plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("import commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.expect("job result") {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let mut map = BTreeMap::new();
    for (code, item) in codes.iter().zip(result.items.iter()) {
        assert!(item.ok, "{item:?}");
        map.insert(
            code.as_str().to_string(),
            (
                item.asset_id.clone().expect("asset id"),
                item.version_id.clone().expect("version id"),
            ),
        );
    }
    map
}

pub(crate) fn import_custom(
    admin: &mut ApiClient,
    root_id: &str,
    item: ImportManifestItem,
) -> (String, String) {
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                upload_id: None,
                manifest: ImportManifest { items: vec![item] },
                preview_options: None,
            },
            None,
        )
        .expect("import plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("import commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.expect("job result") {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let item = &result.items[0];
    (
        item.asset_id.clone().expect("asset id"),
        item.version_id.clone().expect("version id"),
    )
}

pub(crate) fn export_spec(mode: ExportMode, selection: Option<ExportSelection>) -> ExportSpec {
    ExportSpec {
        mode: Some(mode),
        format: Some(ExportFormat::Png),
        selection,
        timed: None,
    }
}

pub(crate) fn find_manifest_output<'a>(manifest: &'a Value, frame_key: &str) -> &'a Value {
    manifest["items"][0]["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|output| output["frame_key"] == json!(frame_key))
        .expect("frame output")
}

pub(crate) fn prepare_sample_a(
    ws: &Workspace,
    admin: &mut ApiClient,
    out_name: &str,
) -> (String, PathBuf) {
    let import_root = add_import_root(admin, &ws.samples_root);
    let imported = import_samples(admin, &import_root, &[SampleCode::A]);
    let (asset_id, _version_id) = imported.get("A").unwrap().clone();
    let out_dir = ws.out_roots.join(out_name);
    fs::create_dir_all(&out_dir).unwrap();
    (asset_id, fs::canonicalize(&out_dir).unwrap())
}

pub(crate) fn delivery_status_db(
    library: &Path,
    delivery_id: &str,
) -> (String, Option<String>, Option<String>) {
    let db = open_db(library);
    db.query_row(
        "SELECT status, manifest_sha256, manifest_json FROM export_deliveries WHERE delivery_id = ?1",
        rusqlite::params![delivery_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .expect("delivery row")
}

pub(crate) fn prepare_pair_export(
    workspace: &Workspace,
    admin: &mut ApiClient,
    out_name: &str,
) -> (String, String, PathBuf) {
    let import_root = add_import_root(admin, &workspace.samples_root);
    let imported = import_samples(admin, &import_root, &[SampleCode::A, SampleCode::C]);
    let asset_a = imported.get("A").unwrap().0.clone();
    let asset_c = imported.get("C").unwrap().0.clone();
    let out_dir = workspace.out_roots.join(out_name);
    fs::create_dir_all(&out_dir).unwrap();
    (asset_a, asset_c, fs::canonicalize(&out_dir).unwrap())
}

pub(crate) fn pair_export_params(asset_a: &str, asset_c: &str, target_dir: &Path) -> ExportParams {
    ExportParams {
        target_dir: target_dir.to_string_lossy().into_owned(),
        relative_dir: Some("delivery".to_string()),
        spec: None,
        items: vec![
            ExportItemRequest {
                asset_id: asset_a.to_string(),
                version_id: None,
            },
            ExportItemRequest {
                asset_id: asset_c.to_string(),
                version_id: None,
            },
        ],
    }
}

pub(crate) fn assert_aborted_pair_result(
    job: &JobView,
    delivery: &DeliverySummary,
    asset_a: &str,
    field: &str,
) {
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let job_error = job.error.clone().expect("job error");
    assert_eq!(job_error.code, ErrorCode::JobFailed);
    assert_eq!(job_error.details["job_id"], json!(job.job_id));
    assert_eq!(job_error.details["reason"], json!("item_failed"));
    let result = match job.result.clone().expect("job result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    assert!(result.aborted);
    assert_eq!(result.manifest_sha256, "");
    assert_eq!(result.manifest_size_bytes, 0);
    assert_eq!(result.items.len(), 2);
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 1);
    assert!(!result.items[0].ok);
    assert_eq!(result.items[0].status, ExportItemStatus::Failed);
    assert_eq!(result.items[0].output_count, 0);
    assert_eq!(result.items[0].output_bytes, 0);
    let item_error = result.items[0].error.as_ref().expect("item error");
    assert_eq!(item_error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        item_error.details["reason"],
        json!("output_verification_failed")
    );
    assert_eq!(item_error.details["item_index"], json!(0));
    assert_eq!(item_error.details["asset_id"], json!(asset_a));
    assert_eq!(
        item_error.details["path"],
        json!("items/0000/frames/f00.png")
    );
    assert_eq!(item_error.details["field"], json!(field));
    assert!(result.items[1].ok);
    assert_eq!(result.items[1].status, ExportItemStatus::Succeeded);
    assert_eq!(result.items[1].output_count, 7);
    assert!(result.items[1].output_bytes > 0);
    assert!(result.items[1].error.is_none());
    assert_eq!(delivery.status, DeliveryStatus::Failed);
    assert_eq!(delivery.output_count, 0);
    assert_eq!(delivery.total_bytes, 0);
    let delivery_error = delivery.error.clone().expect("delivery error");
    assert_eq!(delivery_error.details["reason"], json!("item_failed"));
}

pub(crate) fn prepare_quad_export(
    workspace: &Workspace,
    admin: &mut ApiClient,
    out_name: &str,
) -> (Vec<String>, PathBuf) {
    let import_root = add_import_root(admin, &workspace.samples_root);
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(import_root),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::A); 4],
                },
                preview_options: None,
            },
            None,
        )
        .expect("import plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("import commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let asset_ids: Vec<String> = match job.result.expect("job result") {
        JobResult::ImportCommit(result) => result
            .items
            .iter()
            .map(|item| item.asset_id.clone().expect("asset id"))
            .collect(),
        other => panic!("unexpected job result {other:?}"),
    };
    assert_eq!(asset_ids.len(), 4);
    let out_dir = workspace.out_roots.join(out_name);
    fs::create_dir_all(&out_dir).unwrap();
    (asset_ids, fs::canonicalize(&out_dir).unwrap())
}

pub(crate) fn asset_count(library: &Path) -> i64 {
    let db = open_db(library);
    db.query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
        .unwrap()
}

pub(crate) fn wait_save_as_job(admin: &mut ApiClient, job_id: &str) -> SaveAsJobResult {
    let job = wait_job(admin, job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(job.kind, JobKind::SaveAs);
    match job.result.expect("job result") {
        JobResult::SaveAs(result) => result,
        other => panic!("unexpected job result {other:?}"),
    }
}

pub(crate) fn retain_files(file_refs: &[FileRefView], library: &Path) {
    for file_ref in file_refs {
        let path = library
            .join("blobs")
            .join(&file_ref.blob_sha256[..2])
            .join(&file_ref.blob_sha256[2..4])
            .join(&file_ref.blob_sha256);
        let bytes = fs::read(&path).expect("blob exists");
        let decoded = decode_png_bytes(&bytes).expect("decode generated png");
        assert_eq!(decoded.width, 64);
        assert_eq!(decoded.height, 64);
    }
}

pub(crate) fn start_core(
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

pub(crate) fn start_core_default(
    library: &Path,
    runtime: &Path,
    log: &Path,
) -> (CoreServer, ApiClient) {
    start_core(library, runtime, log, &[])
}
