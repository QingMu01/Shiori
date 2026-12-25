use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, ApiClient, FrameStructureMode, FrameStructureSpec, GetJobParams,
    ImportCommitParams, ImportManifest, ImportManifestItem, ImportPlanParams, JobStatus,
    MetadataFields, SearchParams,
};

const TINY_PNG_HEX: &str = "89504e470d0a1a0a0000000d4948445200000004000000040806000000a9f19e7e0000001249444154789c63389162f41f1933902e0000029725d16361c04b0000000049454e44ae426082";

fn shiori_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori"))
}

fn core_bin() -> PathBuf {
    let shiori = shiori_bin();
    let parent = shiori.parent().expect("shiori binary parent");
    let candidate = parent.join(if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    });
    assert!(
        candidate.is_file(),
        "shiori-core not found at {}",
        candidate.display()
    );
    candidate
}

fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    run_shiori_with_env(runtime, args, &[])
}

fn run_shiori_with_env(runtime: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run shiori")
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON output ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn run_json(runtime: &Path, args: &[&str]) -> Value {
    parse_json(&run_shiori(runtime, args))
}

fn start_core(tmp: &Path) -> (PathBuf, PathBuf) {
    start_core_with_env(tmp, &[])
}

fn start_core_with_env(tmp: &Path, envs: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let library = tmp.join("library");
    let runtime = tmp.join("runtime");
    let library_str = library.to_string_lossy().into_owned();
    let output = run_shiori_with_env(
        &runtime,
        &["core", "start", "--library", &library_str, "--json"],
        envs,
    );
    let started = parse_json(&output);
    assert_eq!(started["started"], json!(true));
    (library, runtime)
}

struct SlowStub {
    endpoint: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl SlowStub {
    fn start(delay_ms: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking stub");
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        std::thread::spawn(move || {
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
                                                raw.windows(4).position(|w| w == b"\r\n\r\n")
                                        {
                                            let end = pos + 4;
                                            header_end = Some(end);
                                            let head_string = String::from_utf8_lossy(&raw[..pos]);
                                            for line in head_string.lines() {
                                                if let Some((name, value)) = line.split_once(':')
                                                    && name
                                                        .trim()
                                                        .eq_ignore_ascii_case("content-length")
                                                {
                                                    content_length =
                                                        value.trim().parse().unwrap_or(0);
                                                }
                                            }
                                        }
                                        if header_end
                                            .is_some_and(|end| raw.len() >= end + content_length)
                                        {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            std::thread::sleep(Duration::from_millis(delay_ms));
                            let bytes = serde_json::to_vec(&json!({
                                "summary": "slow summary",
                                "tags": [],
                                "confidence": 0.9
                            }))
                            .unwrap_or_default();
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&bytes);
                            let _ = stream.flush();
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        Self {
            endpoint: format!("http://{addr}/"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for SlowStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn decode_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
        .collect()
}

fn seed_asset(runtime: &Path, tmp: &Path) -> String {
    let samples = tmp.join("samples");
    fs::create_dir_all(&samples).expect("samples dir");
    fs::write(samples.join("tiny.png"), decode_hex(TINY_PNG_HEX)).expect("write png");
    let mut admin = ApiClient::connect_admin(runtime).expect("connect admin");
    let root = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples.to_string_lossy().into_owned(),
                label: Some("cli-ops".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root;
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root.root_id),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![ImportManifestItem {
                        source: "tiny.png".to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some("CLI 运维素材".to_string()),
                            tags: vec!["cli-ops".to_string()],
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
                    }],
                },
                preview_options: None,
            },
            None,
        )
        .expect("plan import");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit import");
    let deadline = Instant::now() + Duration::from_secs(10);
    let job = loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: commit.job_id.clone(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
            break job;
        }
        assert!(Instant::now() < deadline, "import job timeout");
        std::thread::sleep(Duration::from_millis(25));
    };
    match job.result.expect("job result") {
        shiori_api::JobResult::ImportCommit(result) => {
            result.items[0].asset_id.clone().expect("asset id")
        }
        other => panic!("unexpected job result {other:?}"),
    }
}

fn wait_search_index_ready(runtime: &Path, asset_id: &str) {
    let mut admin = ApiClient::connect_admin(runtime).expect("connect admin");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("search index wait");
        if result.retrieval.coverage.lexical_indexed >= 1
            && result.items.iter().any(|item| item.asset_id == asset_id)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "search index did not become ready"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn cli_backup_create_verify_restore_ops() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime) = start_core(tmp.path());
    let _asset_id = seed_asset(&runtime, tmp.path());

    let backup_dir = tmp.path().join("backup-one");
    let backup_str = backup_dir.to_string_lossy().into_owned();
    let info = run_json(
        &runtime,
        &["backup", "create", "--dest", &backup_str, "--json"],
    );
    let backup_id = info["backup_id"].as_str().expect("backup id");
    let snapshot_sha = info["snapshot_sha256"].as_str().expect("snapshot sha");
    assert_eq!(info["library_schema_version"], json!(23));
    assert!(info["blob_count"].as_u64().unwrap() >= 1);

    let verify_json = run_json(
        &runtime,
        &["backup", "verify", "--path", &backup_str, "--json"],
    );
    assert_eq!(verify_json["valid"], json!(true));
    assert_eq!(verify_json["backup_id"], json!(backup_id));
    assert_eq!(verify_json["snapshot_sha256"], json!(snapshot_sha));

    let verify_text = run_shiori(&runtime, &["backup", "verify", "--path", &backup_str]);
    assert!(verify_text.status.success());
    let verify_text = String::from_utf8_lossy(&verify_text.stdout);
    assert!(verify_text.contains("valid=true"), "{verify_text}");
    assert!(verify_text.contains("backup_id="), "{verify_text}");

    let create_text_dir = tmp.path().join("backup-text");
    let create_text = run_shiori(
        &runtime,
        &[
            "backup",
            "create",
            "--destination",
            &create_text_dir.to_string_lossy(),
        ],
    );
    assert!(
        create_text.status.success(),
        "{}",
        String::from_utf8_lossy(&create_text.stderr)
    );
    let create_text = String::from_utf8_lossy(&create_text.stdout);
    assert!(create_text.contains("backup_id="), "{create_text}");
    assert!(create_text.contains("blob_count="), "{create_text}");

    // Corrupted manifest verification exits non-zero but still prints JSON.
    let corrupt = tmp.path().join("backup-corrupt");
    copy_dir(&backup_dir, &corrupt);
    let mut bytes = fs::read(corrupt.join("backup.json")).expect("manifest");
    bytes.push(b'\n');
    fs::write(corrupt.join("backup.json"), bytes).expect("corrupt manifest");
    let bad_verify = run_shiori(
        &runtime,
        &[
            "backup",
            "verify",
            "--path",
            &corrupt.to_string_lossy(),
            "--json",
        ],
    );
    assert_eq!(bad_verify.status.code(), Some(1));
    let bad_json: Value = serde_json::from_slice(&bad_verify.stdout).expect("verify json");
    assert_eq!(bad_json["valid"], json!(false));
    assert!(
        bad_json["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["code"] == json!("manifest_not_canonical")),
        "{bad_json}"
    );
    let bad_stderr = String::from_utf8_lossy(&bad_verify.stderr);
    assert!(
        bad_stderr.contains("backup verification failed"),
        "{bad_stderr}"
    );

    // Restore with the short aliases.
    let target = tmp.path().join("restored-target");
    let restored = run_json(
        &runtime,
        &[
            "backup",
            "restore",
            "--from",
            &backup_str,
            "--to",
            &target.to_string_lossy(),
            "--expected-sha256",
            snapshot_sha,
            "--json",
        ],
    );
    assert_eq!(restored["library_schema_version"], json!(23));
    assert_eq!(restored["requires_session_reissue"], json!(true));
    assert_eq!(restored["derived_cleared"], json!(true));
    assert!(target.join("catalog.db").is_file());
    assert!(target.join("library.json").is_file());
    assert!(restored["blobs_verified"].as_u64().unwrap() >= 1);

    let wrong_sha_target = tmp.path().join("restored-wrong-sha");
    let wrong_sha = run_shiori(
        &runtime,
        &[
            "backup",
            "restore",
            "--backup-path",
            &backup_str,
            "--target-path",
            &wrong_sha_target.to_string_lossy(),
            "--expected-snapshot-sha256",
            &"0".repeat(64),
        ],
    );
    assert_eq!(wrong_sha.status.code(), Some(1));
    assert!(!wrong_sha_target.exists());
    let stderr = String::from_utf8_lossy(&wrong_sha.stderr);
    assert!(stderr.contains("snapshot_sha256_mismatch"), "{stderr}");

    // Relative destination and existing target error codes.
    let relative = run_shiori(&runtime, &["backup", "create", "--dest", "relative-bak"]);
    assert_eq!(relative.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&relative.stderr).contains("path_not_allowed"),
        "{}",
        String::from_utf8_lossy(&relative.stderr)
    );
    let exists = run_shiori(
        &runtime,
        &[
            "backup",
            "restore",
            "--backup-path",
            &backup_str,
            "--target-path",
            &target.to_string_lossy(),
        ],
    );
    assert_eq!(exists.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&exists.stderr).contains("target_exists"),
        "{}",
        String::from_utf8_lossy(&exists.stderr)
    );
    let _ = run_json(&runtime, &["core", "stop", "--json"]);
}

fn copy_dir(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create dest");
    for entry in fs::read_dir(source).expect("read source") {
        let entry = entry.expect("entry");
        let kind = entry.file_type().expect("file type");
        let dest = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).expect("copy");
        }
    }
}

