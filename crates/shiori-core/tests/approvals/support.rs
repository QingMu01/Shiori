use super::*;

pub(crate) const TINY_PNG_HEX: &str = "89504e470d0a1a0a0000000d4948445200000004000000040806000000a9f19e7e0000001249444154789c63389162f41f1933902e0000029725d16361c04b0000000049454e44ae426082";

pub(crate) fn decode_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
        .collect()
}

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) samples_root: PathBuf,
    pub(crate) proc: Option<CoreServer>,
    pub(crate) admin: ApiClient,
    pub(crate) clock: String,
}

impl Workspace {
    pub(crate) fn start() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        fs::create_dir_all(&samples_root).expect("samples dir");
        let clock = "2026-12-19T10:00:00Z".to_string();
        let (proc, admin) = start_core_clock(&library, &runtime, &log, &clock);
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            samples_root,
            proc: Some(proc),
            admin,
            clock,
        }
    }

    pub(crate) fn restart_at(&mut self, clock: &str) {
        if let Some(mut proc) = self.proc.take() {
            proc.stop();
        }
        self.clock = clock.to_string();
        let (proc, admin) = start_core_clock(&self.library, &self.runtime, &self.log, clock);
        self.proc = Some(proc);
        self.admin = admin;
    }

    pub(crate) fn temp_path(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }

    pub(crate) fn add_import_root(&mut self) -> String {
        let existing = self
            .admin
            .admin_import_root_list()
            .expect("list import roots")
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
            .expect("add import root")
            .root
            .root_id
    }

    pub(crate) fn import_static_assets(&mut self, count: usize) -> Vec<(String, String)> {
        let root_id = self.add_import_root();
        let bytes = decode_hex(TINY_PNG_HEX);
        let mut items = Vec::with_capacity(count);
        for index in 0..count {
            let name = format!("img-{index:02}.png");
            fs::write(self.samples_root.join(&name), &bytes).expect("write png");
            items.push(ImportManifestItem {
                source: name,
                files: None,
                metadata: Some(MetadataFields {
                    title: Some(format!("测试图{index}")),
                    ..MetadataFields::default()
                }),
                placement: None,
                frame_structure: Some(FrameStructureSpec {
                    mode: FrameStructureMode::Single,
                    grid: None,
                    empty_keys: None,
                    frames: None,
                    sequences: None,
                }),
            });
        }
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
        assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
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
        let result = match job.result.expect("job result") {
            JobResult::ImportCommit(result) => result,
            other => panic!("unexpected job result {other:?}"),
        };
        result
            .items
            .into_iter()
            .map(|item| {
                (
                    item.asset_id.expect("asset id"),
                    item.version_id.expect("version id"),
                )
            })
            .collect()
    }

    pub(crate) fn wait_job(&mut self, job_id: &str) -> JobView {
        shiori_testkit::wait::wait_job_terminal(&mut self.admin, job_id)
    }

    pub(crate) fn issue(&mut self, subject: &str, tier: CapabilityTier) -> IssueSessionResult {
        self.admin
            .admin_session_issue(&IssueSessionParams {
                principal: PrincipalRef {
                    kind: PrincipalKind::Ai,
                    id: subject.to_string(),
                    display_name: None,
                },
                adapter: "mcp".to_string(),
                client_name: None,
                tier: Some(tier),
                scope: None,
                ttl_seconds: Some(86400),
                quota: None,
            })
            .expect("issue session")
    }

    pub(crate) fn data_client(&self, token: &str) -> ApiClient {
        ApiClient::connect_data(&self.runtime, token.to_string()).expect("connect data")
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
            .expect("assets.get")
            .items
            .into_iter()
            .next()
            .expect("item")
            .asset
            .expect("asset")
    }

    pub(crate) fn events(&mut self) -> Vec<Event> {
        self.admin
            .events_read(&EventsReadParams {
                after_seq: Some(0),
                limit: Some(500),
            })
            .expect("events.read")
            .events
    }

    pub(crate) fn audit(&mut self) -> Vec<AuditEventView> {
        self.admin
            .admin_audit_read(&AuditReadParams {
                after_seq: Some(0),
                limit: Some(500),
                asset_id: None,
                session_id: None,
                command: None,
                result: None,
            })
            .expect("audit.read")
            .events
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            proc.stop();
        }
    }
}

pub(crate) fn start_core_clock(
    library: &Path,
    runtime: &Path,
    log: &Path,
    clock: &str,
) -> (CoreServer, ApiClient) {
    CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", clock),
        ],
    )
}
