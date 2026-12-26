use super::corpus::*;
use super::provider_stub::*;
use super::*;

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) core: Option<CoreServer>,
}

impl Workspace {
    pub(crate) fn start_core(&mut self) -> ApiClient {
        self.stop_core();
        let (core, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &self.library,
            &self.runtime,
            &self.log,
            &[],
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
    let root = tmp.path().join("samples");
    fs::create_dir_all(&root).expect("samples root");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        root,
        core: None,
    }
}

pub(crate) fn db_conn(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog db");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

pub(crate) fn outbox_drained(library: &Path) -> bool {
    db_conn(library)
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM outbox WHERE acknowledged_at IS NULL)",
            [],
            |row| row.get(0),
        )
        .expect("outbox state")
}

pub(crate) fn db_count(library: &Path, table: &str) -> i64 {
    let db = db_conn(library);
    db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap_or_else(|error| panic!("count {table}: {error}"))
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

pub(crate) fn set_policy(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    enabled: bool,
    outbound_authorized: bool,
    provider_id: Option<&str>,
) {
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind,
                enabled,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: provider_id.map(str::to_string),
                outbound_authorized,
            },
            None,
        )
        .expect("set policy");
}

pub(crate) fn set_settings(admin: &mut ApiClient, budget: u64, max_concurrency: u32) {
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(budget),
                max_concurrency: Some(max_concurrency),
            },
            None,
        )
        .expect("set settings");
}

pub(crate) fn run_analysis_batch(
    admin: &mut ApiClient,
    task_kind: TaskKind,
    asset_ids: &[String],
) -> JobView {
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind,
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

pub(crate) fn import_asset_specs(
    admin: &mut ApiClient,
    root: &Path,
    specs: &[CorpusAsset],
) -> HashMap<String, ImportedAsset> {
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("corpus".to_string()),
            },
            None,
        )
        .expect("add root")
        .root
        .root_id;
    let manifest = ImportManifest {
        items: specs
            .iter()
            .map(|spec| ImportManifestItem {
                source: spec.relative_path.clone(),
                files: None,
                metadata: Some(spec.metadata.clone()),
                frame_structure: Some(spec.frame_structure.clone()),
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
        .expect("plan import");
    assert_eq!(plan.failure_count, 0, "plan failed: {:?}", plan.items);
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.trim().to_string(),
            },
            None,
        )
        .expect("commit import")
        .job_id;
    let job = wait_job(admin, &job_id);
    let JobResult::ImportCommit(result) = job.result.expect("import result") else {
        panic!("expected import_commit job");
    };
    let mut map = HashMap::new();
    for (spec, item) in specs.iter().zip(result.items.iter()) {
        assert!(item.ok, "import item failed: {:?}", item.error);
        map.insert(
            spec.key.to_string(),
            ImportedAsset {
                asset_id: item.asset_id.clone().expect("asset id"),
                version_id: item.version_id.clone().expect("version id"),
                metadata: spec.metadata.clone(),
            },
        );
    }
    map
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedAsset {
    pub(crate) asset_id: String,
    pub(crate) version_id: String,
    pub(crate) metadata: MetadataFields,
}

pub(crate) fn search_with(
    client: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    limit: Option<u32>,
    cursor: Option<String>,
    result_level: Option<SearchResultLevel>,
) -> Result<SearchResult, ClientError> {
    client.assets_search(&SearchParams {
        query: query.map(str::to_string),
        filters,
        limit,
        cursor,
        preview: None,
        result_level,
    })
}

pub(crate) fn missing_metadata_filter() -> SearchFilters {
    SearchFilters {
        missing_fields: Some(vec![
            "title".to_string(),
            "summary".to_string(),
            "description".to_string(),
            "tags".to_string(),
        ]),
        ..SearchFilters::default()
    }
}

pub(crate) fn wait_derived_features(library: &Path, version_id: &str) -> Value {
    wait_until("derived version stats", || {
        let db = db_conn(library);
        let raw: Option<String> = db
            .query_row(
                "SELECT manifest_json FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'version_stats'
                   AND manifest_json IS NOT NULL",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .ok();
        raw.and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value.get("derived").cloned())
    })
}

pub(crate) fn wait_vector_coverage(
    admin: &mut ApiClient,
    text_min: u64,
    visual_min: u64,
) -> SearchResult {
    wait_until("vector coverage", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("coverage search");
        (result.retrieval.coverage.text_vector_indexed >= text_min
            && result.retrieval.coverage.visual_vector_indexed >= visual_min)
            .then_some(result)
    })
}

pub(crate) fn search_preview_mode(
    client: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    result_level: Option<SearchResultLevel>,
    kind: PreviewKind,
) -> SearchResult {
    client
        .assets_search(&SearchParams {
            query: query.map(str::to_string),
            filters,
            limit: Some(50),
            cursor: None,
            preview: Some(SearchPreviewRequest {
                kind,
                background: Some(PreviewBackground::Checkerboard),
                inline: Some(true),
                columns: (kind == PreviewKind::ContactSheet).then_some(3),
                max_size: None,
            }),
            result_level,
        })
        .expect("preview mode search")
}

pub(crate) fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    shiori_testkit::wait::wait_job_terminal(admin, job_id)
}

pub(crate) fn wait_until<T>(label: &str, mut predicate: impl FnMut() -> Option<T>) -> T {
    shiori_testkit::wait::wait_until(
        label,
        shiori_testkit::wait::scaled(Duration::from_secs(20)),
        &mut predicate,
    )
}
