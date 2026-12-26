//! Phase 4.3 integration tests: rights facts and independent read access.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

const TEST_CLOCK: &str = "2026-12-23T12:00:00Z";

fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

struct CoreProc {
    child: Child,
    pub runtime: PathBuf,
    pub log: PathBuf,
    finished: bool,
}

impl CoreProc {
    fn start_env(
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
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
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut proc = Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        };
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = proc.child.try_wait().expect("try_wait") {
                proc.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&proc.runtime)
                && client.admin_server_info().is_ok()
            {
                return (proc, client);
            }
            if Instant::now() >= deadline {
                panic!(
                    "core did not become ready; log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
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

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn open_db(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

fn wait_export_stage_ready(gate_dir: &Path, job_id: &str, attempt: u32) {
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

fn release_export_stage_gate(gate_dir: &Path, job_id: &str, attempt: u32) {
    let job_dir = gate_dir.join(job_id);
    fs::create_dir_all(&job_dir).expect("create export gate dir");
    fs::write(job_dir.join(format!("release-{attempt}")), b"release").expect("release export gate");
}

fn copy_dir_recursive(source: &Path, destination: &Path) {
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

fn rehash_manifest(backup_dir: &Path, mutate: impl FnOnce(&mut Value)) {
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    samples_root: PathBuf,
    envs: Vec<(String, String)>,
    proc: Option<CoreProc>,
    admin: ApiClient,
}

impl Workspace {
    fn start() -> Self {
        Self::start_env(&[])
    }

    fn start_env(extra_envs: &[(&str, &str)]) -> Self {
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
        let (proc, admin) = CoreProc::start_env(&library, &runtime, &log, &borrowed);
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

    fn tmp_path(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }

    fn restart(&mut self) {
        self.stop();
        let borrowed: Vec<(&str, &str)> = self
            .envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreProc::start_env(&self.library, &self.runtime, &self.log, &borrowed);
        self.proc = Some(proc);
        self.admin = admin;
    }

    fn add_import_root(&mut self) -> String {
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

    fn import_item(&mut self, item: ImportManifestItem) -> (String, String) {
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

    fn import_sample(&mut self, code: SampleCode) -> (String, String) {
        self.import_item(samples::sample_manifest_item(code))
    }

    fn import_named(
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

    fn import_custom(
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

    fn wait_job(&mut self, job_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.to_string(),
                })
                .expect("jobs.get");
            if job.status.is_terminal() {
                return job;
            }
            assert!(Instant::now() < deadline, "job timeout: {job:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn issue_session(&mut self, principal_id: &str, tier: CapabilityTier) -> (String, ApiClient) {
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

    fn get_asset(&mut self, asset_id: &str) -> AssetGetItemResult {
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

fn rights_update(known: bool, value: Option<&str>) -> RightsFieldUpdate {
    RightsFieldUpdate {
        known,
        value: value.map(str::to_string),
    }
}

fn revise(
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
fn rule_params(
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

fn allow_assets(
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

fn set_rule(
    admin: &mut ApiClient,
    params: AccessRuleSetParams,
    key: Option<&str>,
) -> AccessRuleSetResult {
    admin
        .admin_access_rule_set(&params, key)
        .expect("access rule set")
}

#[test]
fn schema_v16_to_v17_migration_seeds_rights_and_new_assets_are_seeded() {
    let mut ws = Workspace::start();
    let (asset_id, _version_id) = ws.import_named(
        SampleCode::A,
        None,
        "Migrated asset",
        &["tag-one"],
        Some("series-x"),
    );
    let rights = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: asset_id.clone(),
            include_history: Some(true),
        })
        .expect("rights get");
    assert_eq!(rights.revision, 1);
    assert_eq!(rights.status, RightsStatus::Unknown);
    assert_eq!(rights.fields.len(), 7);
    assert!(rights.fields.values().all(|field| !field.known));
    let history = rights.history.expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].revision, 1);
    assert_eq!(history[0].source.policy.as_deref(), Some("schema_v17_seed"));
    assert_eq!(history[0].changes.len(), 0);

    ws.stop();
    {
        let db = open_db(&ws.library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE asset_rights_history;
             DROP TABLE asset_rights;
             DROP TABLE access_rules;
             DELETE FROM settings WHERE key = 'access_generation';
             DROP TABLE IF EXISTS content_units;
             DROP TABLE IF EXISTS content_profiles;
             DROP TABLE IF EXISTS media_frames;
             DROP TABLE IF EXISTS timed_tracks;
             DROP TABLE IF EXISTS media_checkpoints;
             CREATE TABLE assets_downgraded AS SELECT * FROM assets;
             CREATE UNIQUE INDEX idx_assets_downgraded_pk ON assets_downgraded(asset_id);
             DROP TABLE assets;
             ALTER TABLE assets_downgraded RENAME TO assets;
             CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
             CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);
             DROP TABLE IF EXISTS asset_classes;
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade to v16");
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(16);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
    ws.restart();
    assert_eq!(ws.admin.server_info().unwrap().library_schema_version, 23);
    let migrated = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: asset_id.clone(),
            include_history: Some(true),
        })
        .expect("rights after migration");
    assert_eq!(migrated.revision, 1);
    assert_eq!(migrated.status, RightsStatus::Unknown);
    assert!(migrated.fields.values().all(|field| !field.known));
    let history = migrated.history.expect("migrated history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].source.policy.as_deref(), Some("schema_v17_seed"));
    assert_eq!(
        history[0].source.principal_id.as_deref(),
        Some("schema_v17_seed")
    );
    assert_eq!(history[0].source.kind, shiori_api::FieldSourceKind::System);
    let asset = ws.get_asset(&asset_id).asset.expect("asset preserved");
    assert_eq!(
        asset.metadata.fields.title.as_deref(),
        Some("Migrated asset")
    );
    assert_eq!(asset.metadata.fields.tags, vec!["tag-one".to_string()]);
    assert_eq!(asset.metadata.fields.series.as_deref(), Some("series-x"));
    {
        let db = open_db(&ws.library);
        let generation: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'access_generation'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(generation, "0");
        let asset_count: i64 = db
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(asset_count, 1);
        let rights_count: i64 = db
            .query_row("SELECT COUNT(*) FROM asset_rights", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rights_count, 1);
    }
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v16-to-v23-")),
        "{backups:?}"
    );

    // New assets (including save_as) get a revision-1 unknown seed with the
    // same source shape as the migration seed.
    let (second_id, _) = ws.import_sample(SampleCode::B);
    let second = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: second_id.clone(),
            include_history: Some(true),
        })
        .expect("second rights");
    assert_eq!(second.revision, 1);
    assert!(second.fields.values().all(|field| !field.known));
    let second_history = second.history.expect("second history");
    assert_eq!(second_history.len(), 1);
    assert_eq!(
        second_history[0].source.principal_id.as_deref(),
        Some("schema_v17_seed")
    );
    {
        let db = open_db(&ws.library);
        let source_json = |asset: &str| -> Value {
            let raw: String = db
                .query_row(
                    "SELECT source_json FROM asset_rights_history
                     WHERE asset_id = ?1 AND revision = 1",
                    rusqlite::params![asset],
                    |row| row.get(0),
                )
                .unwrap();
            let parsed: Value = serde_json::from_str(&raw).unwrap();
            parsed
        };
        let migrated_source = source_json(&asset_id);
        let runtime_source = source_json(&second_id);
        let keys = |value: &Value| -> Vec<String> {
            value
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect()
        };
        assert_eq!(keys(&migrated_source), keys(&runtime_source));
        assert_eq!(migrated_source["principal_id"], json!("schema_v17_seed"));
        assert_eq!(runtime_source["principal_id"], json!("schema_v17_seed"));
        assert_eq!(migrated_source["policy"], json!("schema_v17_seed"));
        assert_eq!(runtime_source["policy"], json!("schema_v17_seed"));
    }
}

#[test]
fn rights_revise_validation_status_idempotency_audit_and_metadata_isolation() {
    let mut ws = Workspace::start();
    let (asset_id, _) = ws.import_sample(SampleCode::A);
    let before_gen = ws.admin.server_info().unwrap().index_generation;

    let view = revise(
        &mut ws.admin,
        &asset_id,
        1,
        &[
            (
                "source_credential",
                rights_update(true, Some("license-cert-17")),
            ),
            ("license_scope", rights_update(true, Some("commercial"))),
            (
                "valid_from",
                rights_update(true, Some("2026-12-23T10:00:00+02:00")),
            ),
            (
                "valid_until",
                rights_update(true, Some("2026-12-23T13:00:00+00:00")),
            ),
            (
                "responsible_party",
                rights_update(true, Some("rights-team")),
            ),
            ("review_status", rights_update(true, Some("accepted"))),
            ("note", rights_update(true, Some("checked by legal"))),
        ],
        None,
    )
    .expect("revise");
    assert_eq!(view.revision, 2);
    assert_eq!(view.status, RightsStatus::Valid);
    assert_eq!(
        view.fields["valid_from"].value.as_deref(),
        Some("2026-12-23T08:00:00Z")
    );
    assert_eq!(
        view.fields["valid_until"].value.as_deref(),
        Some("2026-12-23T13:00:00Z")
    );
    assert_eq!(
        view.fields["review_status"].value.as_deref(),
        Some("accepted")
    );
    assert_eq!(
        view.field_sources["license_scope"].policy.as_deref(),
        Some("rights_revise")
    );
    assert_eq!(
        view.field_sources["license_scope"].reason.as_deref(),
        Some("test revise")
    );
    assert_eq!(
        view.field_sources["license_scope"].kind,
        FieldSourceKind::Admin
    );
    assert!(ws.admin.server_info().unwrap().index_generation > before_gen);
    {
        let db = open_db(&ws.library);
        let epochs: (Option<i64>, Option<i64>) = db
            .query_row(
                "SELECT valid_from_epoch, valid_until_epoch FROM asset_rights WHERE asset_id = ?1",
                rusqlite::params![asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(epochs.0, Some(1798012800));
        assert_eq!(epochs.1, Some(1798030800));
        let audit: (String, String) = db
            .query_row(
                "SELECT command, detail_json FROM audit_events
                 WHERE command IN ('admin.rights.revise', 'admin.rights.revise')
                 ORDER BY seq DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(audit.0, "admin.rights.revise");
        let detail: Value = serde_json::from_str(&audit.1).unwrap();
        assert_eq!(detail["revision"], json!(2));
        assert_eq!(detail["changed_fields"].as_array().unwrap().len(), 7);
    }
    let events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .expect("events");
    assert!(events.events.iter().any(|event| {
        event.event_type == "asset.rights_updated"
            && event.data["asset_id"] == json!(asset_id)
            && event.data["revision"] == json!(2)
    }));

    // Invalid inputs.
    let date_only = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("valid_until", rights_update(true, Some("2026-12-24")))],
        None,
    ));
    assert_eq!(date_only.code, ErrorCode::InvalidRequest);
    let missing_value = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(true, None))],
        None,
    ));
    assert_eq!(missing_value.code, ErrorCode::InvalidRequest);
    let value_not_allowed = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(false, Some("still here")))],
        None,
    ));
    assert_eq!(value_not_allowed.code, ErrorCode::InvalidRequest);
    let unknown_field = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("royalty_rate", rights_update(true, Some("5%")))],
        None,
    ));
    assert_eq!(unknown_field.code, ErrorCode::InvalidRequest);
    let bad_review = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("review_status", rights_update(true, Some("maybe")))],
        None,
    ));
    assert_eq!(bad_review.code, ErrorCode::InvalidRequest);

    // Unknown names in a `fields` array use the standard field-level error.
    let bad_get_fields = expect_api_error(ws.admin.call_value(
        "assets.rights.get",
        json!({"asset_id": asset_id, "fields": ["royalty_rate"]}),
        None,
    ));
    assert_eq!(bad_get_fields.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_get_fields.details["field"], json!("fields"));
    assert_eq!(bad_get_fields.details["reason"], json!("unknown_field"));
    assert_eq!(bad_get_fields.details["value"], json!("royalty_rate"));
    let bad_revert_fields = expect_api_error(ws.admin.call_value(
        "admin.rights.revert",
        json!({
            "asset_id": asset_id,
            "expected_revision": 2,
            "to_revision": 1,
            "fields": ["royalty_rate"]
        }),
        None,
    ));
    assert_eq!(bad_revert_fields.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_revert_fields.details["field"], json!("fields"));
    assert_eq!(bad_revert_fields.details["reason"], json!("unknown_field"));
    assert_eq!(bad_revert_fields.details["value"], json!("royalty_rate"));

    // assets.rights.get is an ordinary read-only method: admin reads are not
    // written as business audit records.
    ws.admin
        .assets_rights_get(&RightsGetParams {
            asset_id: asset_id.clone(),
            fields: None,
            include_history: None,
        })
        .expect("admin assets.rights.get");
    let read_audits = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.rights.get".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit read");
    assert!(read_audits.events.is_empty(), "{read_audits:?}");

    let stale = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        1,
        &[("note", rights_update(true, Some("stale")))],
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(stale.details["current"]["revision"], json!(2));

    // Idempotent replay and key reuse conflict.
    let replayed = revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(true, Some("idempotent")))],
        Some("rights-key-1"),
    )
    .expect("idempotent revise");
    assert_eq!(replayed.revision, 3);
    let again = revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(true, Some("idempotent")))],
        Some("rights-key-1"),
    )
    .expect("replay");
    assert_eq!(again.revision, 3);
    let conflict = expect_api_error(revise(
        &mut ws.admin,
        &asset_id,
        2,
        &[("note", rights_update(true, Some("different")))],
        Some("rights-key-1"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);

    // Boundary: now >= valid_until is expired.
    let expired = revise(
        &mut ws.admin,
        &asset_id,
        3,
        &[(
            "valid_until",
            rights_update(true, Some("2026-12-23T12:00:00Z")),
        )],
        None,
    )
    .expect("boundary revise");
    assert_eq!(expired.status, RightsStatus::Expired);
    let unknown = revise(
        &mut ws.admin,
        &asset_id,
        4,
        &[("valid_until", rights_update(false, None))],
        None,
    )
    .expect("unknown until");
    assert_eq!(unknown.status, RightsStatus::Unknown);
    assert!(!unknown.fields["valid_until"].known);

    let full = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: asset_id.clone(),
            include_history: Some(true),
        })
        .expect("full history");
    let history = full.history.expect("history");
    assert_eq!(history.len(), 5);
    assert_eq!(
        history
            .last()
            .unwrap()
            .changes
            .iter()
            .map(|change| change.field.as_str())
            .collect::<Vec<_>>(),
        vec!["valid_until"]
    );

    // Data sessions can read rights (read_only) but cannot write them.
    let (_sid, mut data) = ws.issue_session("rights-reader", CapabilityTier::MetadataWrite);
    let data_view = data
        .assets_rights_get(&RightsGetParams {
            asset_id: asset_id.clone(),
            fields: None,
            include_history: None,
        })
        .expect("data rights get");
    assert_eq!(data_view.revision, 5);
    let denied_write = expect_api_error(data.admin_rights_revise(
        &AdminRightsReviseParams {
            asset_id: asset_id.clone(),
            expected_revision: 5,
            updates: BTreeMap::new(),
            reason: None,
        },
        None,
    ));
    assert_eq!(denied_write.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        data_view.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );

    // metadata_write cannot edit rights facts.
    let patch = data
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        unknown: BTreeMap::from([("license_scope".to_string(), json!("public"))]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("metadata patch response");
    assert_eq!(patch.failure_count, 1);
    let error = patch.items[0].error.as_ref().expect("error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("field_not_writable"));
    let after = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id,
            include_history: None,
        })
        .expect("rights unchanged");
    assert_eq!(
        after.fields["license_scope"].value.as_deref(),
        Some("commercial")
    );
}