#[test]
fn cli_maintenance_rebuild_index_and_job_diagnose_ops() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime) = start_core(tmp.path());
    let asset_id = seed_asset(&runtime, tmp.path());
    wait_search_index_ready(&runtime, &asset_id);

    let rebuilt = run_json(
        &runtime,
        &[
            "maintenance",
            "rebuild-index",
            "--scope",
            "all",
            "--wait",
            "--timeout-seconds",
            "20",
            "--json",
        ],
    );
    assert_eq!(rebuilt["scope"], json!("all"));
    assert_eq!(rebuilt["scheduled_version_stats"], json!(1));
    assert_eq!(rebuilt["scheduled_previews"], json!(1));
    assert_eq!(rebuilt["search_documents_reconcile"], json!(true));
    assert!(rebuilt["cleared_search_documents"].as_u64().unwrap() >= 1);

    let diagnose = run_json(&runtime, &["job", "diagnose", "--json"]);
    assert_eq!(diagnose["server"]["library_schema_version"], json!(23));
    assert_eq!(diagnose["outbox"]["pending"], json!(0));
    assert_eq!(
        diagnose["reconcile"]["search_documents_reconcile"],
        json!(false)
    );
    assert_eq!(
        diagnose["registered_kinds"],
        json!([
            "analysis_batch",
            "export_assets",
            "import_commit",
            "media_index",
            "save_as"
        ])
    );
    assert!(diagnose["queues"].as_array().unwrap().is_empty());
    assert_eq!(diagnose["jobs_truncated"], json!(false));

    let diagnose_text = run_shiori(&runtime, &["job", "diagnose"]);
    assert!(diagnose_text.status.success());
    let diagnose_text = String::from_utf8_lossy(&diagnose_text.stdout);
    assert!(
        diagnose_text.contains("outbox pending=0"),
        "{diagnose_text}"
    );
    assert!(
        diagnose_text.contains(
            "registered_kinds=analysis_batch,export_assets,import_commit,media_index,save_as"
        ),
        "{diagnose_text}"
    );

    let text_rebuild = run_shiori(
        &runtime,
        &[
            "maintenance",
            "rebuild-index",
            "--scope",
            "search",
            "--wait",
        ],
    );
    assert!(
        text_rebuild.status.success(),
        "{}",
        String::from_utf8_lossy(&text_rebuild.stderr)
    );
    let text = String::from_utf8_lossy(&text_rebuild.stdout);
    assert!(text.contains("scope=search"), "{text}");
    assert!(text.contains("search_documents_reconcile=true"), "{text}");

    // A search after rebuild still finds the asset via the CLI.
    let search = run_json(&runtime, &["search", "CLI 运维素材", "--json"]);
    assert!(
        search["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["asset_id"] == json!(asset_id)),
        "{search}"
    );

    // Paused index rejects rebuilds with exit code 1 and stable reason.
    let _ = run_json(&runtime, &["maintenance", "pause-index", "--json"]);
    let paused = run_shiori(
        &runtime,
        &[
            "maintenance",
            "rebuild-index",
            "--scope",
            "search",
            "--json",
        ],
    );
    assert_eq!(paused.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&paused.stderr).contains("index_paused"),
        "{}",
        String::from_utf8_lossy(&paused.stderr)
    );
    let _ = run_json(&runtime, &["maintenance", "resume-index", "--json"]);

    // Invalid CLI scope is a syntax/argument error (exit 2).
    let invalid_scope = run_shiori(
        &runtime,
        &["maintenance", "rebuild-index", "--scope", "bogus"],
    );
    assert_eq!(invalid_scope.status.code(), Some(2));

    let unknown_job = run_shiori(
        &runtime,
        &[
            "job",
            "diagnose",
            "--job-id",
            "00000000-0000-7000-8000-00000000ffff",
            "--json",
        ],
    );
    assert_eq!(unknown_job.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&unknown_job.stderr).contains("not_found"),
        "{}",
        String::from_utf8_lossy(&unknown_job.stderr)
    );
    let bad_limit = run_shiori(&runtime, &["job", "diagnose", "--limit", "0", "--json"]);
    assert_eq!(bad_limit.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_limit.stderr).contains("out_of_range"),
        "{}",
        String::from_utf8_lossy(&bad_limit.stderr)
    );
    let _ = run_json(&runtime, &["core", "stop", "--json"]);
}

