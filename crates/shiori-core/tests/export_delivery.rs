use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::auth::sha256_hex;
use shiori_core::media::decode_png_bytes;
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

const SAMPLE_PIXEL_HASHES: [&str; 8] = [
    "3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52",
    "2b4bd25b83fef3767f27a3ea2496b5a94eb1fdbe42bfe1d3b9713a4ddf665104",
    "6b81b27b943fc5d8eb2f7263388c128ea7b5b0fe425b0c8553925468564772eb",
    "2d511a289c7378aafd4ce5aaf288aea6ae0a0b0522064cd10127fa95525c08e9",
    "43e5e70944294fa15078c266290be095d22b8a38ce38d730f341f35ceebf660c",
    "4f392fdb4787806faebd80787c4933fafceaf1af951cd953652105b415ef1594",
    "8cb1064e2eb3576148dd2350986a8d24b802e86f1c442e7986f178452db511a5",
    "4fe7b59af6de3b665b67788cc2f99892ab827efae3a467342b3bb4e3bc8e5bfe",
];

fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

struct CoreProc {
    child: Child,
    runtime: PathBuf,
    log: PathBuf,
    finished: bool,
}

impl CoreProc {
    fn spawn_env(library: &Path, runtime: &Path, log: &Path, envs: &[(&str, &str)]) -> Self {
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
        Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        }
    }

    fn start_env(
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
        let mut proc = Self::spawn_env(library, runtime, log, envs);
        let client = proc.wait_ready();
        (proc, client)
    }

    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
        Self::start_env(library, runtime, log, &[])
    }

    fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&self.runtime)
                && client.admin_server_info().is_ok()
            {
                return client;
            }
            if Instant::now() >= deadline {
                panic!(
                    "core did not become ready in time; log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        if self.wait_exit(Duration::from_secs(5)).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    samples_root: PathBuf,
    out_roots: PathBuf,
}

fn make_workspace() -> Workspace {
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

fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

fn add_import_root(admin: &mut ApiClient, root: &Path) -> String {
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

fn export_params(target_dir: &Path, relative_dir: Option<&str>, asset_id: &str) -> ExportParams {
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

fn issue_session(admin: &mut ApiClient, subject: &str, tier: CapabilityTier) -> IssueSessionResult {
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

fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            return job;
        }
        assert!(Instant::now() < deadline, "job timeout: {job:?}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn import_samples(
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

fn import_custom(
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

#[test]
fn export_target_validation_read_only_session_and_no_output_root_grant() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "400"),
        ],
    );
    let import_root_id = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root_id, &[SampleCode::A]);
    let (asset_id, version_id) = imported.get("A").unwrap().clone();
    let out1 = workspace.out_roots.join("target1");
    let out2 = workspace.out_roots.join("target2");
    fs::create_dir_all(&out1).unwrap();
    fs::create_dir_all(&out2).unwrap();
    let out1 = fs::canonicalize(&out1).unwrap();
    let out2 = fs::canonicalize(&out2).unwrap();
    let out1_text = out1.to_string_lossy().into_owned();
    let library_id = admin.server_info().unwrap().library_id;

    // Output-root management and session output scopes no longer exist.
    for method in [
        "admin.output_root.add",
        "admin.output_root.list",
        "admin.output_root.remove",
        "admin.output_root.grant",
        "admin.output_root.revoke",
    ] {
        let error = expect_api_error(admin.call_value(method, json!({}), None));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{method}");
        assert_eq!(error.details["field"], json!("method"), "{method}");
        assert_eq!(error.details["reason"], json!("unknown_method"), "{method}");
    }
    let mut issue_value = serde_json::to_value(IssueSessionParams {
        principal: PrincipalRef {
            kind: PrincipalKind::Ai,
            id: "scope-bad".to_string(),
            display_name: None,
        },
        adapter: "mcp".to_string(),
        client_name: None,
        tier: Some(CapabilityTier::FullContentWrite),
        scope: Some(SessionScope {
            library_id: library_id.clone(),
        }),
        ttl_seconds: Some(3600),
        quota: None,
    })
    .unwrap();
    issue_value["scope"]["output_root_ids"] = json!([]);
    let error = expect_api_error(admin.call_value("admin.session.issue", issue_value, None));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("output_root_ids"));
    assert_eq!(error.details["reason"], json!("unknown_field"));

    // Read-only sessions can export directly; no root grant or approval applies.
    let session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "readonly-export".to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: Some(SessionScope {
                library_id: library_id.clone(),
            }),
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue read-only session");
    assert_eq!(session.session.tier, CapabilityTier::ReadOnly);
    assert_eq!(
        serde_json::to_value(&session.session.scope).unwrap(),
        json!({"library_id": library_id})
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, session.token.clone()).unwrap();

    let invalid_targets = [
        ("relative/path".to_string(), "not_absolute_or_missing"),
        ("   ".to_string(), "not_absolute_or_missing"),
        (
            workspace
                .out_roots
                .join("missing-target")
                .to_string_lossy()
                .into_owned(),
            "not_absolute_or_missing",
        ),
    ];
    for (bad_target, reason) in invalid_targets {
        let error = expect_api_error(admin.assets_export(
            &export_params(Path::new(bad_target.as_str()), None, &asset_id),
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad_target}");
        assert_eq!(error.details["field"], json!("target_dir"), "{bad_target}");
        assert_eq!(error.details["reason"], json!(reason), "{bad_target}");
    }
    let empty_target =
        expect_api_error(admin.assets_export(&export_params(Path::new(""), None, &asset_id), None));
    assert_eq!(empty_target.code, ErrorCode::InvalidRequest);
    assert_eq!(empty_target.details["field"], json!("target_dir"));
    assert_eq!(empty_target.details["reason"], json!("invalid_value"));
    let missing_target = expect_api_error(admin.call_value(
        "assets.export",
        json!({"items": [{"asset_id": asset_id}]}),
        None,
    ));
    assert_eq!(missing_target.code, ErrorCode::InvalidRequest);
    assert_eq!(missing_target.details["field"], json!("target_dir"));
    assert_eq!(missing_target.details["reason"], json!("missing_field"));
    let legacy_root = expect_api_error(admin.call_value(
        "assets.export",
        json!({
            "root_id": uuid::Uuid::new_v4().to_string(),
            "target_dir": out1_text,
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(legacy_root.code, ErrorCode::InvalidRequest);
    assert_eq!(legacy_root.details["field"], json!("root_id"));
    assert_eq!(legacy_root.details["reason"], json!("unknown_field"));

    let file_path = workspace.out_roots.join("a-file");
    fs::write(&file_path, b"x").unwrap();
    let library_inside = workspace.library.join("inside-target");
    fs::create_dir_all(&library_inside).unwrap();
    let runtime_inside = workspace.runtime.join("inside-target");
    fs::create_dir_all(&runtime_inside).unwrap();
    let mut forbidden_targets = Vec::new();
    forbidden_targets.extend([
        (
            file_path.to_string_lossy().into_owned(),
            "not_directory".to_string(),
        ),
        (
            workspace.library.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
        (
            library_inside.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
        (
            workspace._tmp.path().to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
        (
            workspace.runtime.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
        (
            runtime_inside.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ),
    ]);
    #[cfg(unix)]
    {
        let link = workspace.out_roots.join("target-link");
        std::os::unix::fs::symlink(&out1, &link).unwrap();
        forbidden_targets.push((
            link.to_string_lossy().into_owned(),
            "path_not_allowed".to_string(),
        ));
        forbidden_targets.push(("/".to_string(), "path_not_allowed".to_string()));
    }
    for (bad_target, reason) in forbidden_targets {
        let error = expect_api_error(admin.assets_export(
            &export_params(Path::new(bad_target.as_str()), None, &asset_id),
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad_target}");
        assert_eq!(error.details["field"], json!("target_dir"), "{bad_target}");
        assert_eq!(error.details["reason"], json!(reason), "{bad_target}");
    }

    // Relative path grammar and target parent/symlink checks.
    for bad_dir in [
        "../escape",
        "a//b",
        "/absolute",
        "trailing/",
        "bad:name",
        ".shiori-internal",
        ".SHIORI-upper",
        "CON",
        "nul.txt",
        "Aux ",
        "COM1.any",
        "Trailing.",
        "Trailing ",
    ] {
        let error = expect_api_error(
            admin.assets_export(&export_params(&out1, Some(bad_dir), &asset_id), None),
        );
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad_dir}");
        assert_eq!(error.details["field"], json!("relative_dir"), "{bad_dir}");
        assert_eq!(
            error.details["reason"],
            json!("invalid_relative_dir"),
            "{bad_dir}"
        );
    }
    let long_segment = "a".repeat(65);
    let too_many_segments = vec!["a"; 17].join("/");
    for bad_dir in [long_segment, too_many_segments] {
        let error = expect_api_error(
            admin.assets_export(&export_params(&out1, Some(&bad_dir), &asset_id), None),
        );
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("relative_dir"));
        assert_eq!(error.details["reason"], json!("invalid_relative_dir"));
    }
    let error = expect_api_error(admin.assets_export(
        &export_params(&out1, Some("missing/child"), &asset_id),
        None,
    ));
    assert_eq!(error.details["reason"], json!("parent_not_found"));
    fs::write(out1.join("file.txt"), b"x").unwrap();
    let error = expect_api_error(admin.assets_export(
        &export_params(&out1, Some("file.txt/child"), &asset_id),
        None,
    ));
    assert_eq!(error.details["reason"], json!("parent_not_directory"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&out2, out1.join("link-dir")).unwrap();
        let error = expect_api_error(admin.assets_export(
            &export_params(&out1, Some("link-dir/child"), &asset_id),
            None,
        ));
        assert_eq!(error.details["reason"], json!("symlink_not_allowed"));
    }

    // Existing targets are never overwritten.
    let existing = out1.join("existing-target");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("marker.txt"), b"keep").unwrap();
    let error = expect_api_error(admin.assets_export(
        &export_params(&out1, Some("existing-target"), &asset_id),
        None,
    ));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("target_exists"));
    assert_eq!(fs::read(existing.join("marker.txt")).unwrap(), b"keep");
    assert!(!existing.join("manifest.json").exists());
    fs::write(out1.join("existing-file"), b"keep-file").unwrap();
    let error = expect_api_error(admin.assets_export(
        &export_params(&out1, Some("existing-file"), &asset_id),
        None,
    ));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("target_exists"));
    assert_eq!(fs::read(out1.join("existing-file")).unwrap(), b"keep-file");

    // Duplicate delivery targets conflict while the target does not yet exist.
    let readonly_params = export_params(&out1, Some("readonly-export"), &asset_id);
    let submit = data
        .assets_export(&readonly_params, Some("readonly-export-1"))
        .expect("read-only session export submit");
    assert_eq!(submit.status, JobStatus::Queued);
    let expected_target = out1.join("readonly-export");
    assert_eq!(PathBuf::from(&submit.target_path), expected_target);
    assert_eq!(submit.processor.id, "shiori-export-frames");
    assert_eq!(submit.items[0].version_id, version_id);
    let submit_value = serde_json::to_value(&submit).unwrap();
    assert!(submit_value.get("root_id").is_none());
    assert!(submit_value.get("target_relative_path").is_none());
    assert_eq!(
        PathBuf::from(submit_value["target_path"].as_str().unwrap()),
        expected_target
    );
    let duplicate = expect_api_error(admin.assets_export(&readonly_params, None));
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert_eq!(duplicate.details["reason"], json!("target_exists"));
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.expect("job result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    assert!(!result.aborted);
    assert_eq!(PathBuf::from(&result.target_path), expected_target);
    assert_eq!(result.success_count, 1);
    assert!(expected_target.join("manifest.json").is_file());
    assert!(expected_target.join("items/0000/frames/f00.png").is_file());
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .expect("delivery get");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(
        PathBuf::from(&delivery.delivery.target_path),
        expected_target
    );
    let delivery_value = serde_json::to_value(&delivery.delivery).unwrap();
    assert!(delivery_value.get("root_id").is_none());
    assert!(delivery_value.get("target_relative_path").is_none());
    let deliveries = admin
        .deliveries_list(&DeliveriesListParams::default())
        .expect("deliveries list");
    assert_eq!(deliveries.deliveries.len(), 1);
    let error = expect_api_error(admin.call_value(
        "deliveries.list",
        json!({"root_id": uuid::Uuid::new_v4().to_string()}),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("root_id"));
    assert_eq!(error.details["reason"], json!("unknown_field"));
    let _ = out2;
    proc.stop();
}

fn export_spec(mode: ExportMode, selection: Option<ExportSelection>) -> ExportSpec {
    ExportSpec {
        mode: Some(mode),
        format: Some(ExportFormat::Png),
        selection,
        timed: None,
    }
}

fn find_manifest_output<'a>(manifest: &'a Value, frame_key: &str) -> &'a Value {
    manifest["items"][0]["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|output| output["frame_key"] == json!(frame_key))
        .expect("frame output")
}

#[test]
fn export_frames_source_files_manifest_limits_and_validation() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let import_root_id = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root_id, &[SampleCode::A]);
    let (asset_id, version_id) = imported.get("A").unwrap().clone();
    let out1 = workspace.out_roots.join("export-out");
    fs::create_dir_all(&out1).unwrap();
    let out1 = fs::canonicalize(&out1).unwrap();
    let out1_text = out1.to_string_lossy().into_owned();
    let session = issue_session(&mut admin, "export-user", CapabilityTier::FullContentWrite);
    let mut data = ApiClient::connect_data(&workspace.runtime, session.token.clone()).unwrap();
    // Pause derived outbox consumption so unrelated background derivation does
    // not change index_generation during the export assertions.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let generation_before = admin.server_info().unwrap().index_generation;

    let params = ExportParams {
        target_dir: out1_text.clone(),
        relative_dir: None,
        spec: None,
        items: vec![ExportItemRequest {
            asset_id: asset_id.clone(),
            version_id: None,
        }],
    };
    let submit = data
        .assets_export(&params, Some("export-frames-1"))
        .expect("submit frames export");
    assert_eq!(submit.status, JobStatus::Queued);
    let expected_default = out1.join(format!("shiori-export-{}", submit.delivery_id));
    assert_eq!(PathBuf::from(&submit.target_path), expected_default);
    assert_eq!(submit.processor.id, "shiori-export-frames");
    assert_eq!(submit.processor.version, "1");
    assert_eq!(submit.items.len(), 1);
    assert_eq!(submit.items[0].asset_id, asset_id);
    assert_eq!(submit.items[0].version_id, version_id);
    assert_eq!(submit.items[0].asset_class, AssetClass::FrameSequence);
    assert_eq!(submit.items[0].output_count, 7);
    assert_eq!(submit.items[0].output_bytes, None);
    let submit_value = serde_json::to_value(&submit).unwrap();
    assert!(submit_value.get("root_id").is_none());
    assert!(submit_value.get("target_relative_path").is_none());
    assert_eq!(
        admin.server_info().unwrap().index_generation,
        generation_before
    );

    // Idempotent replay returns the same job and delivery.
    let replayed = data
        .assets_export(&params, Some("export-frames-1"))
        .expect("replay export");
    assert_eq!(replayed.job_id, submit.job_id);
    assert_eq!(replayed.delivery_id, submit.delivery_id);
    let mut other_params = params.clone();
    other_params.relative_dir = Some("different-dir".to_string());
    let error = expect_api_error(data.assets_export(&other_params, Some("export-frames-1")));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );

    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(job.kind, JobKind::ExportAssets);
    let result = match job.result.expect("result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(!result.aborted);
    assert_eq!(result.delivery_id, submit.delivery_id);
    assert_eq!(PathBuf::from(&result.target_path), expected_default);
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 0);
    assert_eq!(result.items.len(), 1);
    assert!(result.items[0].ok);
    assert_eq!(result.items[0].output_count, 7);
    assert!(result.items[0].output_bytes > 0);
    assert!(result.manifest_sha256.len() == 64);
    assert!(result.manifest_size_bytes > 0);
    assert_eq!(
        admin.server_info().unwrap().index_generation,
        generation_before
    );

    let delivery = data
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("delivery get");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(delivery.delivery.job_id, submit.job_id);
    assert_eq!(
        PathBuf::from(&delivery.delivery.target_path),
        expected_default
    );
    assert_eq!(delivery.delivery.item_count, 1);
    assert_eq!(delivery.delivery.output_count, 7);
    assert_eq!(delivery.delivery.total_bytes, result.items[0].output_bytes);
    assert_eq!(
        delivery.delivery.manifest_schema.as_deref(),
        Some("shiori-export-manifest-v1")
    );
    assert_eq!(
        delivery.delivery.manifest_sha256.as_deref(),
        Some(result.manifest_sha256.as_str())
    );
    assert_eq!(
        delivery.delivery.manifest_size_bytes,
        Some(result.manifest_size_bytes)
    );
    let delivery_value = serde_json::to_value(&delivery.delivery).unwrap();
    assert!(delivery_value.get("root_id").is_none());
    assert!(delivery_value.get("target_relative_path").is_none());
    let manifest_json = delivery.manifest_json.clone().expect("manifest_json");
    assert!(!manifest_json.contains('\n'));
    assert!(manifest_json.starts_with("{\"items\":["));
    assert_eq!(sha256_hex(manifest_json.as_bytes()), result.manifest_sha256);
    assert_eq!(manifest_json.len() as u64, result.manifest_size_bytes);
    let manifest: Value = serde_json::from_str(&manifest_json).unwrap();
    assert_eq!(manifest["schema"], json!("shiori-export-manifest-v1"));
    let item = &manifest["items"][0];
    assert_eq!(item["index"], json!(0));
    assert_eq!(item["source"]["asset_id"], json!(asset_id));
    assert_eq!(item["source"]["version_id"], json!(version_id));
    assert_eq!(item["source"]["version_number"], json!(1));
    assert_eq!(item["source"]["asset_class"], json!("frame_sequence"));
    assert_eq!(item["source"]["default_sequence"], json!("default"));
    assert_eq!(item["source_files"].as_array().unwrap().len(), 1);
    assert_eq!(item["source_files"][0]["role"], json!("primary"));
    assert_eq!(item["source_files"][0]["name"], json!("upward_burst.png"));
    assert_eq!(
        item["source_files"][0]["blob_sha256"],
        json!("04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d")
    );
    assert_eq!(item["frame_map"]["mode"], json!("grid"));
    assert_eq!(item["frame_map"]["grid"]["columns"], json!(4));
    assert_eq!(item["frame_map"]["grid"]["rows"], json!(2));
    let manifest_frames = item["frame_map"]["frames"].as_array().unwrap();
    assert_eq!(manifest_frames.len(), 8);
    for (index, frame) in manifest_frames.iter().enumerate() {
        assert_eq!(frame["key"], json!(format!("f{index:02}")));
        assert_eq!(frame["index"], json!(index));
        assert_eq!(frame["source_file"], json!("primary"));
        assert_eq!(frame["display_size"], json!({"width": 64, "height": 64}));
        assert_eq!(frame["pixel_sha256"], json!(SAMPLE_PIXEL_HASHES[index]));
        let fingerprint = frame["fingerprint"].as_str().unwrap();
        assert!(fingerprint.starts_with("fp1_"));
        assert_eq!(fingerprint.len(), 68);
    }
    assert_eq!(manifest_frames[7]["empty"], json!(true));
    let sequences = item["sequences"].as_array().unwrap();
    assert_eq!(sequences.len(), 1);
    assert_eq!(sequences[0]["name"], json!("default"));
    assert_eq!(
        sequences[0]["frames"],
        json!(["f00", "f01", "f02", "f03", "f04", "f05", "f06"])
    );
    assert_eq!(sequences[0]["fps"].as_f64(), Some(12.0));
    assert_eq!(sequences[0]["loop"], json!(false));
    assert!(manifest_json.contains("\"fps\":12,"));
    assert!(!manifest_json.contains("\"fps\":12.0"));
    let playback = sequences[0]["playback"].as_array().unwrap();
    assert_eq!(playback.len(), 7);
    assert_eq!(playback[0]["position"], json!(0));
    assert_eq!(playback[0]["frame_key"], json!("f00"));
    assert_eq!(playback[0]["frame_index"], json!(0));
    assert_eq!(playback[0]["time_ms"].as_f64(), Some(0.0));
    assert_eq!(playback[1]["time_ms"].as_f64(), Some(83.33333333333333));
    assert_eq!(playback[1]["duration_ms"].as_f64(), Some(83.33333333333333));
    assert_eq!(item["processor"]["id"], json!("shiori-export-frames"));
    assert_eq!(item["processor"]["version"], json!("1"));
    assert_eq!(
        item["processor"]["params"],
        json!({
            "format": "png",
            "mode": "frames",
            "selection": { "scope": "sequence", "sequence": "default" }
        })
    );
    let outputs = item["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 7);
    for (position, output) in outputs.iter().enumerate() {
        assert_eq!(output["index"], json!(position));
        assert_eq!(
            output["path"],
            json!(format!("items/0000/frames/f{position:02}.png"))
        );
        assert_eq!(output["mime"], json!("image/png"));
        assert_eq!(output["frame_key"], json!(format!("f{position:02}")));
        assert_eq!(output["sequence"], json!("default"));
        assert_eq!(output["position"], json!(position));
        assert_eq!(output["source_file"], json!({"role": "primary"}));
    }

    let target = PathBuf::from(&submit.target_path);
    let manifest_bytes = fs::read(target.join("manifest.json")).unwrap();
    assert_eq!(String::from_utf8(manifest_bytes).unwrap(), manifest_json);
    assert_eq!(sha256_hex(&manifest_json), result.manifest_sha256);
    for output in outputs {
        let path = target.join(output["path"].as_str().unwrap());
        let bytes = fs::read(&path).expect("output file exists");
        assert_eq!(bytes.len() as u64, output["size_bytes"].as_u64().unwrap());
        assert_eq!(sha256_hex(&bytes), output["sha256"].as_str().unwrap());
        shiori_core::export_manifest::verify_png_no_ancillary(&bytes).expect("no ancillary chunks");
        let decoded = decode_png_bytes(&bytes).expect("decode png");
        assert_eq!(decoded.width, 64);
        assert_eq!(decoded.height, 64);
        let frame_key = output["frame_key"].as_str().unwrap();
        let frame = manifest_frames
            .iter()
            .find(|frame| frame["key"] == json!(frame_key))
            .unwrap();
        assert_eq!(
            sha256_hex(&decoded.rgba),
            frame["pixel_sha256"].as_str().unwrap()
        );
    }

    // Scope all outputs include the empty f07 slot as a transparent PNG.
    let all_submit = data
        .assets_export(
            &ExportParams {
                target_dir: out1_text.clone(),
                relative_dir: Some("all-frames".to_string()),
                spec: Some(export_spec(
                    ExportMode::Frames,
                    Some(ExportSelection {
                        scope: Some(ExportSelectionScope::All),
                        sequence: None,
                        frame_keys: None,
                    }),
                )),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            None,
        )
        .expect("scope all submit");
    assert_eq!(all_submit.items[0].output_count, 8);
    let all_job = wait_job(&mut admin, &all_submit.job_id);
    assert_eq!(all_job.status, JobStatus::Succeeded, "{all_job:?}");
    let all_manifest = data
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: all_submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap()
        .manifest_json
        .unwrap();
    let all_manifest: Value = serde_json::from_str(&all_manifest).unwrap();
    let all_outputs = all_manifest["items"][0]["outputs"].as_array().unwrap();
    assert_eq!(all_outputs.len(), 8);
    assert_eq!(all_outputs[7]["frame_key"], json!("f07"));
    assert!(all_outputs[7].get("sequence").is_none());
    assert!(all_outputs[7].get("position").is_none());
    let empty_bytes = fs::read(
        out1.join("all-frames")
            .join(all_outputs[7]["path"].as_str().unwrap()),
    )
    .unwrap();
    let empty_decoded = decode_png_bytes(&empty_bytes).unwrap();
    assert!(empty_decoded.rgba.iter().all(|byte| *byte == 0));
    assert_eq!(sha256_hex(&empty_decoded.rgba), SAMPLE_PIXEL_HASHES[7]);

    // Explicit frame selection uses request order and requested paths.
    let subset = data
        .assets_export(
            &ExportParams {
                target_dir: out1_text.clone(),
                relative_dir: Some("subset".to_string()),
                spec: Some(export_spec(
                    ExportMode::Frames,
                    Some(ExportSelection {
                        scope: Some(ExportSelectionScope::Frames),
                        sequence: None,
                        frame_keys: Some(vec!["f02".to_string(), "f00".to_string()]),
                    }),
                )),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("subset submit");
    assert_eq!(subset.items[0].output_count, 2);
    let subset_job = wait_job(&mut admin, &subset.job_id);
    assert_eq!(subset_job.status, JobStatus::Succeeded, "{subset_job:?}");
    let subset_manifest: Value = serde_json::from_str(
        &data
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: subset.delivery_id.clone(),
                include_manifest: Some(true),
            })
            .unwrap()
            .manifest_json
            .unwrap(),
    )
    .unwrap();
    let subset_outputs = subset_manifest["items"][0]["outputs"].as_array().unwrap();
    assert_eq!(
        subset_outputs[0]["path"],
        json!("items/0000/frames/f00.png")
    );
    assert_eq!(subset_outputs[0]["frame_key"], json!("f02"));
    assert_eq!(
        subset_outputs[1]["path"],
        json!("items/0000/frames/f01.png")
    );
    assert_eq!(subset_outputs[1]["frame_key"], json!("f00"));
    assert!(subset_outputs[0].get("sequence").is_none());
    let subset_frame = find_manifest_output(&subset_manifest, "f02");
    assert_eq!(
        subset_manifest["items"][0]["outputs"].as_array().unwrap()[0]["sha256"],
        subset_frame["sha256"]
    );

    // Source files copy original blob bytes exactly.
    let source_bytes = fs::read(workspace.samples_root.join("a/upward_burst.png")).unwrap();
    let source_submit = data
        .assets_export(
            &ExportParams {
                target_dir: out1_text.clone(),
                relative_dir: Some("source-copy".to_string()),
                spec: Some(export_spec(ExportMode::SourceFiles, None)),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .expect("source_files submit");
    assert_eq!(source_submit.items[0].output_count, 1);
    assert_eq!(
        source_submit.items[0].output_bytes,
        Some(source_bytes.len() as u64)
    );
    let source_job = wait_job(&mut admin, &source_submit.job_id);
    assert_eq!(source_job.status, JobStatus::Succeeded, "{source_job:?}");
    let source_manifest: Value = serde_json::from_str(
        &data
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: source_submit.delivery_id.clone(),
                include_manifest: Some(true),
            })
            .unwrap()
            .manifest_json
            .unwrap(),
    )
    .unwrap();
    let source_output = &source_manifest["items"][0]["outputs"][0];
    assert_eq!(
        source_output["path"],
        json!("items/0000/source/file-0000.png")
    );
    assert_eq!(source_output["sha256"], json!(sha256_hex(&source_bytes)));
    assert_eq!(source_output["source_file"], json!({"role": "primary"}));
    assert!(source_output.get("frame_key").is_none());
    assert_eq!(
        source_manifest["items"][0]["processor"]["params"],
        json!({"format": "png", "mode": "source_files"})
    );
    assert_eq!(
        source_manifest["items"][0]["frame_map"]["frames"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
    let copied = fs::read(
        out1.join("source-copy")
            .join(source_output["path"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(copied, source_bytes);

    // Target collision is rejected without creating another job or delivery.
    let error = expect_api_error(data.assets_export(
        &ExportParams {
            target_dir: out1_text.clone(),
            relative_dir: Some("source-copy".to_string()),
            spec: Some(export_spec(ExportMode::SourceFiles, None)),
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("target_exists"));
    fs::create_dir_all(out1.join("manual-dir")).unwrap();
    let error = expect_api_error(data.assets_export(
        &ExportParams {
            target_dir: out1_text.clone(),
            relative_dir: Some("manual-dir".to_string()),
            spec: None,
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
        },
        None,
    ));
    assert_eq!(error.details["reason"], json!("target_exists"));

    // Path grammar and safety validation.
    for bad_dir in [
        "../escape",
        "a//b",
        "/absolute",
        "trailing/",
        "bad:name",
        ".shiori-internal",
        ".SHIORI-upper",
        "CON",
        "nul.txt",
        "Aux ",
        "COM1.any",
        "Trailing.",
        "Trailing ",
    ] {
        let error = expect_api_error(data.assets_export(
            &ExportParams {
                target_dir: out1_text.clone(),
                relative_dir: Some(bad_dir.to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{bad_dir}");
        assert_eq!(error.details["field"], json!("relative_dir"), "{bad_dir}");
        assert_eq!(
            error.details["reason"],
            json!("invalid_relative_dir"),
            "{bad_dir}"
        );
    }
    let long_segment = "a".repeat(65);
    let too_many_segments = vec!["a"; 17].join("/");
    for bad_dir in [long_segment, too_many_segments] {
        let error = expect_api_error(data.assets_export(
            &ExportParams {
                target_dir: out1_text.clone(),
                relative_dir: Some(bad_dir.clone()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("relative_dir"));
        assert_eq!(error.details["reason"], json!("invalid_relative_dir"));
    }
    let error = expect_api_error(data.assets_export(
        &ExportParams {
            target_dir: out1_text.clone(),
            relative_dir: Some("missing/child".to_string()),
            spec: None,
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
        },
        None,
    ));
    assert_eq!(error.details["reason"], json!("parent_not_found"));
    fs::write(out1.join("file.txt"), b"x").unwrap();
    let error = expect_api_error(data.assets_export(
        &ExportParams {
            target_dir: out1_text.clone(),
            relative_dir: Some("file.txt/child".to_string()),
            spec: None,
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
        },
        None,
    ));
    assert_eq!(error.details["reason"], json!("parent_not_directory"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&out1, out1.join("link-dir")).unwrap();
        let error = expect_api_error(data.assets_export(
            &ExportParams {
                target_dir: out1_text.clone(),
                relative_dir: Some("link-dir/child".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        ));
        assert_eq!(error.details["reason"], json!("symlink_not_allowed"));
    }

    // Spec and selection validation.
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.clone(),
            "spec": {"format": "jpeg"},
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(error.details["field"], json!("spec.format"));
    assert_eq!(error.details["reason"], json!("unsupported_format"));
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.clone(),
            "spec": {"mode": "video"},
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(error.details["field"], json!("spec.mode"));
    assert_eq!(error.details["reason"], json!("invalid_value"));
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.clone(),
            "spec": {"mode": "source_files", "selection": {}},
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(error.details["field"], json!("spec.selection"));
    assert_eq!(error.details["reason"], json!("not_allowed_for_mode"));
    for (selection, reason, field) in [
        (
            json!({"scope": "frames", "frame_keys": []}),
            "empty_frame_keys",
            "spec.selection.frame_keys",
        ),
        (
            json!({"scope": "frames", "frame_keys": ["f00", "f00"]}),
            "duplicate_frame_key",
            "spec.selection.frame_keys",
        ),
        (
            json!({"scope": "frames", "frame_keys": ["nope"]}),
            "unknown_frame_key",
            "spec.selection.frame_keys",
        ),
        (
            json!({"scope": "frames", "frame_keys": ["f00"], "sequence": "default"}),
            "field_not_allowed",
            "spec.selection.sequence",
        ),
        (
            json!({"scope": "all", "sequence": "default"}),
            "field_not_allowed",
            "spec.selection.sequence",
        ),
        (
            json!({"scope": "sequence", "sequence": "missing"}),
            "sequence_not_found",
            "",
        ),
    ] {
        let error = expect_api_error(data.call_value(
            "assets.export",
            json!({
                "target_dir": out1_text.clone(),
                "spec": {"mode": "frames", "selection": selection},
                "items": [{"asset_id": asset_id}]
            }),
            None,
        ));
        if reason == "sequence_not_found" {
            assert_eq!(error.code, ErrorCode::NotFound);
            assert_eq!(error.details["reason"], json!(reason));
        } else {
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{selection}");
            assert_eq!(error.details["reason"], json!(reason), "{selection}");
            assert_eq!(error.details["field"], json!(field), "{selection}");
        }
    }
    let too_many_frames: Vec<String> = (0..=shiori_api::MAX_EXPORT_FRAMES_PER_ITEM)
        .map(|_| "f00".to_string())
        .collect();
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.clone(),
            "spec": {
                "mode": "frames",
                "selection": {"scope": "frames", "frame_keys": too_many_frames}
            },
            "items": [{"asset_id": asset_id}]
        }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("spec.selection.frame_keys"));
    assert_eq!(error.details["reason"], json!("item_frame_limit_exceeded"));
    assert_eq!(
        error.details["max_frames"],
        json!(shiori_api::MAX_EXPORT_FRAMES_PER_ITEM)
    );
    let error = expect_api_error(data.call_value(
        "assets.export",
        json!({
            "target_dir": out1_text.clone(),
            "items": [{"asset_id": "018f4c2a-0000-7000-8000-000000000099"}]
        }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.details["item_index"], json!(0));

    // Trashed assets are rejected per item.
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash asset");
    let error = expect_api_error(data.assets_export(&params, None));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("asset_not_active"));
    assert_eq!(error.details["item_index"], json!(0));
    assert_eq!(error.details["asset_id"], json!(asset_id));

    // Audit and events for exported deliveries.
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.export.publish".to_string()),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(audit.events.len(), 4);
    assert!(
        audit
            .events
            .iter()
            .all(|event| event.result == AuditOutcome::Ok)
    );
    let export_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.export".to_string()),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert!(!export_audit.events.is_empty());
    let delivery_resource = format!("delivery:{}", submit.delivery_id);
    let export_audit_event = export_audit
        .events
        .iter()
        .find(|event| event.resource.as_deref() == Some(delivery_resource.as_str()))
        .expect("submit audit event");
    assert_eq!(
        PathBuf::from(export_audit_event.detail["target_path"].as_str().unwrap()),
        expected_default
    );
    assert!(export_audit_event.detail.get("root_id").is_none());
    assert!(
        export_audit_event
            .detail
            .get("target_relative_path")
            .is_none()
    );
    let publish_audit_event = audit
        .events
        .iter()
        .find(|event| event.detail["delivery_id"] == json!(submit.delivery_id))
        .expect("publish audit event");
    assert_eq!(
        PathBuf::from(publish_audit_event.detail["target_path"].as_str().unwrap()),
        expected_default
    );
    assert!(publish_audit_event.detail.get("root_id").is_none());
    assert!(
        publish_audit_event
            .detail
            .get("target_relative_path")
            .is_none()
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .unwrap()
        .events;
    let delivered_event = events
        .iter()
        .find(|event| {
            event.event_type == "export.delivered"
                && event.data["delivery_id"] == json!(submit.delivery_id)
        })
        .expect("export.delivered event");
    assert_eq!(
        delivered_event.data["manifest_sha256"],
        json!(result.manifest_sha256)
    );
    assert_eq!(delivered_event.data["actor"]["adapter"], json!("mcp"));
    assert_eq!(
        delivered_event.data["actor"]["principal_id"],
        json!("export-user")
    );
    assert!(delivered_event.data.get("token").is_none());
    assert_eq!(delivered_event.data["output_count"], json!(7));
    assert_eq!(
        PathBuf::from(delivered_event.data["target_path"].as_str().unwrap()),
        expected_default
    );
    assert!(delivered_event.data.get("root_id").is_none());
    assert!(delivered_event.data.get("target_relative_path").is_none());
    proc.stop();
}

fn prepare_sample_a(ws: &Workspace, admin: &mut ApiClient, out_name: &str) -> (String, PathBuf) {
    let import_root = add_import_root(admin, &ws.samples_root);
    let imported = import_samples(admin, &import_root, &[SampleCode::A]);
    let (asset_id, _version_id) = imported.get("A").unwrap().clone();
    let out_dir = ws.out_roots.join(out_name);
    fs::create_dir_all(&out_dir).unwrap();
    (asset_id, fs::canonicalize(&out_dir).unwrap())
}

fn delivery_status_db(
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

#[test]
fn export_crash_after_rename_recovers_delivery_and_detects_target_mismatch() {
    // Crash after atomic rename but before the delivery commit: restart
    // verifies the published target and records delivery.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_rename_before_delivery_commit",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "recover-rename");
    let submit = admin
        .assets_export(&export_params(&out_dir, Some("published"), &asset_id), None)
        .expect("submit");
    let mut proc = proc;
    assert!(
        proc.wait_exit(Duration::from_secs(10)).is_some(),
        "core should abort at export.after_rename_before_delivery_commit; log: {}",
        fs::read_to_string(&workspace.log).unwrap_or_default()
    );
    let target = out_dir.join("published");
    let manifest_bytes = fs::read(target.join("manifest.json")).expect("manifest published");
    let manifest_sha = sha256_hex(&manifest_bytes);
    let (status, saved_sha, saved_json) =
        delivery_status_db(&workspace.library, &submit.delivery_id);
    assert_eq!(status, "running");
    assert_eq!(saved_sha.as_deref(), Some(manifest_sha.as_str()));
    assert!(saved_json.is_some());

    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.expect("result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(!result.aborted);
    assert_eq!(PathBuf::from(&result.target_path), target);
    assert_eq!(result.manifest_sha256, manifest_sha);
    assert_eq!(result.manifest_size_bytes as usize, manifest_bytes.len());
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(PathBuf::from(&delivery.delivery.target_path), target);
    assert_eq!(
        delivery.delivery.manifest_sha256.as_deref(),
        Some(manifest_sha.as_str())
    );
    assert_eq!(delivery.manifest_json.unwrap().into_bytes(), manifest_bytes);
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    proc.stop();

    // Tampering with a published artifact before recovery yields target_mismatch.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_rename_before_delivery_commit",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "tamper-target");
    let submit = admin
        .assets_export(&export_params(&out_dir, Some("tampered"), &asset_id), None)
        .expect("submit");
    let mut proc = proc;
    assert!(
        proc.wait_exit(Duration::from_secs(10)).is_some(),
        "core should abort after rename"
    );
    let target = out_dir.join("tampered");
    let output_path = target.join("items/0000/frames/f00.png");
    let mut altered = fs::read(&output_path).unwrap();
    altered.push(0);
    fs::write(&output_path, &altered).unwrap();
    let manifest_before = fs::read(target.join("manifest.json")).unwrap();

    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.code, ErrorCode::JobFailed);
    assert_eq!(error.details["job_id"], json!(submit.job_id));
    assert_eq!(error.details["reason"], json!("target_mismatch"));
    let result = match job.result.expect("result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(result.aborted);
    assert_eq!(result.manifest_sha256, "");
    assert_eq!(result.manifest_size_bytes, 0);
    assert_eq!(result.items.len(), 1);
    assert!(result.items[0].ok);
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert!(delivery.delivery.manifest_schema.is_none());
    assert!(delivery.delivery.manifest_sha256.is_none());
    assert!(delivery.manifest_json.is_none());
    let delivery_error = delivery.delivery.error.expect("delivery error");
    assert_eq!(delivery_error.details["reason"], json!("target_mismatch"));
    assert_eq!(
        fs::read(&output_path).unwrap(),
        altered,
        "target must not be modified"
    );
    assert_eq!(
        fs::read(target.join("manifest.json")).unwrap(),
        manifest_before
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .unwrap()
        .events;
    let failed_event = events
        .iter()
        .find(|event| {
            event.event_type == "export.failed"
                && event.data["delivery_id"] == json!(submit.delivery_id)
        })
        .expect("export.failed event");
    assert_eq!(failed_event.data["reason"], json!("target_mismatch"));
    assert_eq!(
        PathBuf::from(failed_event.data["target_path"].as_str().unwrap()),
        target
    );
    assert!(failed_event.data.get("root_id").is_none());
    assert!(failed_event.data.get("target_relative_path").is_none());
    proc.stop();
}

#[test]
fn export_crash_before_rename_rebuilds_and_rechecks_permissions_target_and_version() {
    // 1. Staging crash with target absent rebuilds on restart.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "rebuild");
    let submit = admin
        .assets_export(&export_params(&out_dir, Some("rebuilt"), &asset_id), None)
        .expect("submit");
    let mut proc = proc;
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    let target = out_dir.join("rebuilt");
    assert!(!target.exists(), "target must not exist before rename");
    let staging = out_dir.join(format!(".shiori-export-{}.tmp", submit.delivery_id));
    assert!(
        staging.is_dir(),
        "staging directory should remain after crash"
    );
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert!(target.join("manifest.json").is_file());
    assert_eq!(PathBuf::from(&submit.target_path), target);
    assert!(!staging.exists());
    let derived = workspace
        .library
        .join("derived/jobs/export")
        .join(&submit.job_id);
    assert!(!derived.exists());
    proc.stop();

    // 2. Session revoked before publish fails the whole delivery.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "revoked");
    let session = issue_session(
        &mut admin,
        "revoked-export",
        CapabilityTier::FullContentWrite,
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, session.token.clone()).unwrap();
    let submit = data
        .assets_export(
            &export_params(&out_dir, Some("revoked-target"), &asset_id),
            None,
        )
        .expect("submit");
    let mut proc = proc;
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    drop(data);
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE sessions SET revoked_at = '2026-12-19T12:00:00Z' WHERE session_id = ?1",
            rusqlite::params![session.session.session_id],
        )
        .unwrap();
    }
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.code, ErrorCode::JobFailed);
    assert_eq!(error.details["reason"], json!("session_revoked"));
    assert!(!out_dir.join("revoked-target").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        PathBuf::from(&delivery.delivery.target_path),
        out_dir.join("revoked-target")
    );
    assert_eq!(
        delivery.delivery.error.unwrap().details["reason"],
        json!("session_revoked")
    );
    proc.stop();

    // 3. Current version change on a bind_current item fails before publish.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "version-change");
    let submit = admin
        .assets_export(
            &export_params(&out_dir, Some("stale-target"), &asset_id),
            None,
        )
        .expect("submit");
    let mut proc = proc;
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE assets SET current_version_id = ?1 WHERE asset_id = ?2",
            rusqlite::params![uuid::Uuid::new_v4().to_string(), asset_id],
        )
        .unwrap();
    }
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let result = match job.result.expect("result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(result.aborted);
    assert_eq!(result.manifest_sha256, "");
    assert_eq!(result.items.len(), 1);
    assert!(!result.items[0].ok);
    assert_eq!(result.items[0].output_count, 0);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleVersion
    );
    assert_eq!(job.error.unwrap().details["reason"], json!("item_failed"));
    assert!(!out_dir.join("stale-target").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    proc.stop();

    // 4. A replaced target parent fails with target_changed before publishing.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "changed-target");
    let submit = admin
        .assets_export(
            &export_params(&out_dir, Some("changed-target"), &asset_id),
            None,
        )
        .expect("submit");
    let mut proc = proc;
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    let moved = out_dir.with_extension("moved");
    fs::rename(&out_dir, &moved).unwrap();
    fs::write(&out_dir, b"not a directory").unwrap();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.details["reason"], json!("target_changed"));
    assert!(!moved.join("changed-target").exists());
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id,
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.delivery.error.unwrap().details["reason"],
        json!("target_changed")
    );
    proc.stop();

    // 5. A target that appears before publish fails target_exists untouched.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "500"),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "appeared");
    let submit = admin
        .assets_export(
            &export_params(&out_dir, Some("appeared-target"), &asset_id),
            None,
        )
        .expect("submit");
    let appeared = out_dir.join("appeared-target");
    fs::create_dir_all(&appeared).unwrap();
    fs::write(appeared.join("marker.txt"), b"keep").unwrap();
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.details["reason"], json!("target_exists"));
    assert_eq!(fs::read(appeared.join("marker.txt")).unwrap(), b"keep");
    assert!(!appeared.join("manifest.json").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id,
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.delivery.error.unwrap().details["reason"],
        json!("target_exists")
    );
    proc.stop();

    // 6. An expired session fails before publish.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "export.after_staging_before_rename",
            ),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "expired");
    let session = issue_session(
        &mut admin,
        "expired-export",
        CapabilityTier::FullContentWrite,
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, session.token.clone()).unwrap();
    let submit = data
        .assets_export(
            &export_params(&out_dir, Some("expired-target"), &asset_id),
            None,
        )
        .expect("submit");
    let mut proc = proc;
    assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
    drop(data);
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE sessions SET expires_epoch = 0, expires_at = '2000-01-01T00:00:00Z'
             WHERE session_id = ?1",
            rusqlite::params![session.session.session_id],
        )
        .unwrap();
    }
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    let error = job.error.expect("job error");
    assert_eq!(error.details["reason"], json!("session_expired"));
    assert!(!out_dir.join("expired-target").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id,
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.delivery.error.unwrap().details["reason"],
        json!("session_expired")
    );
    proc.stop();

    // 7. A target redirected into the library or runtime fails target_not_allowed.
    for (label, inside_library) in [("library", true), ("runtime", false)] {
        let workspace = make_workspace();
        let (proc, mut admin) = CoreProc::start_env(
            &workspace.library,
            &workspace.runtime,
            &workspace.log,
            &[
                ("SHIORI_ALLOW_TEST_FAULTS", "1"),
                (
                    "SHIORI_TEST_FAULT_POINTS",
                    "export.after_staging_before_rename",
                ),
            ],
        );
        let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, label);
        let submit = admin
            .assets_export(
                &export_params(&out_dir, Some("redirected-target"), &asset_id),
                None,
            )
            .expect("submit");
        let mut proc = proc;
        assert!(proc.wait_exit(Duration::from_secs(10)).is_some());
        let forbidden_target = if inside_library {
            workspace.library.as_path()
        } else {
            workspace.runtime.as_path()
        };
        let forbidden_target = fs::canonicalize(forbidden_target)
            .expect("canonicalize forbidden target root")
            .join("redirected-target");
        {
            let db = open_db(&workspace.library);
            db.execute(
                "UPDATE export_deliveries SET target_path = ?1, target_relative_path = ?1
                 WHERE delivery_id = ?2",
                rusqlite::params![forbidden_target.to_string_lossy(), submit.delivery_id],
            )
            .unwrap();
        }
        let (proc, mut admin) =
            CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
        let job = wait_job(&mut admin, &submit.job_id);
        assert_eq!(job.status, JobStatus::Failed, "{label}: {job:?}");
        let error = job.error.expect("job error");
        assert_eq!(
            error.details["reason"],
            json!("target_not_allowed"),
            "{label}"
        );
        assert!(!forbidden_target.exists(), "{label}");
        let delivery = admin
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: submit.delivery_id,
                include_manifest: None,
            })
            .unwrap();
        assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
        assert_eq!(
            PathBuf::from(&delivery.delivery.target_path),
            forbidden_target
        );
        assert_eq!(
            delivery.delivery.error.unwrap().details["reason"],
            json!("target_not_allowed"),
            "{label}"
        );
        proc.stop();
    }
}

fn prepare_pair_export(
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

fn pair_export_params(asset_a: &str, asset_c: &str, target_dir: &Path) -> ExportParams {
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

fn assert_aborted_pair_result(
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

#[test]
fn export_stage_verification_failures_record_item_errors_and_publish_nothing() {
    // 1. Candidate bytes replaced after per-item verification: item 0 fails
    // with a structured verification error while item 1 keeps its result.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "400"),
        ],
    );
    let (asset_a, asset_c, out_dir) = prepare_pair_export(&workspace, &mut admin, "tamper-stage");
    let submit = admin
        .assets_export(&pair_export_params(&asset_a, &asset_c, &out_dir), None)
        .expect("submit");
    let derived = workspace
        .library
        .join("derived/jobs/export")
        .join(&submit.job_id);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let derived_thread = derived.clone();
    let tamper = std::thread::spawn(move || {
        let marker = derived_thread.join("outputs/items/0001/frames/f01.png");
        let target = derived_thread.join("outputs/items/0000/frames/f00.png");
        let replacement = derived_thread.join("outputs/items/0000/frames/f01.png");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !stop_thread.load(Ordering::SeqCst) && Instant::now() < deadline {
            if marker.is_file() && target.is_file() {
                let bytes = fs::read(&replacement).expect("replacement frame");
                fs::write(&target, &bytes).expect("replace candidate");
                return 1usize;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        0usize
    });
    let job = wait_job(&mut admin, &submit.job_id);
    stop.store(true, Ordering::SeqCst);
    assert_eq!(tamper.join().unwrap(), 1, "candidate must be replaced");
    assert_eq!(job.attempts, 1);
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_aborted_pair_result(&job, &delivery.delivery, &asset_a, "sha256");
    assert!(!out_dir.join("delivery").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    assert!(!derived.exists());
    {
        let db = open_db(&workspace.library);
        let error_json: Option<String> = db
            .query_row(
                "SELECT error_json FROM export_delivery_items
                 WHERE delivery_id = ?1 AND item_index = 0",
                rusqlite::params![submit.delivery_id],
                |row| row.get(0),
            )
            .unwrap();
        let item_error: ApiError =
            serde_json::from_str(error_json.as_deref().expect("item error row")).unwrap();
        assert_eq!(
            item_error.details["reason"],
            json!("output_verification_failed")
        );
        assert_eq!(item_error.details["field"], json!("sha256"));
        assert_eq!(
            item_error.details["path"],
            json!("items/0000/frames/f00.png")
        );
    }
    proc.stop();

    // 2. Continuous candidate loss exhausts the 3 attempts; the final failure
    // must mark the affected item failed with a locatable verification error.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "400"),
        ],
    );
    let (asset_a, asset_c, out_dir) = prepare_pair_export(&workspace, &mut admin, "missing-stage");
    let submit = admin
        .assets_export(&pair_export_params(&asset_a, &asset_c, &out_dir), None)
        .expect("submit");
    let derived = workspace
        .library
        .join("derived/jobs/export")
        .join(&submit.job_id);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let derived_thread = derived.clone();
    let remover = std::thread::spawn(move || {
        let marker = derived_thread.join("outputs/items/0001/frames/f01.png");
        let target = derived_thread.join("outputs/items/0000/frames/f00.png");
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut removed = 0usize;
        while !stop_thread.load(Ordering::SeqCst) && Instant::now() < deadline {
            if marker.is_file() && target.is_file() {
                match fs::remove_file(&target) {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => panic!("remove candidate: {error}"),
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        removed
    });
    let job = wait_job(&mut admin, &submit.job_id);
    stop.store(true, Ordering::SeqCst);
    assert_eq!(remover.join().unwrap(), 3, "each attempt removes frame 0");
    assert_eq!(job.attempts, 3);
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_aborted_pair_result(&job, &delivery.delivery, &asset_a, "exists");
    assert!(!out_dir.join("delivery").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    assert!(!derived.exists());
    proc.stop();

    // 3. A transient candidate loss still recovers on retry and publishes all
    // verified outputs.
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "400"),
        ],
    );
    let (asset_a, asset_c, out_dir) =
        prepare_pair_export(&workspace, &mut admin, "transient-stage");
    let submit = admin
        .assets_export(&pair_export_params(&asset_a, &asset_c, &out_dir), None)
        .expect("submit");
    let derived = workspace
        .library
        .join("derived/jobs/export")
        .join(&submit.job_id);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let derived_thread = derived.clone();
    let once = std::thread::spawn(move || {
        let marker = derived_thread.join("outputs/items/0001/frames/f01.png");
        let target = derived_thread.join("outputs/items/0000/frames/f00.png");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !stop_thread.load(Ordering::SeqCst) && Instant::now() < deadline {
            if marker.is_file() && target.is_file() {
                match fs::remove_file(&target) {
                    Ok(()) => return 1usize,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => panic!("remove candidate: {error}"),
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        0usize
    });
    let job = wait_job(&mut admin, &submit.job_id);
    stop.store(true, Ordering::SeqCst);
    assert_eq!(once.join().unwrap(), 1, "first attempt loses frame 0");
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(job.attempts, 2);
    let result = match job.result.expect("job result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    assert!(!result.aborted);
    assert_eq!(result.success_count, 2);
    assert_eq!(result.failure_count, 0);
    assert!(
        result
            .items
            .iter()
            .all(|item| item.ok && item.output_count == 7)
    );
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(delivery.delivery.output_count, 14);
    let manifest: Value =
        serde_json::from_str(delivery.manifest_json.as_deref().expect("manifest json")).unwrap();
    let outputs: Vec<&Value> = manifest["items"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|item| item["outputs"].as_array().unwrap())
        .collect();
    assert_eq!(outputs.len(), 14);
    for output in outputs {
        let bytes = fs::read(
            out_dir
                .join("delivery")
                .join(output["path"].as_str().unwrap()),
        )
        .unwrap();
        assert_eq!(sha256_hex(&bytes), output["sha256"].as_str().unwrap());
    }
    assert!(!derived.exists());
    proc.stop();
}

fn prepare_quad_export(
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

#[test]
fn export_stage_verification_reports_every_invalid_item() {
    for (scenario, field) in [("different", "sha256"), ("missing", "exists")] {
        let workspace = make_workspace();
        let (proc, mut admin) = CoreProc::start_env(
            &workspace.library,
            &workspace.runtime,
            &workspace.log,
            &[
                ("SHIORI_ALLOW_TEST_FAULTS", "1"),
                ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "400"),
            ],
        );
        let (asset_ids, out_dir) =
            prepare_quad_export(&workspace, &mut admin, &format!("batch-{scenario}"));
        let params = ExportParams {
            target_dir: out_dir.to_string_lossy().into_owned(),
            relative_dir: Some("delivery".to_string()),
            spec: None,
            items: asset_ids
                .iter()
                .map(|asset_id| ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                })
                .collect(),
        };
        let submit = admin.assets_export(&params, None).expect("submit");
        let derived = workspace
            .library
            .join("derived/jobs/export")
            .join(&submit.job_id);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let derived_thread = derived.clone();
        let scenario_owned = scenario.to_string();
        let tamper = std::thread::spawn(move || {
            let marker = derived_thread.join("outputs/items/0003/frames/f01.png");
            let targets = [
                derived_thread.join("outputs/items/0003/frames/f00.png"),
                derived_thread.join("outputs/items/0000/frames/f00.png"),
            ];
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut attempts = 0usize;
            while !stop_thread.load(Ordering::SeqCst) && Instant::now() < deadline {
                if marker.is_file() && targets.iter().all(|path| path.is_file()) {
                    for target in &targets {
                        if scenario_owned == "missing" {
                            match fs::remove_file(target) {
                                Ok(()) => {}
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                                Err(error) => panic!("remove candidate: {error}"),
                            }
                        } else {
                            let replacement = target.parent().unwrap().join("f01.png");
                            let bytes = fs::read(&replacement).expect("replacement frame");
                            fs::write(target, &bytes).expect("replace candidate");
                        }
                    }
                    attempts += 1;
                    if scenario_owned == "different" {
                        return attempts;
                    }
                    // Wait for the next attempt to recreate the perturbed files.
                    while !stop_thread.load(Ordering::SeqCst)
                        && Instant::now() < deadline
                        && marker.is_file()
                        && targets.iter().all(|path| path.is_file())
                    {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            attempts
        });
        let job = wait_job(&mut admin, &submit.job_id);
        stop.store(true, Ordering::SeqCst);
        let injections = tamper.join().unwrap();
        assert_eq!(injections, if scenario == "missing" { 3 } else { 1 });
        assert_eq!(job.status, JobStatus::Failed, "{scenario}: {job:?}");
        assert_eq!(job.attempts, if scenario == "missing" { 3 } else { 1 });
        let job_error = job.error.expect("job error");
        assert_eq!(job_error.details["reason"], json!("item_failed"));
        let result = match job.result.expect("job result") {
            JobResult::ExportAssets(result) => result,
            other => panic!("unexpected job result {other:?}"),
        };
        assert!(result.aborted);
        assert_eq!(result.manifest_sha256, "");
        assert_eq!(result.success_count, 2);
        assert_eq!(result.failure_count, 2);
        let failed: Vec<u32> = result
            .items
            .iter()
            .filter(|item| !item.ok)
            .map(|item| item.index)
            .collect();
        assert_eq!(failed, vec![0, 3], "{scenario}");
        for failed_index in [0u32, 3u32] {
            let item = &result.items[failed_index as usize];
            assert_eq!(item.status, ExportItemStatus::Failed);
            assert_eq!(item.output_count, 0);
            assert_eq!(item.output_bytes, 0);
            let item_error = item.error.as_ref().expect("item error");
            assert_eq!(item_error.code, ErrorCode::InvalidRequest);
            assert_eq!(
                item_error.details["reason"],
                json!("output_verification_failed")
            );
            assert_eq!(item_error.details["item_index"], json!(failed_index));
            assert_eq!(
                item_error.details["asset_id"],
                json!(asset_ids[failed_index as usize])
            );
            assert_eq!(
                item_error.details["path"],
                json!(format!("items/{failed_index:04}/frames/f00.png"))
            );
            assert_eq!(item_error.details["field"], json!(field));
        }
        for normal_index in [1usize, 2usize] {
            let item = &result.items[normal_index];
            assert!(item.ok, "{scenario}");
            assert_eq!(item.output_count, 7);
            assert!(item.output_bytes > 0);
            assert!(item.error.is_none());
        }
        let delivery = admin
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: submit.delivery_id.clone(),
                include_manifest: None,
            })
            .unwrap();
        assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
        assert_eq!(delivery.delivery.output_count, 0);
        assert_eq!(delivery.delivery.total_bytes, 0);
        assert_eq!(
            delivery.delivery.error.expect("delivery error").details["reason"],
            json!("item_failed")
        );
        assert!(!out_dir.join("delivery").exists());
        assert!(
            !out_dir
                .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
                .exists()
        );
        assert!(!derived.exists());
        {
            let db = open_db(&workspace.library);
            for failed_index in [0i64, 3i64] {
                let status: String = db
                    .query_row(
                        "SELECT status FROM export_delivery_items
                         WHERE delivery_id = ?1 AND item_index = ?2",
                        rusqlite::params![submit.delivery_id, failed_index],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(status, "failed", "{scenario}");
            }
        }
        proc.stop();
    }
}

#[test]
fn export_processor_timeout_aborts_without_publishing() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_PROCESSOR_DELAY_MS", "600"),
            ("SHIORI_TEST_EXPORT_PROCESSOR_TIMEOUT_MS", "150"),
        ],
    );
    let (asset_id, out_dir) = prepare_sample_a(&workspace, &mut admin, "processor-timeout");
    let marker = out_dir.join("before.txt");
    fs::write(&marker, b"unchanged").unwrap();
    let submit = admin
        .assets_export(&export_params(&out_dir, Some("timed-out"), &asset_id), None)
        .expect("submit");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Failed, "{job:?}");
    assert_eq!(job.attempts, 1);
    let job_error = job.error.expect("job error");
    assert_eq!(job_error.code, ErrorCode::JobFailed);
    assert_eq!(job_error.details["reason"], json!("processor_timeout"));
    let result = match job.result.expect("job result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    assert!(result.aborted);
    assert_eq!(result.manifest_sha256, "");
    assert_eq!(result.success_count, 0);
    assert_eq!(result.failure_count, 1);
    let item = &result.items[0];
    assert!(!item.ok);
    assert_eq!(item.status, ExportItemStatus::Failed);
    assert_eq!(item.output_count, 0);
    assert_eq!(item.output_bytes, 0);
    let item_error = item.error.as_ref().expect("item error");
    assert_eq!(item_error.details["reason"], json!("processor_timeout"));
    assert_eq!(item_error.details["item_index"], json!(0));
    assert_eq!(item_error.details["asset_id"], json!(asset_id));
    assert_eq!(item_error.details["timeout_ms"], json!(150));
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(delivery.delivery.output_count, 0);
    assert_eq!(delivery.delivery.total_bytes, 0);
    assert_eq!(
        delivery.delivery.error.expect("delivery error").details["reason"],
        json!("processor_timeout")
    );
    assert_eq!(fs::read(&marker).unwrap(), b"unchanged");
    assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 1);
    assert!(!out_dir.join("timed-out").exists());
    assert!(
        !out_dir
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    assert!(
        !workspace
            .library
            .join("derived/jobs/export")
            .join(&submit.job_id)
            .exists()
    );
    proc.stop();
}

#[test]
fn export_processor_timeout_budget_persists_across_retries() {
    // Source-file export keeps processing light; the synthetic per-item step
    // makes the timeout boundary independent of runner filesystem speed.
    for (timeout_ms, expect_success) in [(1_000u64, true), (250u64, false)] {
        let timeout_text = timeout_ms.to_string();
        let workspace = make_workspace();
        let (proc, mut admin) = CoreProc::start_env(
            &workspace.library,
            &workspace.runtime,
            &workspace.log,
            &[
                ("SHIORI_ALLOW_TEST_FAULTS", "1"),
                ("SHIORI_TEST_EXPORT_PROCESSOR_STEP_MS", "100"),
                (
                    "SHIORI_TEST_EXPORT_PROCESSOR_TIMEOUT_MS",
                    timeout_text.as_str(),
                ),
                ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "200"),
            ],
        );
        let (asset_a, asset_c, out_dir) = prepare_pair_export(
            &workspace,
            &mut admin,
            &format!("retry-budget-{timeout_ms}"),
        );
        let marker = out_dir.join("before.txt");
        fs::write(&marker, b"original").unwrap();
        let mut params = pair_export_params(&asset_a, &asset_c, &out_dir);
        params.spec = Some(export_spec(ExportMode::SourceFiles, None));
        let submit = admin.assets_export(&params, None).expect("submit");
        let derived = workspace
            .library
            .join("derived/jobs/export")
            .join(&submit.job_id);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let derived_thread = derived.clone();
        let remover = std::thread::spawn(move || {
            let ready = derived_thread.join("outputs/items/0001/source/file-0000.png");
            let target = derived_thread.join("outputs/items/0000/source/file-0000.png");
            let deadline = Instant::now() + Duration::from_secs(15);
            while !stop_thread.load(Ordering::SeqCst) && Instant::now() < deadline {
                if ready.is_file() && target.is_file() {
                    match fs::remove_file(&target) {
                        Ok(()) => return 1usize,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => panic!("remove candidate: {error}"),
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            0usize
        });
        let job = wait_job(&mut admin, &submit.job_id);
        stop.store(true, Ordering::SeqCst);
        assert_eq!(remover.join().unwrap(), 1, "first attempt loses file 0");
        assert_eq!(job.attempts, 2, "timeout={timeout_ms}");
        let delivery = admin
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: submit.delivery_id.clone(),
                include_manifest: None,
            })
            .unwrap();
        if expect_success {
            assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
            let result = match job.result.expect("job result") {
                JobResult::ExportAssets(result) => result,
                other => panic!("unexpected job result {other:?}"),
            };
            assert!(!result.aborted);
            assert_eq!(result.success_count, 2);
            assert_eq!(result.failure_count, 0);
            assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
            assert_eq!(delivery.delivery.output_count, 2);
            assert!(out_dir.join("delivery/manifest.json").is_file());
            assert_eq!(fs::read(&marker).unwrap(), b"original");
        } else {
            assert_eq!(job.status, JobStatus::Failed, "{job:?}");
            assert_eq!(
                job.error.expect("job error").details["reason"],
                json!("processor_timeout")
            );
            let result = match job.result.expect("job result") {
                JobResult::ExportAssets(result) => result,
                other => panic!("unexpected job result {other:?}"),
            };
            assert!(result.aborted);
            assert_eq!(result.success_count, 0);
            assert_eq!(result.failure_count, 2);
            for item in &result.items {
                assert!(!item.ok, "{timeout_ms}");
                assert_eq!(
                    item.error.as_ref().expect("item error").details["reason"],
                    json!("processor_timeout")
                );
            }
            assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
            assert_eq!(delivery.delivery.output_count, 0);
            assert_eq!(
                delivery.delivery.error.expect("delivery error").details["reason"],
                json!("processor_timeout")
            );
            assert_eq!(fs::read(&marker).unwrap(), b"original");
            assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 1);
            assert!(!out_dir.join("delivery").exists());
            assert!(
                !out_dir
                    .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
                    .exists()
            );
            assert!(!derived.exists());
        }
        proc.stop();
    }
}

fn asset_count(library: &Path) -> i64 {
    let db = open_db(library);
    db.query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
        .unwrap()
}

fn wait_save_as_job(admin: &mut ApiClient, job_id: &str) -> SaveAsJobResult {
    let job = wait_job(admin, job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(job.kind, JobKind::SaveAs);
    match job.result.expect("job result") {
        JobResult::SaveAs(result) => result,
        other => panic!("unexpected job result {other:?}"),
    }
}

#[test]
fn save_as_scopes_metadata_derivation_blob_reuse_and_multifile() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let import_root = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root, &[SampleCode::A, SampleCode::D]);
    let (a_asset, a_version) = imported.get("A").unwrap().clone();
    let (d_asset, d_version) = imported.get("D").unwrap().clone();
    let before_count = asset_count(&workspace.library);

    // Scope all on a frame sequence preserves slots, sequences and derived_from.
    let params = SaveAsParams {
        asset_id: a_asset.clone(),
        version_id: None,
        selection: Some(SaveAsSelection {
            scope: Some(SelectionScope::All),
            sequence: None,
            frame_keys: None,
            timing: None,
            timed: None,
        }),
        placement: Some(Placement {
            path: "/saved/a".to_string(),
        }),
        metadata: Some(json!({
            "title": "另存标题",
            "tags": ["upward_burst", " 新标签 "],
            "applicable_scenes": ["受击反馈"]
        })),
        delivery_id: None,
        delivery_item_index: None,
    };
    let submit = admin
        .assets_save_as(&params, Some("save-as-key-1"))
        .expect("save_as submit");
    assert_eq!(submit.status, JobStatus::Queued);
    let result = wait_save_as_job(&mut admin, &submit.job_id);
    assert_eq!(result.source_asset_id, a_asset);
    assert_eq!(result.source_version_id, a_version);
    assert_eq!(result.asset_class, AssetClass::FrameSequence);
    assert_eq!(result.frame_count, 8);
    assert_eq!(result.file_count, 8);
    assert_eq!(result.created_blob_count, 8);
    assert!(result.total_bytes > 0);
    assert_eq!(asset_count(&workspace.library), before_count + 1);

    let original = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: a_asset.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(original.current_version_id, a_version);
    assert_eq!(original.metadata.fields.title.as_deref(), Some("向上爆发"));

    let saved = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: result.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(saved.placement.path, "/saved/a");
    assert_eq!(saved.metadata_revision, 1);
    assert_eq!(saved.metadata.fields.title.as_deref(), Some("另存标题"));
    assert_eq!(
        saved.metadata.fields.tags,
        vec!["向上爆发".to_string(), "新标签".to_string()]
    );
    assert_eq!(saved.metadata.fields.applicable_scenes, vec!["受击反馈"]);
    assert_eq!(
        saved.metadata.fields.relations,
        vec![RelationRef {
            kind: RelationKind::DerivedFrom,
            asset_id: a_asset.clone(),
        }]
    );
    let relations_source = saved.metadata.field_sources.get("relations").unwrap();
    assert_eq!(relations_source.kind, FieldSourceKind::Admin);
    assert_eq!(relations_source.review_status, Some(ReviewStatus::Accepted));
    assert_eq!(
        relations_source.based_on_version_id.as_deref(),
        Some(result.version_id.as_str())
    );
    assert_eq!(saved.metadata.history.len(), 1);
    let changes = &saved.metadata.history[0].changes;
    let changed_fields: Vec<&str> = changes.iter().map(|change| change.field.as_str()).collect();
    assert_eq!(changed_fields, vec!["title", "applicable_scenes", "tags"]);
    assert_eq!(changes[2].after, json!(["向上爆发", "新标签"]));
    let derivation = saved.derivation.expect("derivation");
    assert_eq!(derivation.source_asset_id, a_asset);
    assert_eq!(derivation.source_version_id, a_version);
    assert_eq!(derivation.selection, json!({"scope": "all"}));
    assert_eq!(derivation.processor.id, "shiori-save-as");
    assert_eq!(derivation.processor.version, "1");
    assert_eq!(derivation.params, json!({"format": "png"}));
    assert!(derivation.source_delivery_id.is_none());
    let version = &saved.version;
    assert_eq!(version.version_number, 1);
    assert_eq!(version.origin, VersionOrigin::Import);
    assert_eq!(version.asset_id, result.asset_id);
    assert_eq!(version.version_id, result.version_id);
    assert_eq!(version.frame_map.mode, FrameStructureMode::Files);
    let frames = &version.frame_map.frames;
    assert_eq!(frames.len(), 8);
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(frame.key, format!("f{index:02}"));
        assert_eq!(frame.index, index as u32);
        assert_eq!(
            frame.rect,
            Rect {
                x: 0,
                y: 0,
                width: 64,
                height: 64
            }
        );
        assert_eq!(frame.empty, index == 7);
        if index == 0 {
            assert_eq!(frame.source_file, FileRole::Primary);
            assert_eq!(frame.source_file_ordinal, 0);
        } else {
            assert_eq!(frame.source_file, FileRole::Attachment);
            assert_eq!(frame.source_file_ordinal, (index - 1) as u32);
        }
    }
    assert_eq!(version.file_refs.len(), 8);
    for (index, file_ref) in version.file_refs.iter().enumerate() {
        assert_eq!(file_ref.name, format!("frame-{index:04}.png"));
        assert_eq!(file_ref.mime, "image/png");
        assert!(file_ref.size_bytes > 0);
        assert!(file_ref.technical_facts.is_some());
        if index == 0 {
            assert_eq!(file_ref.role, FileRole::Primary);
        } else {
            assert_eq!(file_ref.role, FileRole::Attachment);
            assert_eq!(file_ref.ordinal, (index - 1) as u32);
        }
    }
    assert_eq!(version.technical_facts.source_width, 64);
    assert_eq!(version.technical_facts.source_height, 64);
    assert_eq!(version.sequences.len(), 1);
    assert_eq!(version.sequences[0].name, "default");
    assert_eq!(
        version.sequences[0].frames,
        vec!["f00", "f01", "f02", "f03", "f04", "f05", "f06"]
    );
    assert_eq!(version.sequences[0].fps, Some(12.0));
    assert!(!version.sequences[0].loop_play);
    assert_eq!(version.default_sequence.as_deref(), Some("default"));
    assert_eq!(version.frame_structure_summary.slot_count, 8);
    assert_eq!(version.frame_structure_summary.empty_slot_count, 1);

    // The empty slot PNG is fully transparent with the §9.3 pixel digest.
    let empty_ref = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Attachment && file_ref.ordinal == 6)
        .unwrap();
    let blob_bytes = fs::read(
        workspace
            .library
            .join("blobs")
            .join(&empty_ref.blob_sha256[..2])
            .join(&empty_ref.blob_sha256[2..4])
            .join(&empty_ref.blob_sha256),
    )
    .unwrap();
    let empty_decoded = decode_png_bytes(&blob_bytes).unwrap();
    assert!(empty_decoded.rgba.iter().all(|byte| *byte == 0));
    assert_eq!(sha256_hex(&empty_decoded.rgba), SAMPLE_PIXEL_HASHES[7]);

    // Created event carries source metadata; no version_created event for the child.
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .unwrap()
        .events;
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "asset.created"
                && event.data["asset_id"] == json!(result.asset_id)
                && event.data["version_id"] == json!(result.version_id)
                && event.data["asset_class"] == json!("frame_sequence")
                && event.data["source_asset_id"] == json!(a_asset)
                && event.data["source_version_id"] == json!(a_version))
    );
    assert!(
        !events
            .iter()
            .any(|event| event.event_type == "asset.version_created"
                && event.data["asset_id"] == json!(result.asset_id))
    );
    let commit_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.save_as.commit".to_string()),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(commit_audit.events.len(), 1);
    let submit_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.save_as".to_string()),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(submit_audit.events.len(), 1);

    // Idempotent replay returns the same job_id even after terminal state.
    let replayed = admin
        .assets_save_as(&params, Some("save-as-key-1"))
        .expect("replay save_as");
    assert_eq!(replayed.job_id, submit.job_id);
    let mut other = params.clone();
    other.placement = Some(Placement {
        path: "/saved/other".to_string(),
    });
    let error = expect_api_error(admin.assets_save_as(&other, Some("save-as-key-1")));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );

    // Reusing identical frame bytes reuses blobs.
    let reuse = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: a_asset.clone(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::All),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: None,
                }),
                placement: Some(Placement {
                    path: "/saved/b".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as reuse");
    let reuse_result = wait_save_as_job(&mut admin, &reuse.job_id);
    assert_eq!(reuse_result.created_blob_count, 0);
    assert_eq!(reuse_result.total_bytes, result.total_bytes);
    assert_eq!(asset_count(&workspace.library), before_count + 2);

    // Scope sequence preserves the selected sequence and inherited timing.
    let seq_submit = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: a_asset.clone(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Sequence),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: None,
                }),
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as sequence");
    let seq_result = wait_save_as_job(&mut admin, &seq_submit.job_id);
    assert_eq!(seq_result.frame_count, 7);
    assert_eq!(seq_result.file_count, 7);
    let seq_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seq_result.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(seq_asset.version.frame_map.frames.len(), 7);
    assert_eq!(
        seq_asset.version.sequences[0].frames,
        vec!["f00", "f01", "f02", "f03", "f04", "f05", "f06"]
    );
    let seq_derivation = seq_asset.derivation.expect("derivation");
    assert_eq!(seq_derivation.selection["scope"], json!("sequence"));
    assert_eq!(seq_derivation.selection["sequence"], json!("default"));
    assert_eq!(
        seq_derivation.selection["timing"]["fps"].as_f64(),
        Some(12.0)
    );
    assert_eq!(seq_derivation.selection["timing"]["loop"], json!(false));

    // Scope frames with explicit timing and pivot.
    let frames_submit = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: a_asset.clone(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Frames),
                    sequence: None,
                    frame_keys: Some(vec!["f02".to_string(), "f00".to_string()]),
                    timing: Some(SaveAsTiming {
                        fps: Some(24.0),
                        frame_durations_ms: None,
                        loop_play: true,
                        pivot: Some(Point { x: 10, y: 20 }),
                    }),
                    timed: None,
                }),
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as frames");
    let frames_result = wait_save_as_job(&mut admin, &frames_submit.job_id);
    assert_eq!(frames_result.frame_count, 2);
    assert_eq!(frames_result.file_count, 2);
    let frames_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: frames_result.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(frames_asset.version.frame_map.frames[0].key, "f02");
    assert_eq!(frames_asset.version.frame_map.frames[1].key, "f00");
    assert_eq!(frames_asset.version.sequences.len(), 1);
    assert_eq!(frames_asset.version.sequences[0].name, "default");
    assert_eq!(frames_asset.version.sequences[0].frames, vec!["f02", "f00"]);
    assert_eq!(frames_asset.version.sequences[0].fps, Some(24.0));
    assert!(frames_asset.version.sequences[0].loop_play);
    assert_eq!(
        frames_asset.version.sequences[0].pivot,
        Some(Point { x: 10, y: 20 })
    );
    assert_eq!(
        frames_asset.version.default_sequence.as_deref(),
        Some("default")
    );
    let frames_derivation = frames_asset.derivation.expect("derivation");
    assert_eq!(
        frames_derivation.selection["frame_keys"],
        json!(["f02", "f00"])
    );
    assert_eq!(
        frames_derivation.selection["timing"]["fps"].as_f64(),
        Some(24.0)
    );
    assert_eq!(frames_derivation.selection["timing"]["loop"], json!(true));
    assert_eq!(
        frames_derivation.selection["timing"]["pivot"],
        json!({"x": 10, "y": 20})
    );

    // Scope frames without timing inherits the source default sequence fps.
    let inherited = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: a_asset.clone(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Frames),
                    sequence: None,
                    frame_keys: Some(vec!["f01".to_string()]),
                    timing: None,
                    timed: None,
                }),
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as inherit timing");
    let inherited_result = wait_save_as_job(&mut admin, &inherited.job_id);
    let inherited_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: inherited_result.asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(inherited_asset.version.sequences[0].fps, Some(12.0));
    assert!(!inherited_asset.version.sequences[0].loop_play);

    // Scope all on a static image stays a static single-frame asset.
    let static_submit = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: d_asset.clone(),
                version_id: Some(d_version.clone()),
                selection: None,
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as static");
    let static_result = wait_save_as_job(&mut admin, &static_submit.job_id);
    assert_eq!(static_result.asset_class, AssetClass::StaticImage);
    assert_eq!(static_result.frame_count, 1);
    assert_eq!(static_result.file_count, 1);
    let static_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: static_result.asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(
        static_asset.version.frame_map.mode,
        FrameStructureMode::Single
    );
    assert_eq!(static_asset.version.frame_map.frames.len(), 1);
    assert_eq!(static_asset.version.frame_map.frames[0].key, "f00");
    assert_eq!(
        static_asset.version.frame_map.frames[0].rect,
        Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 64
        }
    );
    assert_eq!(static_asset.version.file_refs.len(), 1);
    assert_eq!(static_asset.version.file_refs[0].name, "frame-0000.png");
    assert_eq!(static_asset.version.file_refs[0].role, FileRole::Primary);
    assert!(static_asset.version.sequences.is_empty());
    assert_eq!(static_asset.version.default_sequence, None);
    assert_eq!(
        static_asset.derivation.unwrap().selection,
        json!({"scope": "all"})
    );

    // Multi-file source version preserves per-frame source files as new PNGs.
    let (multi_asset, _multi_version) = import_custom(
        &mut admin,
        &import_root,
        ImportManifestItem {
            source: "a/upward_burst.png".to_string(),
            files: Some(vec![FileSpec {
                role: FileRole::Attachment,
                source: "d/upward_burst.png".to_string(),
                name: Some("overlay.png".to_string()),
            }]),
            metadata: Some(samples::sample_metadata(SampleCode::A)),
            placement: None,
            frame_structure: Some(FrameStructureSpec {
                mode: FrameStructureMode::Files,
                grid: None,
                empty_keys: None,
                frames: Some(vec![
                    FrameSpec {
                        key: "p0".to_string(),
                        source_file: Some(FileRole::Primary),
                        source_file_ordinal: Some(0),
                        rect: Some(Rect {
                            x: 0,
                            y: 0,
                            width: 64,
                            height: 64,
                        }),
                        rotated: None,
                        trim: None,
                        source_size: None,
                        pivot: None,
                        empty: None,
                    },
                    FrameSpec {
                        key: "overlay".to_string(),
                        source_file: Some(FileRole::Attachment),
                        source_file_ordinal: Some(0),
                        rect: Some(Rect {
                            x: 0,
                            y: 0,
                            width: 64,
                            height: 64,
                        }),
                        rotated: None,
                        trim: None,
                        source_size: None,
                        pivot: None,
                        empty: None,
                    },
                ]),
                sequences: Some(vec![SequenceSpec {
                    name: "default".to_string(),
                    frames: vec!["p0".to_string(), "overlay".to_string()],
                    fps: Some(12.0),
                    frame_durations_ms: None,
                    loop_play: false,
                    pivot: None,
                }]),
            }),
        },
    );
    let multi_submit = admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: multi_asset.clone(),
                version_id: None,
                selection: None,
                placement: None,
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            None,
        )
        .expect("save_as multifile");
    let multi_result = wait_save_as_job(&mut admin, &multi_submit.job_id);
    assert_eq!(multi_result.frame_count, 2);
    assert_eq!(multi_result.file_count, 2);
    let multi_saved = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: multi_result.asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(
        multi_saved
            .version
            .frame_map
            .frames
            .iter()
            .map(|frame| frame.key.clone())
            .collect::<Vec<_>>(),
        vec!["p0", "overlay"]
    );
    assert_eq!(
        multi_saved.version.sequences[0].frames,
        vec!["p0", "overlay"]
    );
    assert_eq!(multi_saved.version.file_refs.len(), 2);
    retain_files(&multi_saved.version.file_refs, &workspace.library);
    let _ = a_version;
    proc.stop();
}