#[test]
fn rights_backfill_revert_and_query_filters_and_facets() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_sample(SampleCode::A);
    let (b, _) = ws.import_sample(SampleCode::B);
    let (c, _) = ws.import_sample(SampleCode::C);
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![
                    UpdateMetadataItem {
                        asset_id: a.clone(),
                        expected_metadata_revision: 1,
                        expected_version: None,
                        mode: None,
                        patch: MetadataPatch {
                            tags_add: Some(vec!["alpha".to_string()]),
                            ..MetadataPatch::default()
                        },
                    },
                    UpdateMetadataItem {
                        asset_id: b.clone(),
                        expected_metadata_revision: 1,
                        expected_version: None,
                        mode: None,
                        patch: MetadataPatch {
                            tags_add: Some(vec!["beta".to_string()]),
                            ..MetadataPatch::default()
                        },
                    },
                ],
            },
            None,
        )
        .expect("tags");

    revise(
        &mut ws.admin,
        &a,
        1,
        &[
            ("license_scope", rights_update(true, Some("owned"))),
            (
                "valid_until",
                rights_update(true, Some("2026-12-24T00:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("alice"))),
            ("review_status", rights_update(true, Some("accepted"))),
            ("note", rights_update(true, Some("original note"))),
        ],
        None,
    )
    .expect("seed A rights");
    revise(
        &mut ws.admin,
        &b,
        1,
        &[
            (
                "valid_until",
                rights_update(true, Some("2026-12-23T11:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("bob"))),
            ("review_status", rights_update(true, Some("rejected"))),
        ],
        None,
    )
    .expect("seed B rights");
    revise(
        &mut ws.admin,
        &c,
        1,
        &[("review_status", rights_update(true, Some("unknown")))],
        None,
    )
    .expect("seed C review");

    // Dry-run backfill reports would-update/would-unchanged and writes nothing.
    let items = vec![
        AdminRightsBackfillItem {
            asset_id: a.clone(),
            expected_revision: None,
            updates: BTreeMap::from([
                (
                    "license_scope".to_string(),
                    rights_update(true, Some("free")),
                ),
                (
                    "note".to_string(),
                    rights_update(true, Some("backfilled note")),
                ),
            ]),
        },
        AdminRightsBackfillItem {
            asset_id: b.clone(),
            expected_revision: None,
            updates: BTreeMap::from([
                (
                    "license_scope".to_string(),
                    rights_update(true, Some("free")),
                ),
                ("note".to_string(), rights_update(true, Some("b note"))),
            ]),
        },
    ];
    let dry = ws
        .admin
        .admin_rights_backfill(
            &AdminRightsBackfillParams {
                dry_run: Some(true),
                atomic: Some(false),
                batch_id: Some("batch-dry".to_string()),
                items: items.clone(),
            },
            None,
        )
        .expect("dry backfill");
    assert!(dry.dry_run);
    assert_eq!(dry.success_count, 2);
    assert_eq!(dry.failure_count, 0);
    assert_eq!(
        dry.items[0].status,
        RightsBackfillItemStatus::WouldUnchanged
    );
    assert_eq!(
        dry.items[0].skipped_fields,
        vec!["license_scope".to_string(), "note".to_string()]
    );
    assert_eq!(dry.items[1].status, RightsBackfillItemStatus::WouldUpdate);
    assert_eq!(
        dry.items[1].changed_fields,
        vec!["license_scope".to_string(), "note".to_string()]
    );
    assert_eq!(
        ws.admin
            .admin_rights_get(&AdminRightsGetParams {
                asset_id: a.clone(),
                include_history: None,
            })
            .unwrap()
            .fields["license_scope"]
            .value
            .as_deref(),
        Some("owned")
    );

    // Non-dry: known fields are skipped, unknown fields filled; source records batch id.
    let applied = ws
        .admin
        .admin_rights_backfill(
            &AdminRightsBackfillParams {
                dry_run: None,
                atomic: None,
                batch_id: Some("batch-42".to_string()),
                items: items.clone(),
            },
            Some("backfill-key-1"),
        )
        .expect("backfill");
    assert_eq!(applied.batch_id, "batch-42");
    assert_eq!(applied.items[0].status, RightsBackfillItemStatus::Unchanged);
    assert_eq!(
        applied.items[0].skipped_fields,
        vec!["license_scope".to_string(), "note".to_string()]
    );
    assert!(applied.items[0].changed_fields.is_empty());
    assert_eq!(applied.items[1].status, RightsBackfillItemStatus::Updated);
    let a_view = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: a.clone(),
            include_history: Some(true),
        })
        .unwrap();
    assert_eq!(
        a_view.fields["license_scope"].value.as_deref(),
        Some("owned")
    );
    assert_eq!(
        a_view.fields["note"].value.as_deref(),
        Some("original note")
    );
    let b_view = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: b.clone(),
            include_history: Some(true),
        })
        .unwrap();
    assert_eq!(
        b_view.fields["license_scope"].value.as_deref(),
        Some("free")
    );
    assert_eq!(b_view.fields["note"].value.as_deref(), Some("b note"));
    let last_history = b_view.history.as_ref().unwrap().last().unwrap();
    assert_eq!(
        last_history.source.policy.as_deref(),
        Some("rights_backfill")
    );
    assert_eq!(last_history.source.batch_id.as_deref(), Some("batch-42"));
    // Replay same key returns same result.
    let replay = ws
        .admin
        .admin_rights_backfill(
            &AdminRightsBackfillParams {
                dry_run: None,
                atomic: None,
                batch_id: Some("batch-42".to_string()),
                items: items.clone(),
            },
            Some("backfill-key-1"),
        )
        .expect("backfill replay");
    assert_eq!(replay.batch_id, "batch-42");
    let events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .unwrap();
    assert!(events.events.iter().any(|event| {
        event.event_type == "asset.rights_backfilled"
            && event.data["asset_id"] == json!(b)
            && event.data["batch_id"] == json!("batch-42")
    }));

    // Atomic backfill rolls everything back when one item fails.
    let before_notes = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: c.clone(),
            include_history: None,
        })
        .unwrap()
        .revision;
    let atomic = expect_api_error(ws.admin.admin_rights_backfill(
        &AdminRightsBackfillParams {
            dry_run: None,
            atomic: Some(true),
            batch_id: Some("batch-atomic".to_string()),
            items: vec![
                AdminRightsBackfillItem {
                    asset_id: c.clone(),
                    expected_revision: None,
                    updates: BTreeMap::from([(
                        "responsible_party".to_string(),
                        rights_update(true, Some("carol")),
                    )]),
                },
                AdminRightsBackfillItem {
                    asset_id: "missing-asset".to_string(),
                    expected_revision: None,
                    updates: BTreeMap::from([(
                        "note".to_string(),
                        rights_update(true, Some("nope")),
                    )]),
                },
            ],
        },
        None,
    ));
    assert_eq!(atomic.code, ErrorCode::Conflict);
    assert_eq!(atomic.details["reason"], json!("atomic_batch_aborted"));
    let c_view = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: c.clone(),
            include_history: None,
        })
        .unwrap();
    assert_eq!(c_view.revision, before_notes);
    assert!(!c_view.fields["responsible_party"].known);

    // Revise A twice so a revert to revision 3 restores an explicit unknown.
    revise(
        &mut ws.admin,
        &a,
        2,
        &[("note", rights_update(false, None))],
        None,
    )
    .expect("note unknown");
    revise(
        &mut ws.admin,
        &a,
        3,
        &[("note", rights_update(true, Some("changed note")))],
        None,
    )
    .expect("note changed");
    // Revert A to revision 3 only for selected fields; history is retained.
    let target_revision = 3;
    let reverted = ws
        .admin
        .admin_rights_revert(
            &AdminRightsRevertParams {
                asset_id: a.clone(),
                expected_revision: 4,
                to_revision: target_revision,
                fields: Some(vec![RightsField::Note]),
                reason: Some("rollback note".to_string()),
            },
            None,
        )
        .expect("revert");
    assert_eq!(reverted.revision, 5);
    assert!(!reverted.fields["note"].known);
    assert_eq!(
        reverted.fields["license_scope"].value.as_deref(),
        Some("owned")
    );
    let history = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: a.clone(),
            include_history: Some(true),
        })
        .unwrap()
        .history
        .unwrap();
    assert_eq!(history.len(), 5);
    assert_eq!(history[4].source.policy.as_deref(), Some("rights_revert"));
    assert_eq!(history[4].changes[0].field, "note");

    // Search filters: unknown facts never match explicit filters.
    let search_ids = |admin: &mut ApiClient, filters: Value| -> Vec<String> {
        let params: SearchParams = serde_json::from_value(json!({ "filters": filters })).unwrap();
        let result = admin.assets_search(&params).expect("search");
        result.items.into_iter().map(|card| card.asset_id).collect()
    };
    let valid = search_ids(&mut ws.admin, json!({"rights_status": "valid"}));
    assert_eq!(valid, vec![a.clone()]);
    let expired = search_ids(&mut ws.admin, json!({"rights_status": "expired"}));
    assert_eq!(expired, vec![b.clone()]);
    let unknown_status = search_ids(&mut ws.admin, json!({"rights_status": "unknown"}));
    assert_eq!(unknown_status, vec![c.clone()]);
    let accepted = search_ids(&mut ws.admin, json!({"rights_review_status": "accepted"}));
    assert_eq!(accepted, vec![a.clone()]);
    let rejected = search_ids(&mut ws.admin, json!({"rights_review_status": "rejected"}));
    assert_eq!(rejected, vec![b.clone()]);
    let review_unknown = search_ids(&mut ws.admin, json!({"rights_review_status": "unknown"}));
    assert_eq!(review_unknown, vec![c.clone()]);
    let owned = search_ids(&mut ws.admin, json!({"rights_license_scope": "owned"}));
    assert_eq!(owned, vec![a.clone()]);
    let licensed = search_ids(&mut ws.admin, json!({"rights_license_scope": "free"}));
    assert_eq!(licensed, vec![b.clone()]);
    let licensed_none = search_ids(&mut ws.admin, json!({"rights_license_scope": "unknown"}));
    assert!(licensed_none.is_empty());
    let bob_party = search_ids(&mut ws.admin, json!({"rights_responsible_party": "bob"}));
    assert_eq!(bob_party, vec![b.clone()]);
    let missing_note = search_ids(&mut ws.admin, json!({"rights_missing_fields": ["note"]}));
    assert_eq!(missing_note.len(), 2);
    assert!(missing_note.contains(&a));
    assert!(missing_note.contains(&c));
    assert!(!missing_note.contains(&b));

    // Default facets stay at 12 and never include rights fields.
    let default_facets = ws
        .admin
        .facets_list(&FacetsListParams::default())
        .expect("default facets");
    let names: Vec<&str> = default_facets
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "asset_class",
            "mime",
            "frame_structure_mode",
            "transparent",
            "has_alpha_channel",
            "slot_count",
            "playback_frame_count",
            "fps",
            "loop",
            "tags",
            "series",
            "collection"
        ]
    );
    let rights_facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "rights_status".to_string(),
                "rights_review_status".to_string(),
                "rights_license_scope".to_string(),
                "rights_responsible_party".to_string(),
            ]),
        })
        .expect("rights facets");
    let by_name = |name: &str| {
        rights_facets
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("missing facet {name}"))
    };
    let status_facet = by_name("rights_status");
    assert_eq!(
        status_facet
            .values
            .iter()
            .map(|value| (value.value.as_str(), value.count))
            .collect::<Vec<_>>(),
        vec![("expired", 1), ("valid", 1)]
    );
    assert_eq!(status_facet.unknown_count, 1);
    let review_facet = by_name("rights_review_status");
    assert_eq!(review_facet.values.iter().map(|v| v.count).sum::<u64>(), 3);
    let license_facet = by_name("rights_license_scope");
    assert_eq!(license_facet.values.len(), 2);
    assert_eq!(license_facet.unknown_count, 1);
    let party_facet = by_name("rights_responsible_party");
    assert_eq!(party_facet.values.len(), 2);
    assert_eq!(party_facet.unknown_count, 1);
}