#[test]
fn cli_core_restart_upgrade_and_failure_exit_codes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (library, runtime) = start_core(tmp.path());
    let _asset_id = seed_asset(&runtime, tmp.path());
    let info_before = run_json(&runtime, &["core", "status", "--json"]);
    let library_id = info_before["server"]["library_id"].clone();
    let pid_before = info_before["server"]["pid"].as_u64();

    let restarted = run_json(&runtime, &["core", "restart", "--json"]);
    assert_eq!(restarted["started"], json!(true));
    assert_eq!(restarted["restarted"], json!(true));
    assert_eq!(restarted["server"]["library_id"], library_id);
    assert_ne!(restarted["pid"].as_u64(), pid_before);
    let status = run_json(&runtime, &["core", "status", "--json"]);
    assert_eq!(status["server"]["library_id"], library_id);

    let core_bin_str = core_bin().to_string_lossy().into_owned();
    let upgraded = run_json(
        &runtime,
        &["core", "upgrade", "--core-bin", &core_bin_str, "--json"],
    );
    assert_eq!(upgraded["started"], json!(true));
    assert_eq!(upgraded["upgraded"], json!(true));
    assert_eq!(upgraded["server"]["library_id"], library_id);
    assert_eq!(upgraded["server"]["library_schema_version"], json!(23));

    // Upgrade without --core-bin uses SHIORI_CORE_BIN from the environment.
    let upgraded_env = run_json(&runtime, &["core", "upgrade", "--json"]);
    assert_eq!(upgraded_env["upgraded"], json!(true));

    let stopped = run_json(&runtime, &["core", "stop", "--json"]);
    assert_eq!(stopped["stopped"], json!(true));
    #[cfg(unix)]
    {
        assert!(!runtime.join("admin.sock").exists());
        assert!(!runtime.join("data.sock").exists());
    }
    #[cfg(windows)]
    {
        assert!(!runtime.join("admin.pipe").exists());
        assert!(!runtime.join("data.pipe").exists());
    }
    let not_running = run_shiori(&runtime, &["core", "restart", "--json"]);
    assert_eq!(not_running.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&not_running.stderr).contains("Core is not running"),
        "{}",
        String::from_utf8_lossy(&not_running.stderr)
    );

    // Starting a Core on a newer-schema library rejects with exit code 4 and
    // writes nothing.
    let future = tmp.path().join("future-library");
    fs::create_dir_all(&future).unwrap();
    fs::write(
        future.join("library.json"),
        serde_json::to_vec_pretty(&json!({
            "library_id": uuid_like(),
            "schema_version": 99,
            "created_at": "2026-12-19T10:00:00Z",
        }))
        .unwrap(),
    )
    .unwrap();
    let future_start = run_shiori(
        &runtime,
        &[
            "core",
            "start",
            "--library",
            &future.to_string_lossy(),
            "--json",
        ],
    );
    assert_eq!(future_start.status.code(), Some(4));
    assert!(!future.join("catalog.db").exists());
    assert!(!future.join("backups").exists());

    // Upgrade failure propagates the new Core exit code (Unix fake binary).
    #[cfg(unix)]
    {
        let restarted = run_json(
            &runtime,
            &[
                "core",
                "start",
                "--library",
                &library.to_string_lossy(),
                "--json",
            ],
        );
        assert_eq!(restarted["started"], json!(true));
        let fake = tmp.path().join("fake-core");
        fs::write(&fake, "#!/bin/sh\necho fake-core-running >&2\nexit 4\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let failed = run_shiori(
            &runtime,
            &[
                "core",
                "upgrade",
                "--core-bin",
                &fake.to_string_lossy(),
                "--timeout-seconds",
                "5",
            ],
        );
        assert_eq!(failed.status.code(), Some(4));
        let stderr = String::from_utf8_lossy(&failed.stderr);
        assert!(stderr.contains("exit code 4"), "{stderr}");
        assert!(stderr.contains("migration backup"), "{stderr}");
        assert!(stderr.contains("fake-core-running"), "{stderr}");
        let status_after = run_shiori(&runtime, &["core", "status", "--json"]);
        assert!(!status_after.status.success());
    }
    #[cfg(not(unix))]
    {
        let _ = library;
    }
}