fn retain_files(file_refs: &[FileRefView], library: &Path) {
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

#[test]
fn save_as_validation_errors_and_delivery_source() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let import_root = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root, &[SampleCode::A, SampleCode::D]);
    let (a_asset, a_version) = imported.get("A").unwrap().clone();
    let (d_asset, _) = imported.get("D").unwrap().clone();
    let before_count = asset_count(&workspace.library);

    let base = SaveAsParams {
        asset_id: a_asset.clone(),
        version_id: None,
        selection: None,
        placement: None,
        metadata: None,
        delivery_id: None,
        delivery_item_index: None,
    };
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            metadata: Some(json!({"relations": []})),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("relations"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            metadata: Some(json!({"collections": []})),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("collections"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            metadata: Some(json!({"bogus": 1})),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("bogus"));
    assert_eq!(error.details["reason"], json!("field_not_writable"));

    for (selection, field, reason) in [
        (
            SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec![]),
                timing: None,
                timed: None,
            },
            "selection.frame_keys",
            "empty_frame_keys",
        ),
        (
            SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec!["f00".to_string(), "f00".to_string()]),
                timing: None,
                timed: None,
            },
            "selection.frame_keys",
            "duplicate_frame_key",
        ),
        (
            SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec!["missing".to_string()]),
                timing: None,
                timed: None,
            },
            "selection.frame_keys",
            "unknown_frame_key",
        ),
        (
            SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec!["f00".to_string()]),
                timing: Some(SaveAsTiming {
                    fps: None,
                    frame_durations_ms: Some(vec![10, 10]),
                    loop_play: false,
                    pivot: None,
                }),
                timed: None,
            },
            "selection.timing",
            "frame_durations_length_mismatch",
        ),
    ] {
        let error = expect_api_error(admin.assets_save_as(
            &SaveAsParams {
                selection: Some(selection),
                ..base.clone()
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!(field));
        assert_eq!(error.details["reason"], json!(reason));
    }
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            asset_id: d_asset.clone(),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Frames),
                sequence: None,
                frame_keys: Some(vec!["f00".to_string()]),
                timing: None,
                timed: None,
            }),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("selection.timing"));
    assert_eq!(error.details["reason"], json!("timing_required"));
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            asset_id: d_asset.clone(),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Sequence),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: None,
            }),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("selection.scope"));
    assert_eq!(error.details["reason"], json!("sequence_not_available"));
    let error = expect_api_error(admin.call_value(
        "assets.save_as",
        json!({
            "asset_id": a_asset,
            "selection": {
                "scope": "frames",
                "frame_keys": ["f00"],
                "timing": {"fps": 12, "frame_durations_ms": [10], "loop": false}
            }
        }),
        None,
    ));
    assert_eq!(error.details["reason"], json!("timing_conflict"));

    // Placement conflicts are rejected at submit.
    let occupied = Placement {
        path: "/occupied".to_string(),
    };
    admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: d_asset.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: occupied.clone(),
                }],
            },
            None,
        )
        .unwrap();
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            placement: Some(occupied),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("placement_conflict"));
    assert_eq!(error.details["current_asset_id"], json!(d_asset));
    assert_eq!(asset_count(&workspace.library), before_count);

    // Trashed source assets are rejected.
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: a_asset.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    let error = expect_api_error(admin.assets_save_as(&base, None));
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["reason"], json!("asset_not_active"));
    admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: a_asset.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();

    // A delivered export item can be recorded as the save-as source.
    let out_dir = workspace.out_roots.join("save-source");
    fs::create_dir_all(&out_dir).unwrap();
    let out_dir = fs::canonicalize(&out_dir).unwrap();
    let export_submit = admin
        .assets_export(&export_params(&out_dir, Some("delivery"), &a_asset), None)
        .unwrap();
    let export_job = wait_job(&mut admin, &export_submit.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    for (delivery_id, item_index) in [
        (Some(export_submit.delivery_id.clone()), None),
        (None, Some(0u32)),
    ] {
        let error = expect_api_error(admin.assets_save_as(
            &SaveAsParams {
                delivery_id,
                delivery_item_index: item_index,
                ..base.clone()
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["reason"], json!("missing_field"));
    }
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            asset_id: d_asset.clone(),
            delivery_id: Some(export_submit.delivery_id.clone()),
            delivery_item_index: Some(0),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["field"], json!("delivery_item_index"));
    assert_eq!(error.details["reason"], json!("delivery_item_mismatch"));
    let error = expect_api_error(admin.assets_save_as(
        &SaveAsParams {
            delivery_id: Some(export_submit.delivery_id.clone()),
            delivery_item_index: Some(1),
            ..base.clone()
        },
        None,
    ));
    assert_eq!(error.details["reason"], json!("out_of_range"));
    let with_delivery = admin
        .assets_save_as(
            &SaveAsParams {
                version_id: Some(a_version.clone()),
                delivery_id: Some(export_submit.delivery_id.clone()),
                delivery_item_index: Some(0),
                ..base.clone()
            },
            None,
        )
        .expect("save_as with delivery");
    let with_delivery_result = wait_save_as_job(&mut admin, &with_delivery.job_id);
    let saved = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: with_delivery_result.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    let derivation = saved.derivation.unwrap();
    assert_eq!(
        derivation.source_delivery_id.as_deref(),
        Some(export_submit.delivery_id.as_str())
    );
    assert_eq!(derivation.source_delivery_item_index, Some(0));
    let db = open_db(&workspace.library);
    let (selection_json, params_json, source_delivery_id): (String, String, Option<String>) = db
        .query_row(
            "SELECT selection_json, params_json, source_delivery_id
             FROM asset_derivations WHERE child_asset_id = ?1",
            rusqlite::params![with_delivery_result.asset_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        selection_json,
        "{\"scope\":\"sequence\",\"sequence\":\"default\",\"timing\":{\"fps\":12,\"loop\":false}}"
    );
    assert_eq!(params_json, "{\"format\":\"png\"}");
    assert_eq!(
        source_delivery_id.as_deref(),
        Some(export_submit.delivery_id.as_str())
    );
    let _ = import_root;
    proc.stop();
}

#[test]
fn deliveries_visibility_pagination_and_gc_staging_cleanup() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let import_root = add_import_root(&mut admin, &workspace.samples_root);
    let imported = import_samples(&mut admin, &import_root, &[SampleCode::A]);
    let (asset_id, _) = imported.get("A").unwrap().clone();
    let out1 = workspace.out_roots.join("vis-out1");
    fs::create_dir_all(&out1).unwrap();
    let out1 = fs::canonicalize(&out1).unwrap();
    let out1_text = out1.to_string_lossy().into_owned();
    let admin_target = out1.join("admin-delivery").to_string_lossy().into_owned();
    let session_target = out1.join("session-delivery").to_string_lossy().into_owned();
    let session1 = issue_session(&mut admin, "vis-session1", CapabilityTier::FullContentWrite);
    let session2 = issue_session(&mut admin, "vis-session2", CapabilityTier::ReadOnly);
    let mut data1 = ApiClient::connect_data(&workspace.runtime, session1.token.clone()).unwrap();
    let mut data2 = ApiClient::connect_data(&workspace.runtime, session2.token.clone()).unwrap();

    let admin_submit = admin
        .assets_export(
            &export_params(&out1, Some("admin-delivery"), &asset_id),
            None,
        )
        .unwrap();
    assert_eq!(admin_submit.target_path, admin_target);
    let admin_job = wait_job(&mut admin, &admin_submit.job_id);
    assert_eq!(admin_job.status, JobStatus::Succeeded, "{admin_job:?}");
    let session_submit = data1
        .assets_export(
            &ExportParams {
                target_dir: out1_text.clone(),
                relative_dir: Some("session-delivery".to_string()),
                spec: Some(export_spec(ExportMode::SourceFiles, None)),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                }],
            },
            None,
        )
        .unwrap();
    assert_eq!(session_submit.target_path, session_target);
    let session_job = wait_job(&mut admin, &session_submit.job_id);
    assert_eq!(session_job.status, JobStatus::Succeeded, "{session_job:?}");

    let admin_list = admin
        .deliveries_list(&DeliveriesListParams::default())
        .unwrap();
    assert_eq!(admin_list.deliveries.len(), 2);
    assert!(
        admin_list
            .deliveries
            .iter()
            .any(|delivery| delivery.target_path == admin_target)
    );
    assert!(
        admin_list
            .deliveries
            .iter()
            .any(|delivery| delivery.target_path == session_target)
    );
    let list1 = data1
        .deliveries_list(&DeliveriesListParams::default())
        .unwrap();
    assert_eq!(list1.deliveries.len(), 2);
    let list2 = data2
        .deliveries_list(&DeliveriesListParams::default())
        .unwrap();
    assert_eq!(list2.deliveries.len(), 1);
    assert_eq!(list2.deliveries[0].delivery_id, admin_submit.delivery_id);
    let error = expect_api_error(data2.deliveries_get(&DeliveriesGetParams {
        delivery_id: session_submit.delivery_id.clone(),
        include_manifest: None,
    }));
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.details.is_empty());
    let visible = data2
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: admin_submit.delivery_id.clone(),
            include_manifest: None,
        })
        .unwrap();
    assert_eq!(visible.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(visible.delivery.target_path, admin_target);
    assert!(visible.manifest_json.is_none());
    let with_manifest = data1
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: admin_submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .unwrap();
    assert!(with_manifest.manifest_json.is_some());
    assert_eq!(
        with_manifest.delivery.manifest_sha256,
        Some(sha256_hex(
            with_manifest.manifest_json.as_ref().unwrap().as_bytes()
        ))
    );

    // Filters and cursor pagination.
    let delivered = admin
        .deliveries_list(&DeliveriesListParams {
            status: Some(DeliveryStatus::Delivered),
            ..DeliveriesListParams::default()
        })
        .unwrap();
    assert_eq!(delivered.deliveries.len(), 2);
    let failed = admin
        .deliveries_list(&DeliveriesListParams {
            status: Some(DeliveryStatus::Failed),
            ..DeliveriesListParams::default()
        })
        .unwrap();
    assert!(failed.deliveries.is_empty());
    let page1 = admin
        .deliveries_list(&DeliveriesListParams {
            limit: Some(1),
            ..DeliveriesListParams::default()
        })
        .unwrap();
    assert_eq!(page1.deliveries.len(), 1);
    assert!(page1.has_more);
    let cursor = page1.next_cursor.clone().expect("cursor");
    let page2 = admin
        .deliveries_list(&DeliveriesListParams {
            limit: Some(1),
            cursor: Some(cursor.clone()),
            ..DeliveriesListParams::default()
        })
        .unwrap();
    assert_eq!(page2.deliveries.len(), 1);
    assert!(!page2.has_more);
    assert_ne!(
        page1.deliveries[0].delivery_id,
        page2.deliveries[0].delivery_id
    );
    let error = expect_api_error(admin.deliveries_list(&DeliveriesListParams {
        limit: Some(1),
        status: Some(DeliveryStatus::Failed),
        cursor: Some(cursor.clone()),
    }));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("invalid_cursor"));
    let error = expect_api_error(admin.deliveries_list(&DeliveriesListParams {
        cursor: Some("not-a-cursor".to_string()),
        ..DeliveriesListParams::default()
    }));
    assert_eq!(error.details["reason"], json!("invalid_cursor"));
    let error = expect_api_error(admin.deliveries_list(&DeliveriesListParams {
        limit: Some(0),
        ..DeliveriesListParams::default()
    }));
    assert_eq!(error.details["reason"], json!("out_of_range"));
    let error = expect_api_error(admin.deliveries_get(&DeliveriesGetParams {
        delivery_id: uuid::Uuid::new_v4().to_string(),
        include_manifest: None,
    }));
    assert_eq!(error.code, ErrorCode::NotFound);

    // GC removes terminal delivery staging directories and terminal job
    // derived directories while preserving active delivery staging.
    let terminal_staging = out1.join(format!(".shiori-export-{}.tmp", session_submit.delivery_id));
    fs::create_dir_all(&terminal_staging).unwrap();
    let active_id = uuid::Uuid::new_v4().to_string();
    let active_staging = out1.join(format!(".shiori-export-{active_id}.tmp"));
    fs::create_dir_all(&active_staging).unwrap();
    let active_target = out1.join("active-target").to_string_lossy().into_owned();
    {
        let db = open_db(&workspace.library);
        db.execute(
            "INSERT INTO export_deliveries(
                delivery_id, job_id, owner_kind, owner_session_id, library_visible,
                root_id, target_relative_path, target_path, status,
                manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                processor_id, processor_version, item_count, output_count, total_bytes,
                created_at, started_at, delivered_at, failed_at, error_json
             ) VALUES (?1, ?2, 'admin', NULL, 1, '', ?3, ?3, 'running',
                       NULL, NULL, NULL, NULL, 'shiori-export-frames', '1', 1, 0, 0,
                       '2026-12-19T12:00:00Z', '2026-12-19T12:00:01Z', NULL, NULL, NULL)",
            rusqlite::params![active_id, uuid::Uuid::new_v4().to_string(), active_target,],
        )
        .unwrap();
    }
    let terminal_job_dir = workspace
        .library
        .join("derived/jobs/export")
        .join(&session_submit.job_id);
    fs::create_dir_all(&terminal_job_dir).unwrap();
    let gc = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .unwrap();
    assert_eq!(gc.removed_export_staging, Some(1), "gc result: {gc:?}");
    assert!(!terminal_staging.exists());
    assert!(active_staging.exists(), "active staging must be protected");
    assert!(!terminal_job_dir.exists());
    proc.stop();
}