#[test]
fn access_rules_crud_generations_cursor_and_subject_isolation() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, Some("/team/a"), "Alpha", &["tag-a"], None);
    let (b, _) = ws.import_named(SampleCode::B, Some("/team/b"), "Beta", &["tag-b"], None);
    let (_c, _) = ws.import_named(SampleCode::C, Some("/other/c"), "Gamma", &["tag-c"], None);
    let (_sid_a, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    let (_sid_b, mut bob) = ws.issue_session("agent-bob", CapabilityTier::ReadOnly);

    // No rules keeps v1 full-library behavior.
    let all_search = alice
        .assets_search(&SearchParams::default())
        .expect("search all");
    assert_eq!(all_search.items.len(), 3);
    let all_get = alice
        .assets_get(&AssetsGetParams {
            items: vec![
                AssetGetRequest {
                    asset_id: b.clone(),
                    version_id: None,
                },
                AssetGetRequest {
                    asset_id: a.clone(),
                    version_id: None,
                },
            ],
            include_suggestions: None,
        })
        .expect("get all");
    assert_eq!(all_get.success_count, 2);

    // Invalid rule definitions.
    let bad_scope = expect_api_error(ws.admin.admin_access_rule_set(
        &rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::All,
            Some(&[&a]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    ));
    assert_eq!(bad_scope.code, ErrorCode::InvalidRequest);
    let bad_field = expect_api_error(ws.admin.admin_access_rule_set(
        &rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::All,
            None,
            None,
            AccessFieldScope::Names,
            Some(&["not_a_field"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    ));
    assert_eq!(bad_field.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_field.details["reason"], json!("unknown_field"));
    let bad_prefix = expect_api_error(ws.admin.admin_access_rule_set(
        &rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::PlacementPrefix,
            None,
            Some("relative"),
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    ));
    assert_eq!(bad_prefix.code, ErrorCode::InvalidRequest);
    for (params, field) in [
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::All,
                Some(&[]),
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            ),
            "asset_ids",
        ),
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::PlacementPrefix,
                Some(&[]),
                Some("/team"),
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            ),
            "asset_ids",
        ),
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::All,
                None,
                None,
                AccessFieldScope::All,
                Some(&[]),
                AccessCollectionScope::All,
                None,
            ),
            "fields",
        ),
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::All,
                None,
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                Some(&[]),
            ),
            "collection_ids",
        ),
        (
            rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::All,
                None,
                None,
                AccessFieldScope::Names,
                Some(&[]),
                AccessCollectionScope::All,
                None,
            ),
            "fields",
        ),
    ] {
        let error = expect_api_error(ws.admin.admin_access_rule_set(&params, None));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{field}: {error:?}");
        assert_eq!(error.details["field"], json!(field), "{error:?}");
    }

    // Cursor created before a rule change becomes invalid after access_generation bumps.
    let page_one = alice
        .assets_search(&SearchParams {
            limit: Some(1),
            ..SearchParams::default()
        })
        .expect("page one");
    let old_cursor = page_one.next_cursor.clone().expect("cursor");

    let gen_before = ws.admin.server_info().unwrap().index_generation;
    let created = allow_assets(&mut ws.admin, "agent-alice", &[&a]);
    assert!(created.created);
    assert_eq!(created.rule.revision, 1);
    assert_eq!(created.rule.resource_scope, AccessResourceScope::AssetIds);
    assert_eq!(created.rule.asset_ids, vec![a.clone()]);
    assert_eq!(created.rule.updated_by.kind, ActorKind::Human);
    assert!(created.access_generation >= 1);
    assert!(created.index_generation > gen_before);

    let generated_error = expect_api_error(alice.assets_search(&SearchParams {
        limit: Some(1),
        cursor: Some(old_cursor),
        ..SearchParams::default()
    }));
    assert_eq!(generated_error.code, ErrorCode::InvalidRequest);
    assert_eq!(generated_error.details["reason"], json!("invalid_cursor"));

    // Alice now only sees A; Bob still sees everything.
    let alice_search = alice
        .assets_search(&SearchParams::default())
        .expect("alice search");
    assert_eq!(
        alice_search
            .items
            .iter()
            .map(|card| card.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![a.clone()]
    );
    assert_eq!(alice_search.retrieval.coverage.total_active, 1);
    let bob_search = bob
        .assets_search(&SearchParams::default())
        .expect("bob search");
    assert_eq!(bob_search.items.len(), 3);
    let alice_single = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: b.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(alice_single.failure_count, 1);
    assert_eq!(
        alice_single.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let hidden_preview = expect_api_error(alice.previews_get(&PreviewsGetParams {
        asset_id: b.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(hidden_preview.code, ErrorCode::NotFound);
    let hidden_content = expect_api_error(alice.content_read(&ContentReadParams {
        asset_id: b.clone(),
        version_id: None,
        file_role: None,
        ordinal: None,
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(hidden_content.code, ErrorCode::NotFound);
    let hidden_rights = expect_api_error(alice.assets_rights_get(&RightsGetParams {
        asset_id: b.clone(),
        fields: None,
        include_history: None,
    }));
    assert_eq!(hidden_rights.code, ErrorCode::NotFound);
    // Visible asset content/preview still readable.
    alice
        .assets_rights_get(&RightsGetParams {
            asset_id: a.clone(),
            fields: None,
            include_history: None,
        })
        .expect("visible rights");

    // List/get/update/delete rules with revisions and admin bypass.
    let list = ws
        .admin
        .admin_access_rule_list(&AccessRuleListParams {
            principal_kind: Some(PrincipalKind::Ai),
            principal_id: Some("agent-alice".to_string()),
        })
        .expect("rule list");
    assert_eq!(list.rules.len(), 1);
    assert_eq!(list.rules[0].rule_id, created.rule.rule_id);
    let got = ws
        .admin
        .admin_access_rule_get(&AccessRuleGetParams {
            rule_id: created.rule.rule_id.clone(),
        })
        .expect("rule get");
    assert_eq!(got.rule_id, created.rule.rule_id);
    let mut update = rule_params(
        PrincipalKind::Ai,
        "agent-alice",
        AccessEffect::Allow,
        AccessResourceScope::PlacementPrefix,
        None,
        Some("/team"),
        AccessFieldScope::All,
        None,
        AccessCollectionScope::All,
        None,
    );
    update.rule_id = Some(created.rule.rule_id.clone());
    let missing_expected = expect_api_error(ws.admin.admin_access_rule_set(&update, None));
    assert_eq!(missing_expected.code, ErrorCode::InvalidRequest);
    update.expected_revision = Some(1);
    let updated = set_rule(&mut ws.admin, update, None);
    assert!(!updated.created);
    assert_eq!(updated.rule.revision, 2);
    assert_eq!(updated.rule.placement_prefix.as_deref(), Some("/team"));
    let stale = expect_api_error(ws.admin.admin_access_rule_set(
        &AccessRuleSetParams {
            rule_id: Some(created.rule.rule_id.clone()),
            expected_revision: Some(1),
            ..rule_params(
                PrincipalKind::Ai,
                "agent-alice",
                AccessEffect::Allow,
                AccessResourceScope::PlacementPrefix,
                None,
                Some("/team"),
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            )
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    // Placement prefix: A/B under /team visible, C under /other hidden.
    let team_search = alice
        .assets_search(&SearchParams::default())
        .expect("team search");
    assert_eq!(team_search.items.len(), 2);

    // Deny overrides allow and a field-scoped deny does not hide the asset.
    let deny_b = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::AssetIds,
            Some(&[&b]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let deny_title = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::PlacementPrefix,
            None,
            Some("/team"),
            AccessFieldScope::Names,
            Some(&["title"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let after_denies = alice
        .assets_search(&SearchParams::default())
        .expect("after denies");
    assert_eq!(
        after_denies
            .items
            .iter()
            .map(|card| card.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![a.clone()]
    );
    assert_eq!(after_denies.items[0].title, None);
    assert_eq!(after_denies.retrieval.coverage.total_active, 1);
    let a_view = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(a_view.metadata.fields.title, None);
    assert!(!a_view.metadata.field_sources.contains_key("title"));
    assert_eq!(
        a_view.metadata.fields.summary.as_deref(),
        Some("summary of Alpha")
    );

    // Delete rule; after all rules are removed Alice regains full read.
    let deleted = ws
        .admin
        .admin_access_rule_delete(
            &AccessRuleDeleteParams {
                rule_id: created.rule.rule_id.clone(),
                expected_revision: Some(2),
            },
            None,
        )
        .expect("delete rule");
    assert!(deleted.deleted);
    ws.admin
        .admin_access_rule_delete(
            &AccessRuleDeleteParams {
                rule_id: deny_b.rule.rule_id,
                expected_revision: None,
            },
            None,
        )
        .expect("delete deny b");
    ws.admin
        .admin_access_rule_delete(
            &AccessRuleDeleteParams {
                rule_id: deny_title.rule.rule_id,
                expected_revision: None,
            },
            None,
        )
        .expect("delete deny title");
    let restored = alice
        .assets_search(&SearchParams::default())
        .expect("restored search");
    assert_eq!(restored.items.len(), 3);
    assert!(
        restored
            .items
            .iter()
            .any(|card| card.title.as_deref() == Some("Alpha"))
    );

    // Admin rules_changed events are hidden from data sessions but visible to admin.
    let _hidden = allow_assets(&mut ws.admin, "agent-bob", &[&b]);
    let data_events = alice
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("data events");
    assert!(
        data_events
            .events
            .iter()
            .all(|event| !event.event_type.starts_with("access."))
    );
    let admin_events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("admin events");
    assert!(
        admin_events
            .events
            .iter()
            .any(|event| event.event_type == "access.rules_changed")
    );
    let audit = ws
        .admin
        .admin_audit_read(&AuditReadParams {
            after_seq: None,
            limit: Some(500),
            asset_id: None,
            session_id: None,
            command: Some("admin.access.rule.set".to_string()),
            result: None,
        })
        .expect("audit");
    assert!(!audit.events.is_empty());
}

#[test]
fn access_field_and_collection_filtering_and_write_boundaries() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_custom(
        SampleCode::A,
        Some("/team/a"),
        MetadataFields {
            title: Some("SecretAlpha".to_string()),
            summary: Some("Visible summary alpha".to_string()),
            description: Some("Hidden description alpha".to_string()),
            series: Some("series-alpha".to_string()),
            tags: vec!["alpha".to_string(), "shared".to_string()],
            ..MetadataFields::default()
        },
    );
    let (b, _) = ws.import_custom(
        SampleCode::B,
        Some("/team/b"),
        MetadataFields {
            title: Some("SecretBeta".to_string()),
            summary: Some("Visible summary beta".to_string()),
            description: Some("Hidden description beta".to_string()),
            series: Some("series-beta".to_string()),
            tags: vec!["beta".to_string(), "shared".to_string()],
            ..MetadataFields::default()
        },
    );
    let (_c, _) = ws.import_custom(
        SampleCode::C,
        Some("/other/c"),
        MetadataFields {
            title: Some("SecretGamma".to_string()),
            summary: Some("Visible summary gamma".to_string()),
            description: Some("Hidden description gamma".to_string()),
            tags: vec!["gamma".to_string()],
            ..MetadataFields::default()
        },
    );
    // Collections: C1 has A+B, C2 has A.
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: "c1".to_string(),
                        description: None,
                    },
                    CollectionOperation::Create {
                        name: "c2".to_string(),
                        description: None,
                    },
                ],
            },
            None,
        )
        .expect("create collections");
    let c1 = created.operations[0].collection_id.clone().unwrap();
    let c2 = created.operations[1].collection_id.clone().unwrap();
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::AddMembers {
                        collection_id: c1.clone(),
                        asset_ids: vec![a.clone(), b.clone()],
                    },
                    CollectionOperation::AddMembers {
                        collection_id: c2.clone(),
                        asset_ids: vec![a.clone()],
                    },
                ],
            },
            None,
        )
        .expect("members");
    revise(
        &mut ws.admin,
        &a,
        1,
        &[
            ("license_scope", rights_update(true, Some("owned"))),
            (
                "valid_until",
                rights_update(true, Some("2026-12-23T11:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("alice"))),
            ("review_status", rights_update(true, Some("accepted"))),
            ("note", rights_update(true, Some("hidden rights note"))),
        ],
        None,
    )
    .expect("rights a");

    let (_sid, mut alice) = ws.issue_session("agent-alice", CapabilityTier::FullContentWrite);
    // Allow A with a restrictive field set and only collection C1 visible.
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary", "tags", "collections", "license_scope", "ocr"]),
            AccessCollectionScope::Ids,
            Some(&[&c1]),
        ),
        None,
    );

    // assets.get filters fields, collections, sources and history.
    let asset_view = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("alice get")
        .items[0]
        .asset
        .clone()
        .expect("asset");
    assert_eq!(asset_view.metadata.fields.title, None);
    assert_eq!(asset_view.metadata.fields.description, None);
    assert_eq!(asset_view.metadata.fields.series, None);
    assert_eq!(
        asset_view.metadata.fields.summary.as_deref(),
        Some("Visible summary alpha")
    );
    assert_eq!(asset_view.metadata.fields.tags, vec!["alpha", "shared"]);
    assert_eq!(asset_view.metadata.fields.collections, vec![c1.clone()]);
    assert!(!asset_view.metadata.field_sources.contains_key("title"));
    assert!(asset_view.metadata.field_sources.contains_key("summary"));
    assert!(asset_view.metadata.history.iter().all(|entry| {
        entry
            .changes
            .iter()
            .all(|change| !matches!(change.field.as_str(), "title" | "description" | "series"))
    }));
    let hidden = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: b.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(hidden.failure_count, 1);
    assert_eq!(
        hidden.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    // Rights view: only license_scope readable; status hidden because valid_until is hidden.
    let rights = alice
        .assets_rights_get(&RightsGetParams {
            asset_id: a.clone(),
            fields: None,
            include_history: None,
        })
        .expect("filtered rights");
    assert_eq!(rights.fields.len(), 1);
    assert_eq!(
        rights.fields["license_scope"].value.as_deref(),
        Some("owned")
    );
    assert_eq!(rights.status, RightsStatus::Unknown);
    assert!(!rights.field_sources.contains_key("note"));
    let explicit_hidden = expect_api_error(alice.assets_rights_get(&RightsGetParams {
        asset_id: a.clone(),
        fields: Some(vec![RightsField::Note]),
        include_history: None,
    }));
    assert_eq!(explicit_hidden.code, ErrorCode::OutOfScope);
    assert_eq!(
        explicit_hidden.details["reason"],
        json!("field_out_of_scope")
    );
    let admin_rights = ws
        .admin
        .admin_rights_get(&AdminRightsGetParams {
            asset_id: a.clone(),
            include_history: Some(true),
        })
        .expect("admin full rights");
    assert_eq!(admin_rights.status, RightsStatus::Expired);
    assert_eq!(admin_rights.fields.len(), 7);
    assert!(admin_rights.fields["note"].known);

    // Search: hidden title/tags do not match or leak; visible summary tags do.
    let by_title = alice
        .assets_search(&SearchParams {
            query: Some("SecretAlpha".to_string()),
            ..SearchParams::default()
        })
        .expect("title search");
    assert!(by_title.items.is_empty());
    let by_admin_title = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("SecretAlpha".to_string()),
            ..SearchParams::default()
        })
        .expect("admin title search");
    assert_eq!(by_admin_title.items.len(), 1);
    let by_summary = alice
        .assets_search(&SearchParams {
            query: Some("Visible".to_string()),
            ..SearchParams::default()
        })
        .expect("summary search");
    assert_eq!(by_summary.items.len(), 1);
    assert_eq!(by_summary.items[0].asset_id, a);
    assert_eq!(by_summary.items[0].title, None);
    assert_eq!(
        by_summary.items[0].summary.as_deref(),
        Some("Visible summary alpha")
    );
    assert!(
        by_summary.items[0]
            .reasons
            .iter()
            .all(|reason| reason.field != "title")
    );
    // Hidden filter fields return out_of_scope.
    let hidden_missing = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            missing_fields: Some(vec!["title".to_string()]),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_missing.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_missing.details["reason"],
        json!("field_out_of_scope")
    );
    let hidden_rights_filter = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            rights_status: Some(RightsStatus::Expired),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_rights_filter.code, ErrorCode::OutOfScope);
    assert_eq!(hidden_rights_filter.details["field"], json!("valid_until"));
    let ok_tags = alice
        .assets_search(&SearchParams {
            filters: SearchFilters {
                tags: Some(vec!["alpha".to_string()]),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("tags filter");
    assert_eq!(ok_tags.items.len(), 1);
    let hidden_collection_filter = expect_api_error(alice.assets_search(&SearchParams {
        filters: SearchFilters {
            collection_ids: Some(vec![c2.clone()]),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_eq!(hidden_collection_filter.code, ErrorCode::OutOfScope);
    assert_eq!(
        hidden_collection_filter.details["reason"],
        json!("collection_out_of_scope")
    );

    // Facets: only visible assets and readable fields; hidden explicit field errors.
    let facets = alice.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec![
            "asset_class".to_string(),
            "tags".to_string(),
            "collection".to_string(),
            "rights_license_scope".to_string(),
        ]),
    });
    let explicit_rights_hidden = expect_api_error(alice.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec!["rights_status".to_string()]),
    }));
    assert_eq!(explicit_rights_hidden.code, ErrorCode::OutOfScope);
    assert_eq!(
        explicit_rights_hidden.details["field"],
        json!("valid_until")
    );
    let facets = facets.expect("facets");
    let collection_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "collection")
        .unwrap();
    assert_eq!(collection_facet.values.len(), 1);
    assert_eq!(collection_facet.values[0].value, c1);
    assert_eq!(collection_facet.values[0].count, 1);
    let tags_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "tags")
        .unwrap();
    assert_eq!(tags_facet.values.iter().map(|v| v.count).sum::<u64>(), 2);
    let license_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "rights_license_scope")
        .unwrap();
    assert_eq!(license_facet.values.len(), 1);
    assert_eq!(license_facet.values[0].value, "owned");
    // Explicit hidden field facet returns out_of_scope; default facets hide with zero counts.
    let default_facets = alice
        .facets_list(&FacetsListParams::default())
        .expect("default facets");
    let default_series = default_facets
        .fields
        .iter()
        .find(|field| field.name == "series")
        .unwrap();
    assert!(default_series.values.is_empty());
    assert_eq!(default_series.unknown_count, 0);

    // Collections list/update respect visibility and member counts.
    let collections = alice
        .collections_list(&CollectionsListParams::default())
        .expect("collections list");
    assert_eq!(collections.collections.len(), 1);
    assert_eq!(collections.collections[0].collection_id, c1);
    assert_eq!(collections.collections[0].member_count, 1);
    let hidden_collection_update = alice
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Rename {
                    collection_id: c2.clone(),
                    expected_revision: None,
                    name: Some("renamed".to_string()),
                    description: None,
                }],
            },
            None,
        )
        .expect("collection update result");
    assert_eq!(hidden_collection_update.failure_count, 1);
    assert_eq!(
        hidden_collection_update.operations[0]
            .error
            .as_ref()
            .unwrap()
            .code,
        ErrorCode::NotFound
    );
    let hidden_member = alice
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: c1.clone(),
                    asset_ids: vec![b.clone()],
                }],
            },
            None,
        )
        .expect("member update result");
    assert_eq!(hidden_member.failure_count, 1);
    assert_eq!(
        hidden_member.operations[0]
            .failed
            .first()
            .unwrap()
            .error
            .code,
        ErrorCode::NotFound
    );

    // Write boundaries: hidden field out_of_scope, hidden asset not_found, move target scope.
    let current_revision = ws
        .get_asset(&a)
        .asset
        .expect("asset revision")
        .metadata_revision;
    let update_hidden_field = alice
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: current_revision,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("tamper".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update response");
    assert_eq!(update_hidden_field.failure_count, 1);
    assert_eq!(
        update_hidden_field.items[0].error.as_ref().unwrap().code,
        ErrorCode::OutOfScope
    );
    let update_visible_field = alice
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: current_revision,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("allowed summary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("visible update");
    assert_eq!(
        update_visible_field.success_count, 1,
        "{update_visible_field:?}"
    );
    // Field policy still applies independently after passing access control.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "summary".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![]),
            },
            None,
        )
        .expect("field policy");
    let policy_blocked = alice
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: current_revision + 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("blocked by policy".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("policy response");
    assert_eq!(policy_blocked.failure_count, 1);
    assert_eq!(
        policy_blocked.items[0].error.as_ref().unwrap().details["reason"],
        json!("field_restricted")
    );
    // Restore open policy so admin path is unaffected.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "summary".to_string(),
                mode: FieldPolicyMode::Open,
                allowed_kinds: None,
            },
            None,
        )
        .expect("open policy");

    let hidden_trash = alice
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: b.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash response");
    assert_eq!(hidden_trash.failure_count, 1);
    assert_eq!(
        hidden_trash.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let import_root = ws.add_import_root();
    let hidden_replace = expect_api_error(alice.assets_replace_content(
        &ReplaceContentParams {
            asset_id: b.clone(),
            expected_version: "whatever".to_string(),
            root_id: Some(import_root.clone()),
            upload_id: None,
            source: "a/upward_burst.png".to_string(),
            files: None,
            frame_structure: None,
            reuse_frame_structure: None,
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(hidden_replace.code, ErrorCode::NotFound);
    let hidden_struct = expect_api_error(alice.assets_set_frame_structure(
        &SetFrameStructureParams {
            asset_id: b.clone(),
            expected_version: "whatever".to_string(),
            frame_structure: FrameStructureSpec {
                mode: FrameStructureMode::Single,
                grid: None,
                empty_keys: None,
                frames: None,
                sequences: None,
            },
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(hidden_struct.code, ErrorCode::NotFound);
    // Move A to a placement outside the allowed resource scope.
    let outside_move = alice
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: a.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/outside/a".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move response");
    assert_eq!(outside_move.failure_count, 1);
    let move_error = outside_move.items[0].error.as_ref().unwrap();
    assert_eq!(move_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        move_error.details["reason"],
        json!("placement_out_of_scope")
    );
    // Import target placement outside the allowed scope is rejected at plan time.
    let root_id = import_root;
    let mut import_item = samples::sample_manifest_item(SampleCode::D);
    import_item.placement = Some(Placement {
        path: "/outside/d".to_string(),
    });
    let plan = alice
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![import_item],
                },
                preview_options: None,
            },
            None,
        )
        .expect("import plan");
    assert_eq!(plan.failure_count, 1);
    assert_eq!(
        plan.items[0].error.as_ref().unwrap().details["reason"],
        json!("placement_out_of_scope")
    );
    // Admin bypasses all resource/field rules and still sees everything.
    let admin_all = ws
        .admin
        .assets_search(&SearchParams::default())
        .expect("admin search");
    assert_eq!(admin_all.items.len(), 3);
}

#[test]
fn access_previews_events_jobs_deliveries_and_export_publish_recheck() {
    let gate_tmp = tempfile::tempdir().expect("gate tempdir");
    let gate_dir = gate_tmp.path().join("export-gate");
    let gate_env = gate_dir.to_string_lossy().into_owned();
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str())]);
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &["shared"], None);
    let (b, _) = ws.import_named(SampleCode::B, None, "Beta", &["shared"], None);
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: "visible".to_string(),
                        description: None,
                    },
                    CollectionOperation::Create {
                        name: "hidden".to_string(),
                        description: None,
                    },
                ],
            },
            None,
        )
        .expect("collections");
    let c_visible = created.operations[0].collection_id.clone().unwrap();
    let c_hidden = created.operations[1].collection_id.clone().unwrap();

    let (_sid_bob, mut bob) = ws.issue_session("agent-bob", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-bob",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::Ids,
            Some(&[&c_visible]),
        ),
        None,
    );

    // Generate and cache previews for both assets as admin.
    let preview_a = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: a.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f00".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview a");
    let preview_b = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: b.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f00".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview b");
    ws.admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_b.preview_id.clone(),
            max_size: None,
        })
        .expect("cache b preview");
    let hidden_preview = expect_api_error(bob.previews_read(&PreviewReadParams {
        preview_id: preview_b.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(hidden_preview.code, ErrorCode::NotFound);
    let visible_preview = bob
        .previews_read(&PreviewReadParams {
            preview_id: preview_a.preview_id.clone(),
            max_size: None,
        })
        .expect("bob preview a");
    assert_eq!(visible_preview.preview.asset_id, a);
    let hidden_content = expect_api_error(bob.content_read(&ContentReadParams {
        asset_id: b.clone(),
        version_id: None,
        file_role: None,
        ordinal: None,
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(hidden_content.code, ErrorCode::NotFound);

    // Deliveries: admin submits mixed delivery (A+B) and a B-only delivery.
    let target_dir = ws.tmp_path("export-target");
    fs::create_dir_all(&target_dir).expect("target dir");
    let mixed = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("mixed".to_string()),
                spec: None,
                items: vec![
                    ExportItemRequest {
                        asset_id: a.clone(),
                        version_id: None,
                    },
                    ExportItemRequest {
                        asset_id: b.clone(),
                        version_id: None,
                    },
                ],
            },
            None,
        )
        .expect("export mixed");
    wait_export_stage_ready(&gate_dir, &mixed.job_id, 1);
    release_export_stage_gate(&gate_dir, &mixed.job_id, 1);
    let mixed_job = ws.wait_job(&mixed.job_id);
    assert_eq!(mixed_job.status, JobStatus::Succeeded, "{mixed_job:?}");
    let only_b = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("only-b".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: b.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("export b");
    wait_export_stage_ready(&gate_dir, &only_b.job_id, 1);
    release_export_stage_gate(&gate_dir, &only_b.job_id, 1);
    let only_b_job = ws.wait_job(&only_b.job_id);
    assert_eq!(only_b_job.status, JobStatus::Succeeded, "{only_b_job:?}");

    // Bob's job view filters hidden items and recomputes counts.
    let bob_job = bob
        .jobs_get(&GetJobParams {
            job_id: mixed.job_id.clone(),
        })
        .expect("bob job");
    match bob_job.result.expect("job result") {
        JobResult::ExportAssets(result) => {
            assert_eq!(result.items.len(), 1);
            assert_eq!(result.items[0].asset_id, a);
            assert_eq!(result.success_count, 1);
            assert_eq!(result.failure_count, 0);
        }
        other => panic!("unexpected {other:?}"),
    }
    // Admin job view keeps both items.
    let admin_job = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: mixed.job_id.clone(),
        })
        .expect("admin job");
    match admin_job.result.expect("job result") {
        JobResult::ExportAssets(result) => {
            assert_eq!(result.items.len(), 2);
            assert_eq!(result.success_count, 2);
        }
        other => panic!("unexpected {other:?}"),
    }

    let bob_deliveries = bob
        .deliveries_list(&DeliveriesListParams::default())
        .expect("bob deliveries");
    assert_eq!(bob_deliveries.deliveries.len(), 1);
    assert_eq!(bob_deliveries.deliveries[0].delivery_id, mixed.delivery_id);
    assert_eq!(bob_deliveries.deliveries[0].item_count, 1);
    assert_eq!(bob_deliveries.deliveries[0].manifest_sha256, None);
    let bob_delivery = bob
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: mixed.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("bob mixed delivery");
    let manifest_text = bob_delivery.manifest_json.expect("manifest");
    let manifest: Value = serde_json::from_str(&manifest_text).unwrap();
    assert_eq!(manifest["items"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["items"][0]["source"]["asset_id"], json!(a));
    assert_eq!(bob_delivery.delivery.manifest_sha256, None);
    let hidden_delivery = expect_api_error(bob.deliveries_get(&DeliveriesGetParams {
        delivery_id: only_b.delivery_id.clone(),
        include_manifest: Some(true),
    }));
    assert_eq!(hidden_delivery.code, ErrorCode::NotFound);
    let admin_delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: mixed.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("admin delivery");
    assert_eq!(admin_delivery.delivery.item_count, 2);
    assert!(admin_delivery.delivery.manifest_sha256.is_some());

    // Events: no hidden asset references, hidden collections, access details or
    // hidden delivery/job events leak to Bob.
    let bob_events = bob
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("bob events");
    assert!(
        bob_events
            .events
            .iter()
            .all(|event| !event.event_type.starts_with("access."))
    );
    for event in &bob_events.events {
        let text = event.data.to_string();
        assert!(!text.contains(&b), "event leaked B: {event:?}");
        assert!(
            !text.contains(&c_hidden),
            "event leaked hidden collection: {event:?}"
        );
    }
    assert!(
        bob_events
            .events
            .iter()
            .any(|event| event.event_type == "asset.created" && event.data["asset_id"] == json!(a))
    );
    assert!(bob_events.events.iter().any(|event| {
        event.event_type == "asset.created" && event.data["asset_id"] == json!(a)
    }));
    assert!(
        !bob_events
            .events
            .iter()
            .any(|event| event.event_type == "export.delivered")
    );

    // Export publish recheck: rule change during a running export aborts publish.
    let (_sid_alice, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let export_target = ws.tmp_path("export-target");
    let submitted = alice
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("revoked".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: a.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("alice export");
    wait_export_stage_ready(&gate_dir, &submitted.job_id, 1);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::All,
            None,
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    release_export_stage_gate(&gate_dir, &submitted.job_id, 1);
    let job = ws.wait_job(&submitted.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("asset_out_of_scope"),
        "{error:?}"
    );
    assert!(
        !export_target.join("revoked").exists(),
        "failed publish must not create target"
    );
}

#[test]
fn access_candidates_similar_and_coverage_filtering() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &[], None);
    let (b, _) = ws.import_named(SampleCode::B, None, "Beta", &[], None);
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "both".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("collection");
    let collection_id = created.operations[0].collection_id.clone().unwrap();
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![a.clone(), b.clone()],
                }],
            },
            None,
        )
        .expect("members");

    let (_sid, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    // Candidate sets captured before the rule change are kept; after the rule
    // hides B, resolution reports it as unauthorized without leaking details.
    let created_set = ws
        .admin
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("shared".to_string()),
                capacity: None,
                ttl_seconds: None,
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
            },
            None,
        )
        .expect("candidate create admin");
    // Admin-owned set is not accessible to alice even without rules.
    let hidden_set = expect_api_error(alice.candidates_get(&CandidatesGetParams {
        candidate_set_id: created_set.candidate_set_id.clone(),
        include_assets: None,
    }));
    assert_eq!(hidden_set.code, ErrorCode::NotFound);
    let alice_set = alice
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("mine".to_string()),
                capacity: None,
                ttl_seconds: None,
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
            },
            None,
        )
        .expect("alice own set");
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let rejected_item = expect_api_error(alice.candidates_create(
        &CandidatesCreateParams {
            name: None,
            capacity: None,
            ttl_seconds: None,
            items: Some(vec![CandidateRefInput {
                asset_id: b.clone(),
                version_id: None,
                sequence_name: None,
                frame_key: None,
            }]),
        },
        None,
    ));
    assert_eq!(rejected_item.code, ErrorCode::NotFound);
    let own = alice
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            include_assets: Some(true),
        })
        .expect("alice set");
    assert_eq!(own.count, 2);
    assert_eq!(own.valid_count, 1);
    assert_eq!(own.invalid_count, 1);
    assert_eq!(own.items[0].state, CandidateItemState::Valid);
    let own_asset = own.items[0].asset.clone().expect("filtered asset view");
    assert_eq!(own_asset.metadata.fields.title, None);
    assert_eq!(
        own_asset.metadata.fields.summary.as_deref(),
        Some("summary of Alpha")
    );
    let unauthorized = &own.items[1];
    assert_eq!(unauthorized.state, CandidateItemState::Unauthorized);
    assert!(!unauthorized.available);
    assert!(unauthorized.current_version_id.is_none());
    assert!(unauthorized.current_metadata_revision.is_none());
    assert!(unauthorized.hint.is_none());
    assert!(unauthorized.asset.is_none());
    alice
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f00".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("candidate preview");
    let hidden_candidate_preview =
        expect_api_error(alice.candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: alice_set.candidate_set_id.clone(),
            index: 1,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f00".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        }));
    assert_eq!(hidden_candidate_preview.code, ErrorCode::NotFound);
    // Similar reference hidden asset or hidden candidate item -> not_found
    // before provider availability is checked.
    let hidden_reference = expect_api_error(alice.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(b.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(hidden_reference.code, ErrorCode::NotFound);
    let hidden_candidate_reference =
        expect_api_error(alice.assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: None,
                version_id: None,
                sequence_name: None,
                frame_key: None,
                candidate_set_id: Some(alice_set.candidate_set_id.clone()),
                index: Some(1),
                track_id: None,
                time_ms: None,
            },
            granularity: None,
            limit: None,
            filters: None,
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        }));
    assert_eq!(hidden_candidate_reference.code, ErrorCode::NotFound);

    // Coverage: only visible assets and readable fields count.
    let coverage = alice
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("coverage");
    assert_eq!(coverage.total_active, 1);
    assert_eq!(coverage.authoritative_descriptions.covered, 0);
    assert_eq!(coverage.authoritative_descriptions.total, 0);
    assert_eq!(coverage.authoritative_tags.covered, 0);
    assert_eq!(coverage.authoritative_tags.total, 0);
    assert_eq!(coverage.machine_suggestions.total, 0);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 0);
    let semantic_task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::SemanticAnalysis)
        .unwrap();
    assert_eq!(semantic_task.covered_assets, 0);
    assert_eq!(semantic_task.pending_assets, 0);
    let ocr_task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Ocr)
        .unwrap();
    assert_eq!(ocr_task.covered_assets, 0);
    assert_eq!(ocr_task.pending_assets, 0);
    let scoped_assets = alice
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: Some(vec![a.clone(), b.clone()]),
            collection_id: None,
        })
        .expect("coverage assets");
    assert_eq!(scoped_assets.total_active, 1);
    let visible_collection = alice
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: None,
            collection_id: Some(collection_id.clone()),
        })
        .expect("coverage collection");
    assert_eq!(visible_collection.total_active, 1);
    // Hidden collection requires a collection rule; test via deny rule on C.
    let deny_collection = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::All,
            None,
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::Ids,
            Some(&[&collection_id]),
        ),
        None,
    );
    let hidden_collection_coverage =
        expect_api_error(alice.analysis_coverage(&AnalysisCoverageParams {
            asset_ids: None,
            collection_id: Some(collection_id.clone()),
        }));
    assert_eq!(hidden_collection_coverage.code, ErrorCode::NotFound);
    let hidden_collection_list = alice
        .collections_list(&CollectionsListParams {
            collection_ids: Some(vec![collection_id.clone()]),
        })
        .expect("hidden collection list");
    assert!(hidden_collection_list.collections.is_empty());
    assert!(deny_collection.rule.rule_id.len() > 5);
}