#[test]
fn cli_rebuild_wait_ignores_unrelated_jobs_and_times_out_on_derived_backlog() {
    // An unrelated long-running job (analysis_batch) must not block or fail
    // `rebuild-index --wait`.
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime) = start_core(tmp.path());
    let asset_id = seed_asset(&runtime, tmp.path());
    let stub = SlowStub::start(2500);
    run_json(
        &runtime,
        &[
            "analysis",
            "provider",
            "set",
            "--provider-id",
            "slow",
            "--kind",
            "http_json",
            "--endpoint",
            &stub.endpoint,
            "--model",
            "slow-model",
            "--version",
            "1",
            "--capabilities",
            "semantic_analysis",
            "--cost-cents-per-call",
            "0",
            "--json",
        ],
    );
    run_json(
        &runtime,
        &[
            "analysis",
            "settings",
            "set",
            "--daily-budget-cents",
            "100",
            "--max-concurrency",
            "1",
            "--json",
        ],
    );
    run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "set",
            "--task-kind",
            "semantic_analysis",
            "--enabled",
            "--trigger",
            "manual",
            "--provider-id",
            "slow",
            "--outbound-authorized",
            "--json",
        ],
    );
    let submitted = run_json(
        &runtime,
        &[
            "analysis",
            "submit",
            "--task-kind",
            "semantic_analysis",
            "--asset-id",
            &asset_id,
            "--json",
        ],
    );
    assert!(submitted["job_id"].is_string(), "{submitted}");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let diagnose = run_json(&runtime, &["job", "diagnose", "--json"]);
        if diagnose["queues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|queue| queue["kind"] == json!("analysis_batch"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "analysis batch did not appear in queues: {diagnose}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let rebuilt = run_json(
        &runtime,
        &[
            "maintenance",
            "rebuild-index",
            "--scope",
            "search",
            "--wait",
            "--timeout-seconds",
            "2",
            "--json",
        ],
    );
    assert_eq!(rebuilt["scope"], json!("search"));
    let _ = run_json(&runtime, &["core", "stop", "--json"]);
    drop(stub);

    // A pending derived outbox must still make `--wait` time out (exit 1).
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime) = start_core_with_env(
        tmp.path(),
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_DERIVED_DELAY_MS", "5000"),
        ],
    );
    let _asset_id = seed_asset(&runtime, tmp.path());
    let timed_out = run_shiori(
        &runtime,
        &[
            "maintenance",
            "rebuild-index",
            "--scope",
            "search",
            "--wait",
            "--timeout-seconds",
            "1",
        ],
    );
    assert_eq!(timed_out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&timed_out.stderr);
    assert!(
        stderr.contains("timed out waiting for index rebuild"),
        "{stderr}"
    );
    let _ = run_json(&runtime, &["core", "stop", "--json"]);
}

fn uuid_like() -> String {
    "018f4c2a-0000-7000-8000-0000000000ff".to_string()
}
