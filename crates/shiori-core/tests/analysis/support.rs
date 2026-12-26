use super::provider_stub::*;
use super::*;

pub(crate) fn make_workspace() -> (TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    (tmp, library, runtime, log, samples_root)
}

pub(crate) fn import_samples(
    admin: &mut ApiClient,
    samples_root: &Path,
) -> HashMap<SampleCode, ImportedAsset> {
    import_codes(admin, samples_root, &SampleCode::ALL)
}

pub(crate) fn import_codes(
    admin: &mut ApiClient,
    samples_root: &Path,
    codes: &[SampleCode],
) -> HashMap<SampleCode, ImportedAsset> {
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add root")
        .root
        .root_id;
    let manifest = ImportManifest {
        items: codes
            .iter()
            .map(|code| ImportManifestItem {
                source: code.relative_path().to_string(),
                files: None,
                metadata: Some(samples::sample_metadata(*code)),
                frame_structure: Some(samples::sample_frame_structure(*code)),
                placement: None,
            })
            .collect(),
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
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
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "import failed: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    codes
        .iter()
        .zip(result.items)
        .map(|(code, item)| {
            (
                *code,
                ImportedAsset {
                    asset_id: item.asset_id.unwrap(),
                    version_id: item.version_id.unwrap(),
                },
            )
        })
        .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedAsset {
    pub(crate) asset_id: String,
    #[allow(dead_code)]
    pub(crate) version_id: String,
}

pub(crate) fn configure_provider(
    admin: &mut ApiClient,
    server: &StubServer,
    cost: u64,
    capabilities: Vec<TaskKind>,
) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities,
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

pub(crate) fn issue_writer(admin: &mut ApiClient, runtime: &Path) -> ApiClient {
    let session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "writer".to_string(),
                display_name: Some("Writer".to_string()),
            },
            adapter: "mcp".to_string(),
            client_name: Some("writer".to_string()),
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue writer session");
    ApiClient::connect_data(runtime, session.token).expect("data client")
}

pub(crate) fn issue_reader(admin: &mut ApiClient, runtime: &Path) -> (ApiClient, String) {
    let session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "reader".to_string(),
                display_name: Some("Reader".to_string()),
            },
            adapter: "mcp".to_string(),
            client_name: Some("reader".to_string()),
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue reader session");
    let session_id = session.session.session_id.clone();
    let client = ApiClient::connect_data(runtime, session.token).expect("data client");
    (client, session_id)
}

pub(crate) fn search_assets(admin: &mut ApiClient, query: &str) -> SearchResult {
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

pub(crate) fn update_summary(writer: &mut ApiClient, asset_id: &str, rev: u64, summary: &str) {
    let result = writer
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.to_string(),
                    expected_metadata_revision: rev,
                    expected_version: None,
                    patch: MetadataPatch {
                        summary: Some(summary.to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update metadata");
    assert_eq!(result.items[0].status, UpdateMetadataItemStatus::Updated);
}

pub(crate) fn update_description(
    writer: &mut ApiClient,
    asset_id: &str,
    rev: u64,
    description: &str,
) {
    let result = writer
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.to_string(),
                    expected_metadata_revision: rev,
                    expected_version: None,
                    patch: MetadataPatch {
                        description: Some(description.to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update description");
    assert_eq!(result.items[0].status, UpdateMetadataItemStatus::Updated);
}

pub(crate) fn wait_coverage(
    admin: &mut ApiClient,
    predicate: impl Fn(&AnalysisCoverageResult) -> bool,
    label: &str,
) -> AnalysisCoverageResult {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let coverage = admin
            .analysis_coverage(&AnalysisCoverageParams::default())
            .expect("coverage");
        if predicate(&coverage) {
            return coverage;
        }
        assert!(
            Instant::now() < deadline,
            "timeout waiting for {label}: {coverage:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(crate) fn db_conn(library: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(library.join("catalog.db")).expect("open catalog db")
}

pub(crate) fn submit_batch(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    asset_id: &str,
    retry_failed: bool,
) -> JobView {
    let params = AnalysisBatchParams {
        task_kind,
        asset_ids: Some(vec![asset_id.to_string()]),
        retry_failed: Some(retry_failed),
        asset_class: None,
        collection_id: None,
    };
    let submit = admin
        .analysis_batch_submit(&params, None)
        .expect("batch submit");
    wait_job(admin, &submit.job_id)
}

pub(crate) fn batch_result(job: &JobView) -> &AnalysisBatchJobResult {
    match job.result.as_ref() {
        Some(JobResult::AnalysisBatch(result)) => result,
        other => panic!("expected analysis_batch result, got {other:?}"),
    }
}

pub(crate) fn single_failure_reason(job: &JobView) -> &str {
    let result = batch_result(job);
    assert_eq!(result.counts.total, 1, "expected one unit: {job:?}");
    assert_eq!(result.items.len(), 1);
    result.items[0]
        .error
        .as_ref()
        .unwrap_or_else(|| panic!("expected unit error: {job:?}"))
        .reason
        .as_str()
}

pub(crate) fn set_policy(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    trigger: AnalysisTrigger,
    windows: Option<Vec<AnalysisWindow>>,
    provider_id: Option<&str>,
    outbound: bool,
) {
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind,
                enabled: true,
                trigger,
                windows,
                provider_id: provider_id.map(str::to_string),
                outbound_authorized: outbound,
            },
            None,
        )
        .expect("set policy");
}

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

pub(crate) fn stop_core(mut proc: CoreServer) {
    proc.stop();
}

pub(crate) fn kill_core(mut proc: CoreServer) {
    proc.kill();
}

pub(crate) fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    shiori_testkit::wait::wait_job_terminal(admin, job_id)
}

pub(crate) fn wait_until<T>(label: &str, mut f: impl FnMut() -> Option<T>) -> T {
    shiori_testkit::wait::wait_until(
        label,
        shiori_testkit::wait::scaled(Duration::from_secs(20)),
        &mut f,
    )
}