#[test]
fn backup_v17_preserves_rights_and_rules_and_rejects_missing_objects() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_sample(SampleCode::A);
    revise(
        &mut ws.admin,
        &a,
        1,
        &[
            ("license_scope", rights_update(true, Some("owned"))),
            ("review_status", rights_update(true, Some("accepted"))),
        ],
        None,
    )
    .expect("rights");
    let rule = allow_assets(&mut ws.admin, "agent-backup", &[&a]);
    let source = ws.tmp_path("backup-v17").join("source");
    fs::create_dir_all(source.parent().unwrap()).expect("backup parent");
    let info = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: source.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup");
    assert_eq!(info.library_schema_version, 23);
    let backup_path = PathBuf::from(&info.path);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup_path.to_string_lossy().into_owned(),
        })
        .expect("verify");
    assert!(verified.valid, "{verified:?}");

    // Restore preserves authoritative rights, history and rules in the new library.
    let target = ws.tmp_path("restored-v17");
    let restored = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_path.to_string_lossy().into_owned(),
                target_path: target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
            },
            None,
        )
        .expect("restore");
    assert_eq!(restored.library_schema_version, 23);
    {
        let db = open_db(&target);
        let (license, known, revision): (Option<String>, i64, i64) = db
            .query_row(
                "SELECT license_scope, license_scope_known, revision
                 FROM asset_rights WHERE asset_id = ?1",
                rusqlite::params![a],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(license.as_deref(), Some("owned"));
        assert_eq!(known, 1);
        assert_eq!(revision, 2);
        let history_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM asset_rights_history WHERE asset_id = ?1",
                rusqlite::params![a],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(history_count, 2);
        let rules: i64 = db
            .query_row("SELECT COUNT(*) FROM access_rules", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rules, 1);
        let generation: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'access_generation'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(generation.parse::<u64>().unwrap() >= 1);
    }
    let _ = rule;

    // Negative: missing v17 tables/columns invalidate verify and restore.
    let cases = [
        (
            "missing-asset-rights",
            "DROP TABLE asset_rights;",
            "asset_rights",
        ),
        (
            "missing-asset-rights-history",
            "DROP TABLE asset_rights_history;",
            "asset_rights_history",
        ),
        (
            "missing-access-rules",
            "DROP TABLE access_rules;",
            "access_rules",
        ),
        (
            "missing-rights-column",
            "ALTER TABLE asset_rights DROP COLUMN note;",
            "asset_rights.note",
        ),
        (
            "missing-history-batch-column",
            "ALTER TABLE asset_rights_history DROP COLUMN batch_id;",
            "asset_rights_history.batch_id",
        ),
        (
            "missing-access-rule-principal-column",
            "DROP INDEX IF EXISTS idx_access_rules_principal;
             ALTER TABLE access_rules DROP COLUMN principal_id;",
            "access_rules.principal_id",
        ),
    ];
    for (label, sql, expected_part) in cases {
        let copy = ws.tmp_path("backup-missing-v17").join(label);
        copy_dir_recursive(&backup_path, &copy);
        {
            let db = Connection::open(copy.join("catalog.db")).unwrap();
            db.execute_batch(&format!("PRAGMA foreign_keys = OFF; {sql}"))
                .unwrap_or_else(|error| panic!("{label}: {error}"));
        }
        rehash_manifest(&copy, |_| {});
        let verified = ws
            .admin
            .admin_backup_verify(&BackupVerifyParams {
                path: copy.to_string_lossy().into_owned(),
            })
            .expect("verify missing v17 object");
        assert!(!verified.valid, "{label}: {verified:?}");
        assert!(
            verified.issues.iter().any(|issue| {
                issue.code == "catalog_integrity_failed"
                    && issue
                        .detail
                        .as_deref()
                        .is_some_and(|detail| detail.contains(expected_part))
            }),
            "{label}: {verified:?}"
        );
        let restore_target = ws
            .tmp_path("backup-missing-v17")
            .join(format!("restore-{label}"));
        let error = expect_api_error(ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: copy.to_string_lossy().into_owned(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{label}: {error:?}");
        assert_eq!(error.details["reason"], json!("backup_invalid"), "{label}");
        assert!(!restore_target.exists(), "{label}: target must not exist");
    }
}

struct AnalysisStub {
    endpoint: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl AnalysisStub {
    fn start() -> Self {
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

#[test]
fn access_hides_machine_suggestions_and_ocr_evidence() {
    let mut ws = Workspace::start();
    let stub = AnalysisStub::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &[], None);
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: stub.endpoint.clone(),
                model: "stub-m".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis, TaskKind::Ocr],
                cost_cents_per_call: 0,
                api_key_env: None,
                enabled: Some(true),
                deployment: AnalysisProviderDeployment::Local,
                local_capabilities: vec![],
                shared_image_text_space: false,
            },
            None,
        )
        .expect("provider");
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    for task in [TaskKind::SemanticAnalysis, TaskKind::Ocr] {
        ws.admin
            .analysis_policy_set(
                &AnalysisPolicy {
                    task_kind: task,
                    enabled: true,
                    trigger: AnalysisTrigger::Manual,
                    windows: None,
                    provider_id: Some("stub".to_string()),
                    outbound_authorized: false,
                },
                None,
            )
            .expect("policy");
        let submitted = ws
            .admin
            .analysis_batch_submit(
                &AnalysisBatchParams {
                    task_kind: task,
                    asset_ids: Some(vec![a.clone()]),
                    asset_class: None,
                    collection_id: None,
                    retry_failed: Some(false),
                },
                None,
            )
            .expect("batch submit");
        let job = ws.wait_job(&submitted.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "{task:?}: {job:?}");
    }
    // Admin sees both derived suggestions and OCR text. The derived index may
    // lag; fresh queries fall back to authoritative/current derived rows.
    let admin_view = ws
        .admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: Some(true),
        })
        .expect("admin get")
        .items[0]
        .suggestions
        .clone()
        .expect("admin suggestions");
    assert_eq!(
        admin_view
            .semantic
            .as_ref()
            .and_then(|semantic| semantic.summary.as_deref()),
        Some("UniqueSemanticPhrase")
    );
    assert!(admin_view.ocr_frame_count.unwrap_or(0) >= 1);
    let admin_ocr = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("SecretOcrText".to_string()),
            ..SearchParams::default()
        })
        .expect("admin ocr search");
    assert!(admin_ocr.items.iter().any(|card| card.asset_id == a));
    let admin_semantic = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("UniqueSemanticPhrase".to_string()),
            ..SearchParams::default()
        })
        .expect("admin semantic search");
    assert!(admin_semantic.items.iter().any(|card| card.asset_id == a));

    // Alice can read summary but neither machine_suggestions nor ocr.
    let (_sid, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    let rule = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary", "tags"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let view = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: Some(true),
        })
        .expect("alice get")
        .items[0]
        .clone();
    assert!(view.suggestions.is_none());
    let ocr_search = alice
        .assets_search(&SearchParams {
            query: Some("SecretOcrText".to_string()),
            ..SearchParams::default()
        })
        .expect("alice ocr search");
    assert!(ocr_search.items.is_empty());
    let semantic_search = alice
        .assets_search(&SearchParams {
            query: Some("UniqueSemanticPhrase".to_string()),
            ..SearchParams::default()
        })
        .expect("alice semantic search");
    assert!(semantic_search.items.is_empty());
    let coverage = alice
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("alice coverage");
    assert_eq!(coverage.machine_suggestions.total, 0);
    assert_eq!(coverage.machine_suggestions.assets_with_suggestions, 0);

    // Allow only OCR; semantic suggestions stay hidden while OCR evidence is visible.
    let mut update = AccessRuleSetParams {
        rule_id: Some(rule.rule.rule_id.clone()),
        expected_revision: Some(rule.rule.revision),
        ..rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary", "ocr"]),
            AccessCollectionScope::All,
            None,
        )
    };
    let updated = set_rule(&mut ws.admin, update.clone(), None);
    assert!(!updated.created);
    update.expected_revision = Some(updated.rule.revision);
    let partial = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: Some(true),
        })
        .expect("alice get partial")
        .items[0]
        .suggestions
        .clone()
        .expect("ocr suggestion remains");
    assert!(partial.semantic.is_none());
    assert!(partial.source.is_none());
    assert!(partial.ocr_frame_count.unwrap_or(0) >= 1);
    let ocr_visible = alice
        .assets_search(&SearchParams {
            query: Some("SecretOcrText".to_string()),
            ..SearchParams::default()
        })
        .expect("alice ocr search visible");
    assert!(ocr_visible.items.iter().any(|card| card.asset_id == a));
    let semantic_hidden = alice
        .assets_search(&SearchParams {
            query: Some("UniqueSemanticPhrase".to_string()),
            ..SearchParams::default()
        })
        .expect("alice semantic hidden");
    assert!(semantic_hidden.items.is_empty());
    let coverage = alice
        .analysis_coverage(&AnalysisCoverageParams::default())
        .expect("alice coverage partial");
    assert_eq!(coverage.machine_suggestions.total, 0);
    let ocr_task = coverage
        .tasks
        .iter()
        .find(|task| task.task_kind == TaskKind::Ocr)
        .unwrap();
    assert_eq!(ocr_task.covered_assets, 1);
}

