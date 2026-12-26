use super::*;
use shiori_testkit::process::CoreServer;

fn start_core_process(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(String, String)],
) -> (CoreServer, ApiClient) {
    let borrowed: Vec<(&str, &str)> = envs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        &borrowed,
    )
}

pub(crate) fn base_envs() -> Vec<(String, String)> {
    vec![
        ("SHIORI_ALLOW_TEST_FAULTS".to_string(), "1".to_string()),
        (
            "SHIORI_TEST_CLOCK_RFC3339".to_string(),
            TEST_CLOCK.to_string(),
        ),
    ]
}

pub(crate) struct Workspace {
    _tmp: Option<TempDir>,
    pub(crate) base_dir: PathBuf,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) envs: Vec<(String, String)>,
    pub(crate) proc: Option<CoreServer>,
    pub(crate) admin: ApiClient,
}

impl Workspace {
    pub(crate) fn start() -> Self {
        Self::start_env(&[])
    }

    pub(crate) fn start_env(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_dir = tmp.path().to_path_buf();
        let library = base_dir.join("library");
        let runtime = base_dir.join("runtime");
        let log = base_dir.join("core.log");
        let root = base_dir.join("import-root");
        fs::create_dir_all(&root).expect("import root");
        let mut envs = base_envs();
        for (key, value) in extra_envs {
            envs.push(((*key).to_string(), (*value).to_string()));
        }
        let (proc, admin) = start_core_process(&library, &runtime, &log, &envs);
        Self {
            _tmp: Some(tmp),
            base_dir,
            library,
            runtime,
            log,
            root,
            envs,
            proc: Some(proc),
            admin,
        }
    }

    /// Starts a Core on a library prepared by the test (for example a
    /// historical fixture). The caller keeps `tmp` alive while this workspace
    /// is in use.
    pub(crate) fn start_historical(
        tmp: TempDir,
        schema_version: u32,
    ) -> (Self, shiori_core::test_support::HistoricalLibrary) {
        let base_dir = tmp.path().to_path_buf();
        let library = base_dir.join("library");
        let seed = shiori_core::test_support::create_historical_library(&library, schema_version)
            .expect("create historical library");
        let runtime = base_dir.join("runtime");
        let log = base_dir.join("core.log");
        let root = base_dir.join("import-root");
        fs::create_dir_all(&root).expect("import root");
        let envs = base_envs();
        let (proc, admin) = start_core_process(&library, &runtime, &log, &envs);
        (
            Self {
                _tmp: Some(tmp),
                base_dir,
                library,
                runtime,
                log,
                root,
                envs,
                proc: Some(proc),
                admin,
            },
            seed,
        )
    }

    /// Attaches to an already-created library/runtime (for example a restored
    /// backup path). The caller owns any temporary directory holding the paths.
    pub(crate) fn attach(
        base_dir: &Path,
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(String, String)],
    ) -> Self {
        let root = base_dir.join("attached-root");
        fs::create_dir_all(&root).expect("attached root");
        let (proc, admin) = start_core_process(library, runtime, log, envs);
        Self {
            _tmp: None,
            base_dir: base_dir.to_path_buf(),
            library: library.to_path_buf(),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            root,
            envs: envs.to_vec(),
            proc: Some(proc),
            admin,
        }
    }

    pub(crate) fn tmp_path(&self, name: &str) -> PathBuf {
        self.base_dir.join(name)
    }

    pub(crate) fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write root file");
    }

    pub(crate) fn add_root(&mut self) -> String {
        let root_path = fs::canonicalize(&self.root)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| self.root.to_string_lossy().into_owned());
        let existing = self.admin.admin_import_root_list().expect("list roots");
        if let Some(root) = existing
            .roots
            .iter()
            .find(|root| root.path == root_path || root.path == self.root.to_string_lossy())
        {
            return root.root_id.clone();
        }
        self.admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.root.to_string_lossy().into_owned(),
                    label: Some("phase7".to_string()),
                },
                None,
            )
            .expect("add root")
            .root
            .root_id
    }

    pub(crate) fn plan(&mut self, items: Vec<ImportManifestItem>) -> ImportPlanResult {
        let root_id = self.add_root();
        self.admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest { items },
                    preview_options: None,
                },
                None,
            )
            .expect("plan")
    }

    pub(crate) fn commit_plan(&mut self, plan: &ImportPlanResult) -> JobView {
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id.clone(),
                },
                None,
            )
            .expect("commit");
        wait_job(&mut self.admin, &commit.job_id)
    }

    pub(crate) fn import_items(&mut self, items: Vec<ImportManifestItem>) -> Vec<(String, String)> {
        let plan = self.plan(items);
        assert_eq!(plan.failure_count, 0, "plan failures: {plan:?}");
        let job = self.commit_plan(&plan);
        assert_eq!(job.status, JobStatus::Succeeded, "commit job: {job:?}");
        let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
            panic!("expected import_commit result");
        };
        commit
            .items
            .iter()
            .map(|item| {
                (
                    item.asset_id.clone().expect("asset id"),
                    item.version_id.clone().expect("version id"),
                )
            })
            .collect()
    }

    pub(crate) fn import_one(&mut self, item: ImportManifestItem) -> (String, String) {
        self.import_items(vec![item])
            .into_iter()
            .next()
            .expect("one imported item")
    }

    pub(crate) fn get_asset(&mut self, asset_id: &str) -> AssetView {
        self.admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.to_string(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .expect("assets get")
            .items
            .into_iter()
            .next()
            .expect("item")
            .asset
            .expect("asset")
    }

    pub(crate) fn issue_session(
        &mut self,
        kind: PrincipalKind,
        principal_id: &str,
        tier: CapabilityTier,
        adapter: &str,
    ) -> (String, String, ApiClient) {
        issue_session(
            &mut self.admin,
            &self.runtime,
            kind,
            principal_id,
            tier,
            adapter,
        )
    }

    pub(crate) fn stop(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            proc.stop();
        }
    }

    pub(crate) fn kill(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            proc.kill();
        }
    }

    pub(crate) fn restart(&mut self) {
        self.stop();
        let (proc, admin) = start_core_process(&self.library, &self.runtime, &self.log, &self.envs);
        self.proc = Some(proc);
        self.admin = admin;
    }

    pub(crate) fn set_env(&mut self, key: &str, value: Option<&str>) {
        self.envs.retain(|(existing, _)| existing != key);
        if let Some(value) = value {
            self.envs.push((key.to_string(), value.to_string()));
        }
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn issue_session(
    admin: &mut ApiClient,
    runtime: &Path,
    kind: PrincipalKind,
    principal_id: &str,
    tier: CapabilityTier,
    adapter: &str,
) -> (String, String, ApiClient) {
    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind,
                id: principal_id.to_string(),
                display_name: None,
            },
            adapter: adapter.to_string(),
            client_name: None,
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    let client = ApiClient::connect_data(runtime, issued.token.clone()).expect("data client");
    (issued.session.session_id, issued.token, client)
}
pub(crate) fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    shiori_testkit::wait::wait_job_terminal(admin, job_id)
}

pub(crate) fn wait_job_timeout(admin: &mut ApiClient, job_id: &str, timeout: Duration) -> JobView {
    shiori_testkit::wait::wait_job_terminal_with_timeout(admin, job_id, timeout)
}

pub(crate) fn open_db(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}
