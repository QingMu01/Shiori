use super::*;

pub(crate) const TEST_CLOCK: &str = "2026-12-23T12:00:00Z";

pub(crate) fn open_db(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

pub(crate) fn wait_export_stage_ready(gate_dir: &Path, job_id: &str, attempt: u32) {
    let ready = gate_dir.join(job_id).join(format!("ready-{attempt}"));
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready.is_file() {
        assert!(
            Instant::now() < deadline,
            "export attempt {attempt} did not reach the stage gate"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub(crate) fn release_export_stage_gate(gate_dir: &Path, job_id: &str, attempt: u32) {
    let job_dir = gate_dir.join(job_id);
    fs::create_dir_all(&job_dir).expect("create export gate dir");
    fs::write(job_dir.join(format!("release-{attempt}")), b"release").expect("release export gate");
}

pub(crate) fn copy_dir_recursive(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create dest");
    for entry in fs::read_dir(source).expect("read source") {
        let entry = entry.expect("entry");
        let kind = entry.file_type().expect("file type");
        let dest = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_dir_recursive(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).expect("copy file");
        }
    }
}

pub(crate) fn rehash_manifest(backup_dir: &Path, mutate: impl FnOnce(&mut Value)) {
    let manifest_path = backup_dir.join("backup.json");
    let bytes = fs::read(&manifest_path).expect("manifest");
    let mut value: Value = serde_json::from_slice(&bytes).expect("manifest json");
    let catalog_bytes = fs::read(backup_dir.join("catalog.db")).expect("catalog");
    let catalog_sha = shiori_core::process::auth::sha256_hex(&catalog_bytes);
    value["catalog_sha256"] = Value::String(catalog_sha);
    mutate(&mut value);
    let canonical = shiori_core::storage::canonical_json::canonical_json_bytes(&value)
        .expect("canonical manifest");
    fs::write(&manifest_path, canonical).expect("write manifest");
}

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) samples_root: PathBuf,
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
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        fs::create_dir_all(&samples_root).expect("samples root");
        samples::write_sample_tree(&samples_root).expect("write sample tree");
        let mut envs: Vec<(String, String)> = vec![
            ("SHIORI_ALLOW_TEST_FAULTS".to_string(), "1".to_string()),
            (
                "SHIORI_TEST_CLOCK_RFC3339".to_string(),
                TEST_CLOCK.to_string(),
            ),
        ];
        for (key, value) in extra_envs {
            envs.push(((*key).to_string(), (*value).to_string()));
        }
        let borrowed: Vec<(&str, &str)> = envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &library,
            &runtime,
            &log,
            &borrowed,
        );
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            samples_root,
            envs,
            proc: Some(proc),
            admin,
        }
    }

    pub(crate) fn tmp_path(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }

    pub(crate) fn stop(&mut self) {
        if let Some(mut process) = self.proc.take() {
            process.stop();
        }
    }

    pub(crate) fn restart(&mut self) {
        self.stop();
        let borrowed: Vec<(&str, &str)> = self
            .envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (process, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &self.library,
            &self.runtime,
            &self.log,
            &borrowed,
        );
        self.proc = Some(process);
        self.admin = admin;
    }

    pub(crate) fn add_import_root(&mut self) -> String {
        let existing = self
            .admin
            .admin_import_root_list()
            .expect("list roots")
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
            .expect("add root")
            .root
            .root_id
    }

    pub(crate) fn import_item(&mut self, item: ImportManifestItem) -> (String, String) {
        let root_id = self.add_import_root();
        let plan = self
            .admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest { items: vec![item] },
                    preview_options: None,
                },
                None,
            )
            .expect("plan import");
        assert_eq!(plan.failure_count, 0, "plan failed: {:?}", plan.items);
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
        match job.result.expect("job result") {
            JobResult::ImportCommit(result) => {
                let item = result.items.into_iter().next().expect("import item");
                (
                    item.asset_id.expect("asset id"),
                    item.version_id.expect("version id"),
                )
            }
            other => panic!("unexpected result {other:?}"),
        }
    }

    pub(crate) fn import_sample(&mut self, code: SampleCode) -> (String, String) {
        self.import_item(samples::sample_manifest_item(code))
    }

    pub(crate) fn import_named(
        &mut self,
        code: SampleCode,
        placement: Option<&str>,
        title: &str,
        tags: &[&str],
        series: Option<&str>,
    ) -> (String, String) {
        let mut item = samples::sample_manifest_item(code);
        item.metadata = Some(MetadataFields {
            title: Some(title.to_string()),
            summary: Some(format!("summary of {title}")),
            description: Some(format!("description of {title}")),
            series: series.map(str::to_string),
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            ..MetadataFields::default()
        });
        item.placement = placement.map(|path| Placement {
            path: path.to_string(),
        });
        self.import_item(item)
    }

    pub(crate) fn import_custom(
        &mut self,
        code: SampleCode,
        placement: Option<&str>,
        metadata: MetadataFields,
    ) -> (String, String) {
        let mut item = samples::sample_manifest_item(code);
        item.metadata = Some(metadata);
        item.placement = placement.map(|path| Placement {
            path: path.to_string(),
        });
        self.import_item(item)
    }

    pub(crate) fn wait_job(&mut self, job_id: &str) -> JobView {
        shiori_testkit::wait::wait_job_terminal(&mut self.admin, job_id)
    }

    pub(crate) fn issue_session(
        &mut self,
        principal_id: &str,
        tier: CapabilityTier,
    ) -> (String, ApiClient) {
        let issued = self
            .admin
            .admin_session_issue(&IssueSessionParams {
                principal: PrincipalRef {
                    kind: PrincipalKind::Ai,
                    id: principal_id.to_string(),
                    display_name: None,
                },
                adapter: "test".to_string(),
                client_name: None,
                tier: Some(tier),
                scope: None,
                ttl_seconds: Some(3600),
                quota: None,
            })
            .expect("issue session");
        let client =
            ApiClient::connect_data(&self.runtime, issued.token.clone()).expect("connect data");
        (issued.session.session_id, client)
    }

    pub(crate) fn get_asset(&mut self, asset_id: &str) -> AssetGetItemResult {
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
    }
}