#[test]
fn access_filters_find_similar_results_across_principals() {
    let mut ws = Workspace::start();
    let stub = AnalysisStub::start();
    let (a, _) = ws.import_named(SampleCode::A, Some("/p/a"), "Alpha", &["one"], None);
    let (b, _) = ws.import_named(SampleCode::A, Some("/p/b"), "Beta", &["two"], None);
    let (c, _) = ws.import_named(SampleCode::A, Some("/p/c"), "Gamma", &["three"], None);
    let (d, _) = ws.import_named(SampleCode::A, Some("/p/d"), "Delta", &["four"], None);
    ws.admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: stub.endpoint.clone(),
                model: "stub-visual".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 0,
                api_key_env: None,
                enabled: Some(true),
                deployment: AnalysisProviderDeployment::Local,
                local_capabilities: vec![],
                shared_image_text_space: false,
            },
            None,
        )
        .expect("provider");
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10),
                max_concurrency: Some(1),
            },
            None,
        )
        .expect("settings");
    ws.admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::VisualEmbedding,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: false,
            },
            None,
        )
        .expect("policy");
    let submitted = ws
        .admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::VisualEmbedding,
                asset_ids: Some(vec![a.clone(), b.clone(), c.clone(), d.clone()]),
                asset_class: None,
                collection_id: None,
                retry_failed: Some(false),
            },
            None,
        )
        .expect("visual batch");
    let job = ws.wait_job(&submitted.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");

    let similar = |client: &mut ApiClient| -> Vec<String> {
        client
            .assets_find_similar(&FindSimilarParams {
                reference: FindSimilarReference {
                    asset_id: Some(a.clone()),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                    candidate_set_id: None,
                    index: None,
                    track_id: None,
                    time_ms: None,
                },
                granularity: Some(FindSimilarGranularity::Asset),
                limit: Some(10),
                filters: None,
                preview: None,
                exclude_same_asset: Some(true),
                include_identical_sources: Some(true),
                cursor: None,
            })
            .expect("find similar")
            .items
            .into_iter()
            .map(|card| card.asset_id)
            .collect()
    };
    let admin_ids = similar(&mut ws.admin);
    assert!(admin_ids.contains(&b));
    assert!(admin_ids.contains(&c));
    assert!(admin_ids.contains(&d));
    assert!(!admin_ids.contains(&a));

    let (_sid, mut alice) = ws.issue_session("agent-alice", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a, &c, &d]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let alice_ids = similar(&mut alice);
    assert!(alice_ids.contains(&c));
    assert!(alice_ids.contains(&d));
    assert!(!alice_ids.contains(&b));
    assert!(!alice_ids.contains(&a));
    // Cursor created before a rule change is rejected for the restricted principal.
    let first = alice
        .assets_find_similar(&FindSimilarParams {
            reference: FindSimilarReference {
                asset_id: Some(a.clone()),
                version_id: None,
                sequence_name: None,
                frame_key: None,
                candidate_set_id: None,
                index: None,
                track_id: None,
                time_ms: None,
            },
            granularity: Some(FindSimilarGranularity::Asset),
            limit: Some(1),
            filters: None,
            preview: None,
            exclude_same_asset: Some(true),
            include_identical_sources: Some(true),
            cursor: None,
        })
        .expect("limited similar");
    assert!(first.has_more);
    let cursor = first.next_cursor.expect("cursor");
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "agent-alice",
            AccessEffect::Deny,
            AccessResourceScope::AssetIds,
            Some(&[&c]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let error = expect_api_error(alice.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: Some(a.clone()),
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: None,
            index: None,
            track_id: None,
            time_ms: None,
        },
        granularity: Some(FindSimilarGranularity::Asset),
        limit: Some(1),
        filters: None,
        preview: None,
        exclude_same_asset: Some(true),
        include_identical_sources: Some(true),
        cursor: Some(cursor),
    }));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("invalid_cursor"));
}

#[test]
fn access_replay_filters_hidden_fields_assets_and_collections() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_custom(
        SampleCode::A,
        None,
        MetadataFields {
            title: Some("ReplayAlpha".to_string()),
            summary: Some("Replay summary".to_string()),
            ..MetadataFields::default()
        },
    );
    let (b, _) = ws.import_custom(
        SampleCode::B,
        None,
        MetadataFields {
            title: Some("ReplayBeta".to_string()),
            ..MetadataFields::default()
        },
    );
    let (_sid, mut session) = ws.issue_session("replay-agent", CapabilityTier::FullContentWrite);

    let collections = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: "replay-c1".to_string(),
                        description: None,
                    },
                    CollectionOperation::Create {
                        name: "replay-c2".to_string(),
                        description: None,
                    },
                ],
            },
            None,
        )
        .expect("create replay collections");
    let c1 = collections.operations[0].collection_id.clone().unwrap();
    let c2 = collections.operations[1].collection_id.clone().unwrap();

    let updated = session
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("TopSecretTitle".to_string()),
                        summary: Some("VisibleSummary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-meta"),
        )
        .expect("write metadata");
    assert_eq!(updated.success_count, 1);
    assert_eq!(updated.items[0].metadata_revision, Some(2));

    let candidate_set = session
        .candidates_create(
            &CandidatesCreateParams {
                items: Some(vec![CandidateRefInput {
                    asset_id: a.clone(),
                    version_id: None,
                    sequence_name: None,
                    frame_key: None,
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("create candidate set");
    let candidate_update = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: candidate_set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("CandidateSecretTitle".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-candidate"),
        )
        .expect("candidate write");
    assert!(candidate_update.items[0].ok);

    let members_update = CollectionsUpdateParams {
        dry_run: None,
        atomic: None,
        operations: vec![CollectionOperation::AddMembers {
            collection_id: c1.clone(),
            asset_ids: vec![a.clone(), b.clone()],
        }],
    };
    let added = session
        .collections_update(&members_update, Some("access-replay-collections"))
        .expect("add members");
    assert_eq!(added.success_count, 1);
    assert_eq!(added.operations[0].added.len(), 2);

    // Rule: A visible only with `summary`, only collection C2 visible.
    let rule1 = set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "replay-agent",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a]),
            None,
            AccessFieldScope::Names,
            Some(&["summary"]),
            AccessCollectionScope::Ids,
            Some(&[&c2]),
        ),
        None,
    );
    let meta_replay = session
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("TopSecretTitle".to_string()),
                        summary: Some("VisibleSummary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-meta"),
        )
        .expect("replay metadata");
    assert_eq!(
        meta_replay.items[0].changed_fields,
        vec!["summary".to_string()]
    );
    let meta_view = meta_replay.items[0].metadata.clone().expect("metadata");
    assert_eq!(meta_view.fields.title, None);
    assert_eq!(meta_view.fields.summary.as_deref(), Some("VisibleSummary"));
    assert!(
        meta_view
            .history
            .iter()
            .all(|entry| entry.changes.iter().all(|change| change.field != "title"))
    );
    let meta_json = serde_json::to_string(&meta_replay).unwrap();
    assert!(!meta_json.contains("TopSecretTitle"));

    let candidate_replay = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: candidate_set.candidate_set_id.clone(),
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("CandidateSecretTitle".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-candidate"),
        )
        .expect("replay candidate");
    assert!(candidate_replay.items[0].ok);
    assert!(candidate_replay.items[0].changed_fields.is_empty());
    assert_eq!(
        candidate_replay.items[0]
            .metadata
            .as_ref()
            .unwrap()
            .fields
            .title,
        None
    );
    assert!(
        !serde_json::to_string(&candidate_replay)
            .unwrap()
            .contains("CandidateSecretTitle")
    );

    // Hidden collection: no collection id, membership or staged revision leaks.
    let collection_replay = session
        .collections_update(&members_update, Some("access-replay-collections"))
        .expect("replay hidden collection");
    assert_eq!(collection_replay.failure_count, 1);
    assert_eq!(collection_replay.success_count, 0);
    assert_eq!(collection_replay.status, BatchStatus::Failed);
    let op = &collection_replay.operations[0];
    assert_eq!(op.collection_id, None);
    assert_eq!(op.revision, None);
    assert!(op.added.is_empty());
    assert!(op.removed.is_empty());
    assert_eq!(op.error.as_ref().unwrap().code, ErrorCode::NotFound);
    let collection_json = serde_json::to_string(&collection_replay).unwrap();
    assert!(!collection_json.contains(&c1));
    assert!(!collection_json.contains(&a));
    assert!(!collection_json.contains(&b));

    // Collection visible, member B hidden: only visible members remain.
    let rule_visible_collection = set_rule(
        &mut ws.admin,
        AccessRuleSetParams {
            rule_id: Some(rule1.rule.rule_id.clone()),
            expected_revision: Some(rule1.rule.revision),
            ..rule_params(
                PrincipalKind::Ai,
                "replay-agent",
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(&[&a]),
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            )
        },
        None,
    );
    let member_replay = session
        .collections_update(&members_update, Some("access-replay-collections"))
        .expect("replay collection members");
    assert_eq!(member_replay.success_count, 1);
    assert_eq!(
        member_replay.operations[0].collection_id.as_deref(),
        Some(c1.as_str())
    );
    assert_eq!(member_replay.operations[0].added, vec![a.clone()]);

    // Hide A entirely: metadata and candidate replays report not found without
    // exposing the stored metadata view.
    let _rule_hidden_asset = set_rule(
        &mut ws.admin,
        AccessRuleSetParams {
            rule_id: Some(rule_visible_collection.rule.rule_id.clone()),
            expected_revision: Some(rule_visible_collection.rule.revision),
            ..rule_params(
                PrincipalKind::Ai,
                "replay-agent",
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(&[&b]),
                None,
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            )
        },
        None,
    );
    let meta_hidden = session
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("TopSecretTitle".to_string()),
                        summary: Some("VisibleSummary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-meta"),
        )
        .expect("replay hidden asset metadata");
    let hidden_item = &meta_hidden.items[0];
    assert!(!hidden_item.ok);
    assert!(!hidden_item.applied);
    assert!(hidden_item.metadata.is_none());
    assert!(hidden_item.changed_fields.is_empty());
    assert_eq!(
        hidden_item.error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let hidden_meta_json = serde_json::to_string(&meta_hidden).unwrap();
    assert!(!hidden_meta_json.contains("TopSecretTitle"));
    assert!(!hidden_meta_json.contains("VisibleSummary"));

    let cand_hidden = session
        .candidates_update_metadata(
            &CandidatesUpdateMetadataParams {
                candidate_set_id: candidate_set.candidate_set_id,
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![CandidateUpdateMetadataItem {
                    index: 0,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("CandidateSecretTitle".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("access-replay-candidate"),
        )
        .expect("replay hidden candidate");
    let cand_item = &cand_hidden.items[0];
    assert!(!cand_item.ok);
    assert!(cand_item.metadata.is_none());
    assert!(cand_item.changed_fields.is_empty());
    assert_eq!(cand_item.error.as_ref().unwrap().code, ErrorCode::NotFound);
    assert!(
        !serde_json::to_string(&cand_hidden)
            .unwrap()
            .contains("CandidateSecretTitle")
    );
}

#[test]
fn access_jobs_cancel_hidden_outputs_not_returned() {
    let mut ws = Workspace::start();
    let root_id = ws.add_import_root();
    let (other, _) = ws.import_sample(SampleCode::C);
    let (source, source_version) = ws.import_sample(SampleCode::A);
    let (_sid, mut session) =
        ws.issue_session("cancel-hidden-agent", CapabilityTier::FullContentWrite);

    let plan = session
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::B)],
                },
                preview_options: None,
            },
            None,
        )
        .expect("session import plan");
    let commit = session
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            None,
        )
        .expect("session import commit");
    let import_job = ws.wait_job(&commit.job_id);
    assert_eq!(import_job.status, JobStatus::Succeeded, "{import_job:?}");
    let imported_asset = match import_job.result.clone().expect("import result") {
        JobResult::ImportCommit(result) => result.items[0].asset_id.clone().expect("asset"),
        other => panic!("unexpected {other:?}"),
    };

    let save_as = session
        .assets_save_as(
            &SaveAsParams {
                asset_id: source.clone(),
                version_id: Some(source_version.clone()),
                selection: None,
                placement: Some(Placement {
                    path: "/saved/cancel-hidden".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("session save_as");
    let save_as_job = ws.wait_job(&save_as.job_id);
    assert_eq!(save_as_job.status, JobStatus::Succeeded, "{save_as_job:?}");
    let saved_asset = match save_as_job.result.clone().expect("save_as result") {
        JobResult::SaveAs(result) => result.asset_id,
        other => panic!("unexpected {other:?}"),
    };

    let target_dir = ws.tmp_path("cancel-hidden-target");
    fs::create_dir_all(&target_dir).expect("target dir");
    let export = session
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("cancel-hidden".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: source.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("session export");
    let export_job = ws.wait_job(&export.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");

    // Before restrictions all published outputs are present.
    for (job_id, expected_id, expected_kind) in [
        (&commit.job_id, imported_asset.as_str(), "asset"),
        (&save_as.job_id, saved_asset.as_str(), "asset"),
        (&export.job_id, export.delivery_id.as_str(), "delivery"),
    ] {
        let cancelled = session
            .jobs_cancel(&CancelJobParams {
                job_id: job_id.clone(),
                reason: None,
            })
            .expect("cancel visible terminal job");
        assert_eq!(cancelled.published_outputs.len(), 1, "{job_id}");
        assert_eq!(cancelled.published_outputs[0].id, expected_id);
        assert_eq!(cancelled.published_outputs[0].kind, expected_kind);
    }

    // Allow only an unrelated asset: every published reference is now hidden
    // (export delivery items, import asset, save_as source/child).
    allow_assets(&mut ws.admin, "cancel-hidden-agent", &[&other]);
    for job_id in [&commit.job_id, &save_as.job_id, &export.job_id] {
        let cancelled = session
            .jobs_cancel(&CancelJobParams {
                job_id: job_id.clone(),
                reason: None,
            })
            .expect("cancel hidden terminal job");
        assert_eq!(cancelled.cancel_outcome, JobCancelOutcome::AlreadyTerminal);
        assert!(cancelled.published_outputs.is_empty(), "{job_id}");
        let json_text = serde_json::to_string(&cancelled).unwrap();
        assert!(!json_text.contains(&imported_asset));
        assert!(!json_text.contains(&saved_asset));
        assert!(!json_text.contains(&source));
        assert!(!json_text.contains(&export.delivery_id));
    }
}

#[test]
fn access_events_filter_source_references_and_invalidated_fields() {
    let mut ws = Workspace::start();
    let root_id = ws.add_import_root();
    let (source, source_version) = ws.import_sample(SampleCode::A);
    let saved = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: source.clone(),
                version_id: Some(source_version.clone()),
                selection: None,
                placement: Some(Placement {
                    path: "/saved/events".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as");
    let saved_job = ws.wait_job(&saved.job_id);
    let saved_asset = match saved_job.result.expect("save_as result") {
        JobResult::SaveAs(result) => result.asset_id,
        other => panic!("unexpected {other:?}"),
    };
    let (metadata_asset, metadata_version) = ws.import_sample(SampleCode::C);
    let (_writer_sid, mut writer) = ws.issue_session("event-writer", CapabilityTier::MetadataWrite);
    writer
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: metadata_asset.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("AiEventTitle".to_string()),
                        summary: Some("AiEventSummary".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("ai metadata");
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: metadata_asset.clone(),
                expected_version: metadata_version,
                root_id: Some(root_id),
                source: SampleCode::D.relative_path().to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
                upload_id: None,
            },
            None,
        )
        .expect("replace content");

    let (_reader_sid, mut reader) = ws.issue_session("event-reader", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "event-reader",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&saved_asset, &metadata_asset]),
            None,
            AccessFieldScope::Names,
            Some(&["summary"]),
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let reader_events = reader
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("reader events");
    let created = reader_events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.created" && event.data["asset_id"] == json!(saved_asset)
        })
        .expect("saved asset.created visible");
    assert!(created.data.get("source_asset_id").is_none());
    assert!(created.data.get("source_version_id").is_none());
    assert_eq!(created.data["actor"]["adapter"], json!("admin"));
    assert_eq!(created.data["actor"]["principal_id"], json!("local-admin"));
    assert!(!serde_json::to_string(created).unwrap().contains(&source));

    let invalidated = reader_events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.metadata_reverted"
                && event.data["asset_id"] == json!(metadata_asset)
        })
        .expect("invalidated event visible");
    assert_eq!(invalidated.data["changed_fields"], json!(["summary"]));
    assert_eq!(invalidated.data["invalidated_fields"], json!(["summary"]));

    // Admin still sees the source reference and full invalidated field list.
    let admin_events = ws
        .admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("admin events");
    assert!(admin_events.events.iter().any(|event| {
        event.event_type == "asset.created"
            && event.data["asset_id"] == json!(saved_asset)
            && event.data["source_asset_id"] == json!(source)
            && event.data["source_version_id"] == json!(source_version)
    }));
    assert!(admin_events.events.iter().any(|event| {
        event.event_type == "asset.metadata_reverted"
            && event.data["asset_id"] == json!(metadata_asset)
            && event.data["invalidated_fields"] == json!(["title", "summary"])
    }));
}

#[test]
fn access_events_has_more_and_next_seq_ignore_hidden_events() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &["a"], None);
    let (_b, _) = ws.import_named(SampleCode::B, None, "Beta", &["b"], None);
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Alpha Updated".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("admin metadata");
    let (_sid, mut reader) = ws.issue_session("page-reader", CapabilityTier::ReadOnly);
    allow_assets(&mut ws.admin, "page-reader", &[&a]);

    let all = reader
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("all visible");
    assert!(all.events.len() >= 2, "{:?}", all.events);
    let last_visible = all.events.last().unwrap().seq;
    assert!(all.latest_seq > last_visible);
    let first_visible = all.events[0].seq;

    let tail_page = reader
        .events_read(&EventsReadParams {
            after_seq: Some(last_visible.saturating_sub(1)),
            limit: Some(1),
        })
        .expect("tail page");
    assert_eq!(tail_page.events.len(), 1);
    assert_eq!(tail_page.events[0].seq, last_visible);
    assert!(!tail_page.has_more);
    assert_eq!(tail_page.next_seq, tail_page.latest_seq);

    let first_page = reader
        .events_read(&EventsReadParams {
            after_seq: Some(first_visible.saturating_sub(1)),
            limit: Some(1),
        })
        .expect("first page");
    assert_eq!(first_page.events.len(), 1);
    assert_downstream_visible(&all.events, first_page.events[0].seq);
    assert!(first_page.has_more);
    assert_eq!(first_page.next_seq, first_page.events[0].seq);
}