pub(crate) fn rights_update(known: bool, value: Option<&str>) -> RightsFieldUpdate {
    RightsFieldUpdate {
        known,
        value: value.map(str::to_string),
    }
}

pub(crate) fn revise(
    admin: &mut ApiClient,
    asset_id: &str,
    expected_revision: u64,
    updates: &[(&str, RightsFieldUpdate)],
    key: Option<&str>,
) -> Result<RightsView, ClientError> {
    let mut map = BTreeMap::new();
    for (field, update) in updates {
        map.insert((*field).to_string(), update.clone());
    }
    admin.admin_rights_revise(
        &AdminRightsReviseParams {
            asset_id: asset_id.to_string(),
            expected_revision,
            updates: map,
            reason: Some("test revise".to_string()),
        },
        key,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rule_params(
    principal_kind: PrincipalKind,
    principal_id: &str,
    effect: AccessEffect,
    resource_scope: AccessResourceScope,
    asset_ids: Option<&[&str]>,
    placement_prefix: Option<&str>,
    field_scope: AccessFieldScope,
    fields: Option<&[&str]>,
    collection_scope: AccessCollectionScope,
    collection_ids: Option<&[&str]>,
) -> AccessRuleSetParams {
    AccessRuleSetParams {
        rule_id: None,
        expected_revision: None,
        principal_kind,
        principal_id: principal_id.to_string(),
        effect,
        resource_scope,
        asset_ids: asset_ids.map(|items| items.iter().map(|item| (*item).to_string()).collect()),
        placement_prefix: placement_prefix.map(str::to_string),
        field_scope,
        fields: fields.map(|items| items.iter().map(|item| (*item).to_string()).collect()),
        collection_scope,
        collection_ids: collection_ids
            .map(|items| items.iter().map(|item| (*item).to_string()).collect()),
    }
}

pub(crate) fn allow_assets(
    admin: &mut ApiClient,
    principal_id: &str,
    asset_ids: &[&str],
) -> AccessRuleSetResult {
    admin
        .admin_access_rule_set(
            &rule_params(
                PrincipalKind::Ai,
                principal_id,
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(asset_ids),
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            ),
            None,
        )
        .expect("allow rule")
}

pub(crate) fn set_rule(
    admin: &mut ApiClient,
    params: AccessRuleSetParams,
    key: Option<&str>,
) -> AccessRuleSetResult {
    admin
        .admin_access_rule_set(&params, key)
        .expect("access rule set")
}

pub(crate) struct AnalysisStub {
    pub(crate) endpoint: String,
    pub(crate) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) handle: Option<std::thread::JoinHandle<()>>,
}

impl AnalysisStub {
    pub(crate) fn start() -> Self {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let server_stop = std::sync::Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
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
                                        && let Some(pos) =
                                            raw.windows(4).position(|window| window == b"\r\n\r\n")
                                    {
                                        header_end = Some(pos + 4);
                                        for line in
                                            String::from_utf8_lossy(&raw[..pos]).lines().skip(1)
                                        {
                                            if let Some((name, value)) = line.split_once(':')
                                                && name
                                                    .trim()
                                                    .eq_ignore_ascii_case("content-length")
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
                        let Some(end) = header_end else { continue };
                        let body = &raw[end..(end + content_length).min(raw.len())];
                        let Ok(request) = serde_json::from_slice::<Value>(body) else {
                            continue;
                        };
                        let task_kind = request["task_kind"].as_str().unwrap_or("");
                        let response = match task_kind {
                            "semantic_analysis" => {
                                let keys: Vec<String> = request["input"]["frame_manifest"]
                                    .as_array()
                                    .map(|items| {
                                        items
                                            .iter()
                                            .filter_map(|item| {
                                                item["frame_key"].as_str().map(str::to_string)
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                json!({
                                    "summary": "UniqueSemanticPhrase",
                                    "description": "stub semantic description",
                                    "tags": [],
                                    "applicable_scenes": [],
                                    "confidence": 0.9,
                                    "frames_seen": keys,
                                })
                            }
                            "ocr" => {
                                let frame_key =
                                    request["unit"]["frame_key"].as_str().unwrap_or("f00");
                                json!({
                                    "frame_key": frame_key,
                                    "regions": [{
                                        "text": "SecretOcrText",
                                        "region": {"x": 0, "y": 0, "width": 8, "height": 8},
                                        "confidence": 0.9
                                    }],
                                    "frames_seen": [frame_key],
                                    "confidence": 0.9
                                })
                            }
                            _ => json!({"embedding": [1.0, 0.0, 0.0, 0.0]}),
                        };
                        let bytes = serde_json::to_vec(&response).unwrap_or_default();
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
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

impl Drop for AnalysisStub {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) fn assert_downstream_visible(events: &[Event], seq: u64) {
    assert!(
        events.iter().any(|event| event.seq > seq),
        "page reports has_more only when a later visible event exists"
    );
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}