fn assert_downstream_visible(events: &[Event], seq: u64) {
    assert!(
        events.iter().any(|event| event.seq > seq),
        "page reports has_more only when a later visible event exists"
    );
}

#[test]
fn access_metadata_history_filters_hidden_relations() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_sample(SampleCode::A);
    let (b, _) = ws.import_sample(SampleCode::B);
    let (c, _) = ws.import_sample(SampleCode::C);
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        relations_add: Some(vec![
                            RelationRef {
                                kind: RelationKind::References,
                                asset_id: b.clone(),
                            },
                            RelationRef {
                                kind: RelationKind::References,
                                asset_id: c.clone(),
                            },
                        ]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("add relations");
    let (_sid, mut reader) = ws.issue_session("relation-reader", CapabilityTier::ReadOnly);
    set_rule(
        &mut ws.admin,
        rule_params(
            PrincipalKind::Ai,
            "relation-reader",
            AccessEffect::Allow,
            AccessResourceScope::AssetIds,
            Some(&[&a, &c]),
            None,
            AccessFieldScope::All,
            None,
            AccessCollectionScope::All,
            None,
        ),
        None,
    );
    let asset = reader
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get")
        .items[0]
        .asset
        .clone()
        .expect("asset");
    assert_eq!(
        asset.metadata.fields.relations,
        vec![RelationRef {
            kind: RelationKind::References,
            asset_id: c.clone(),
        }]
    );
    let serialized = serde_json::to_string(&asset.metadata).unwrap();
    assert!(
        !serialized.contains(&b),
        "hidden relation target leaked: {serialized}"
    );
    assert!(serialized.contains(&c));
}

#[test]
fn access_write_errors_for_hidden_assets_are_not_found() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "VisibleA", &[], None);
    let (hidden_active, _) = ws.import_named(SampleCode::B, None, "HiddenActive", &[], None);
    let (hidden_trashed, _) = ws.import_named(SampleCode::C, None, "HiddenTrashed", &[], None);
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: hidden_trashed.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash c");
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "writable".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("collection");
    let collection_id = created.operations[0].collection_id.clone().unwrap();
    let (_sid, mut agent) = ws.issue_session("hidden-writer", CapabilityTier::MetadataWrite);
    allow_assets(&mut ws.admin, "hidden-writer", &[&a]);

    for hidden in [&hidden_active, &hidden_trashed] {
        let update = agent
            .assets_update_metadata(
                &UpdateMetadataParams {
                    dry_run: None,
                    atomic: None,
                    approval_id: None,
                    items: vec![UpdateMetadataItem {
                        asset_id: hidden.clone(),
                        expected_metadata_revision: 99,
                        expected_version: None,
                        mode: None,
                        patch: MetadataPatch {
                            title: Some("nope".to_string()),
                            ..MetadataPatch::default()
                        },
                    }],
                },
                None,
            )
            .expect("update response");
        assert_eq!(update.failure_count, 1);
        assert_eq!(
            update.items[0].error.as_ref().unwrap().code,
            ErrorCode::NotFound
        );

        let revert = agent
            .assets_revert_metadata(
                &RevertMetadataParams {
                    dry_run: None,
                    atomic: None,
                    approval_id: None,
                    items: vec![RevertMetadataItem {
                        asset_id: hidden.clone(),
                        expected_metadata_revision: 99,
                        to_revision: 1,
                        fields: None,
                    }],
                },
                None,
            )
            .expect("revert response");
        assert_eq!(revert.failure_count, 1);
        assert_eq!(
            revert.items[0].error.as_ref().unwrap().code,
            ErrorCode::NotFound
        );

        let review = agent
            .assets_review_metadata(
                &ReviewMetadataParams {
                    dry_run: None,
                    atomic: None,
                    items: vec![ReviewMetadataItem {
                        asset_id: hidden.clone(),
                        expected_metadata_revision: 99,
                        fields: vec!["title".to_string()],
                    }],
                },
                None,
            )
            .expect("review response");
        assert_eq!(review.failure_count, 1);
        assert_eq!(
            review.items[0].error.as_ref().unwrap().code,
            ErrorCode::NotFound
        );

        let members = agent
            .collections_update(
                &CollectionsUpdateParams {
                    dry_run: None,
                    atomic: None,
                    operations: vec![CollectionOperation::AddMembers {
                        collection_id: collection_id.clone(),
                        asset_ids: vec![hidden.clone()],
                    }],
                },
                None,
            )
            .expect("member response");
        assert_eq!(members.failure_count, 1);
        assert_eq!(
            members.operations[0].failed[0].error.code,
            ErrorCode::NotFound
        );
    }

    // Visible asset updates still work under the same rule.
    let visible = agent
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Allowed update".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("visible update");
    assert_eq!(visible.success_count, 1, "{visible:?}");
}

#[test]
fn access_approval_request_hides_assets_and_fields() {
    let mut ws = Workspace::start();
    let (visible, _) = ws.import_named(SampleCode::A, None, "Visible", &[], None);
    let (hidden_active, _) = ws.import_named(SampleCode::B, None, "HiddenActive", &[], None);
    let (hidden_trashed, _) = ws.import_named(SampleCode::C, None, "HiddenTrashed", &[], None);
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: hidden_trashed.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(0),
                approval_ttl_seconds: Some(600),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(4),
            },
            None,
        )
        .expect("policy");
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("field policy");
    let (_sid, mut agent) = ws.issue_session("approval-access", CapabilityTier::FullContentWrite);
    let rule = allow_assets(&mut ws.admin, "approval-access", &[&visible]);

    for hidden in [&hidden_active, &hidden_trashed] {
        let update_error = expect_api_error(agent.approval_request(
            &ApprovalRequestParams {
                action: "assets.update_metadata".to_string(),
                params: json!({
                    "items": [{
                        "asset_id": hidden,
                        "expected_metadata_revision": 99,
                        "patch": {"notes": "hidden note"}
                    }]
                }),
                target_session_id: None,
            },
            None,
        ));
        assert_eq!(update_error.code, ErrorCode::NotFound);

        let revert_error = expect_api_error(agent.approval_request(
            &ApprovalRequestParams {
                action: "assets.revert_metadata".to_string(),
                params: json!({
                    "items": [{
                        "asset_id": hidden,
                        "expected_metadata_revision": 99,
                        "to_revision": 1,
                        "fields": ["notes"]
                    }]
                }),
                target_session_id: None,
            },
            None,
        ));
        assert_eq!(revert_error.code, ErrorCode::NotFound);

        let trash_error = expect_api_error(agent.approval_request(
            &ApprovalRequestParams {
                action: "assets.trash".to_string(),
                params: json!({"items": [{"asset_id": hidden}]}),
                target_session_id: None,
            },
            None,
        ));
        assert_eq!(trash_error.code, ErrorCode::NotFound);
    }

    // Visible asset behavior is unchanged: restricted field creates an approval.
    let created = agent
        .approval_request(
            &ApprovalRequestParams {
                action: "assets.update_metadata".to_string(),
                params: json!({
                    "items": [{
                        "asset_id": visible,
                        "expected_metadata_revision": 1,
                        "patch": {"notes": "visible note"}
                    }]
                }),
                target_session_id: None,
            },
            None,
        )
        .expect("visible approval request");
    assert_eq!(created.status, ApprovalStatus::Pending);
    assert_eq!(created.action, "assets.update_metadata");
    assert_eq!(
        created.params["items"][0]["patch"],
        json!({"notes": "visible note"})
    );

    // Field-level restrictions reject hidden fields before policy validation.
    let _rule_fields = set_rule(
        &mut ws.admin,
        AccessRuleSetParams {
            rule_id: Some(rule.rule.rule_id.clone()),
            expected_revision: Some(rule.rule.revision),
            ..rule_params(
                PrincipalKind::Ai,
                "approval-access",
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(&[&visible]),
                None,
                AccessFieldScope::Names,
                Some(&["summary"]),
                AccessCollectionScope::All,
                None,
            )
        },
        None,
    );
    let update_field_error = expect_api_error(agent.approval_request(
        &ApprovalRequestParams {
            action: "assets.update_metadata".to_string(),
            params: json!({
                "items": [{
                    "asset_id": visible,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "hidden field"}
                }]
            }),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(update_field_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        update_field_error.details["reason"],
        json!("field_out_of_scope")
    );
    assert_eq!(update_field_error.details["field"], json!("notes"));
    let revert_field_error = expect_api_error(agent.approval_request(
        &ApprovalRequestParams {
            action: "assets.revert_metadata".to_string(),
            params: json!({
                "items": [{
                    "asset_id": visible,
                    "expected_metadata_revision": 1,
                    "to_revision": 1,
                    "fields": ["notes"]
                }]
            }),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(revert_field_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        revert_field_error.details["reason"],
        json!("field_out_of_scope")
    );
    assert_eq!(revert_field_error.details["field"], json!("notes"));
}

#[test]
fn access_derivation_hides_unreadable_delivery_reference() {
    let mut ws = Workspace::start();
    let (source, source_version) = ws.import_sample(SampleCode::A);
    let (_owner_sid, mut owner) =
        ws.issue_session("delivery-owner", CapabilityTier::FullContentWrite);
    let target_dir = ws.tmp_path("derivation-export");
    fs::create_dir_all(&target_dir).expect("target dir");
    let export = owner
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("delivery".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: source.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("export");
    let export_job = ws.wait_job(&export.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    let save_as = owner
        .assets_save_as(
            &SaveAsParams {
                asset_id: source.clone(),
                version_id: Some(source_version.clone()),
                selection: None,
                placement: Some(Placement {
                    path: "/saved/derivation".to_string(),
                }),
                metadata: None,
                delivery_id: Some(export.delivery_id.clone()),
                delivery_item_index: Some(0),
            },
            None,
        )
        .expect("save_as from delivery");
    let save_as_job = ws.wait_job(&save_as.job_id);
    assert_eq!(save_as_job.status, JobStatus::Succeeded, "{save_as_job:?}");
    let child = match save_as_job.result.expect("save_as result") {
        JobResult::SaveAs(result) => result.asset_id,
        other => panic!("unexpected {other:?}"),
    };
    let admin_child = ws.get_asset(&child).asset.expect("admin child");
    assert_eq!(
        admin_child
            .derivation
            .as_ref()
            .unwrap()
            .source_delivery_id
            .as_deref(),
        Some(export.delivery_id.as_str())
    );

    let (_reader_sid, mut reader) = ws.issue_session("derivation-reader", CapabilityTier::ReadOnly);
    allow_assets(&mut ws.admin, "derivation-reader", &[&source, &child]);
    let visible = reader
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: child.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("reader get")
        .items[0]
        .asset
        .clone()
        .expect("child asset");
    let serialized_visible = serde_json::to_string(&visible).unwrap();
    let derivation = visible.derivation.expect("derivation");
    assert_eq!(derivation.source_asset_id, source);
    assert_eq!(derivation.source_delivery_id, None);
    assert_eq!(derivation.source_delivery_item_index, None);
    assert!(!serialized_visible.contains(&export.delivery_id));
}

#[test]
fn access_scope_is_independent_of_tags_and_collections_and_hides_purged_candidates() {
    let mut ws = Workspace::start();
    let (a, _) = ws.import_named(SampleCode::A, None, "Alpha", &["alpha"], None);
    let (b, _) = ws.import_named(SampleCode::B, None, "Beta", &["beta"], None);
    let (_c, _) = ws.import_named(SampleCode::C, None, "Gamma", &["gamma"], None);
    let created = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "scope".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("create collection");
    let collection_id = created.operations[0].collection_id.clone().unwrap();
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![a.clone(), b.clone()],
                }],
            },
            None,
        )
        .expect("add collection members");

    let (_sid, mut alice) = ws.issue_session("scope-agent", CapabilityTier::ReadOnly);
    let set = alice
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("scope-set".to_string()),
                capacity: None,
                ttl_seconds: None,
                items: Some(vec![
                    CandidateRefInput {
                        asset_id: a.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                    CandidateRefInput {
                        asset_id: b.clone(),
                        version_id: None,
                        sequence_name: None,
                        frame_key: None,
                    },
                ]),
            },
            None,
        )
        .expect("create candidate set before rules");
    allow_assets(&mut ws.admin, "scope-agent", &[&a]);
    let before = alice
        .assets_search(&SearchParams::default())
        .expect("search before metadata changes");
    assert_eq!(
        before
            .items
            .iter()
            .map(|item| item.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![a.clone()]
    );

    // Tags and collection membership are ordinary metadata and must not widen
    // or narrow the independent access scope.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        tags_add: Some(vec!["shared".to_string()]),
                        tags_remove: Some(vec!["alpha".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update visible tags");
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: b.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        tags_add: Some(vec!["shared".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update hidden tags");
    ws.admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::RemoveMembers {
                        collection_id: collection_id.clone(),
                        asset_ids: vec![a.clone()],
                    },
                    CollectionOperation::AddMembers {
                        collection_id: collection_id.clone(),
                        asset_ids: vec![b.clone(), a.clone()],
                    },
                ],
            },
            None,
        )
        .expect("move collection members");
    let after = alice
        .assets_search(&SearchParams::default())
        .expect("search after metadata changes");
    assert_eq!(
        after
            .items
            .iter()
            .map(|item| item.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![a.clone()]
    );
    assert_eq!(after.items[0].title.as_deref(), Some("Alpha"));
    let hidden_get = alice
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: b.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets get hidden");
    assert_eq!(hidden_get.failure_count, 1);
    assert_eq!(
        hidden_get.items[0]
            .error
            .as_ref()
            .expect("hidden error")
            .code,
        ErrorCode::NotFound
    );

    // Hidden + purged must stay unauthorized without leaking version/revision,
    // and preview must not disclose the purge state.
    {
        let db = open_db(&ws.library);
        db.execute(
            "UPDATE assets SET lifecycle = 'purged', purge_after_epoch = 0 WHERE asset_id = ?1",
            [&b],
        )
        .expect("mark hidden asset purged");
    }
    let resolved = alice
        .candidates_get(&CandidatesGetParams {
            candidate_set_id: set.candidate_set_id.clone(),
            include_assets: Some(true),
        })
        .expect("candidate get hidden purged");
    let item = &resolved.items[1];
    assert_eq!(item.state, CandidateItemState::Unauthorized);
    assert_eq!(item.state_reason.as_deref(), Some("asset_unauthorized"));
    assert!(item.current_version_id.is_none());
    assert!(item.current_metadata_revision.is_none());
    assert!(item.hint.is_none());
    assert!(item.asset.is_none());
    let preview_error = expect_api_error(alice.candidates_preview(&CandidatesPreviewParams {
        candidate_set_id: set.candidate_set_id.clone(),
        index: 1,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: Some("f00".to_string()),
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::NotFound);
    assert_ne!(
        preview_error.details.get("reason").and_then(Value::as_str),
        Some("asset_purged")
    );
    let similar_error = expect_api_error(alice.assets_find_similar(&FindSimilarParams {
        reference: FindSimilarReference {
            asset_id: None,
            version_id: None,
            sequence_name: None,
            frame_key: None,
            candidate_set_id: Some(set.candidate_set_id.clone()),
            index: Some(1),
            track_id: None,
            time_ms: None,
        },
        granularity: None,
        limit: None,
        filters: None,
        preview: None,
        exclude_same_asset: None,
        include_identical_sources: None,
        cursor: None,
    }));
    assert_eq!(similar_error.code, ErrorCode::NotFound);
    assert_ne!(
        similar_error.details.get("reason").and_then(Value::as_str),
        Some("asset_purged")
    );
}
