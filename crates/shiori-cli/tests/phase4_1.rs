use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;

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
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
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
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(&runtime)
        .args(["core", "start", "--library", &library_str, "--json"])
        .env("SHIORI_CORE_BIN", core_bin());
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command.output().expect("run shiori");
    let started = parse_json(&output);
    assert_eq!(started["started"], json!(true));
    (library, runtime)
}

fn stop_core(runtime: &Path) {
    let _ = run_shiori(runtime, &["core", "stop", "--json"]);
}

fn decode_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
        .collect()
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

fn seed_assets(runtime: &Path, tmp: &Path) -> (String, String, String) {
    let samples = tmp.join("samples");
    fs::create_dir_all(&samples).expect("samples dir");
    let png = decode_hex(TINY_PNG_HEX);
    fs::write(samples.join("tiny-one.png"), &png).expect("write png one");
    fs::write(samples.join("tiny-two.png"), &png).expect("write png two");
    let mut admin = ApiClient::connect_admin(runtime).expect("connect admin");
    let root = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples.to_string_lossy().into_owned(),
                label: Some("cli-p41".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root;
    let single = |source: &str, title: &str| ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            tags: vec!["cli-p41".to_string()],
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
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root.root_id),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![
                        single("tiny-one.png", "CLI 候选素材一"),
                        single("tiny-two.png", "CLI 候选素材二"),
                    ],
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
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("unexpected job result");
    };
    let first = result.items[0].asset_id.clone().expect("asset 1");
    let second = result.items[1].asset_id.clone().expect("asset 2");
    (first, second, commit.job_id)
}

fn insert_queued_admin_job(library: &Path, job_id: &str) {
    let db = Connection::open(library.join("catalog.db")).expect("open catalog");
    db.execute(
        "INSERT INTO jobs(
            job_id, kind, status, owner_kind, owner_session_id, library_visible,
            progress_completed, progress_total, result_json, error_json, attempts,
            payload_json, created_at, started_at, finished_at, updated_at
         ) VALUES (?1, 'export_assets', 'queued', 'admin', NULL, 1, 0, 0, NULL, NULL, 0, '{}', '2026-12-23T10:00:00Z', NULL, NULL, '2026-12-23T10:00:00Z')",
        rusqlite::params![job_id],
    )
    .expect("insert queued job");
    db.execute(
        "INSERT INTO job_history(job_id, at, kind, detail_json)
         VALUES (?1, '2026-12-23T10:00:00Z', 'queued', '{}')",
        rusqlite::params![job_id],
    )
    .expect("insert queued job history");
}

struct ConstantVisualStub {
    endpoint: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ConstantVisualStub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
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
                                            let head = String::from_utf8_lossy(&raw[..pos]);
                                            for line in head.lines() {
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
                            let bytes = serde_json::to_vec(&json!({
                                "embedding": [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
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

impl Drop for ConstantVisualStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn configure_visual_analysis(admin: &mut ApiClient, endpoint: &str, asset_ids: &[String]) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: endpoint.to_string(),
                model: "stub-visual".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set provider");
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("set settings");
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::VisualEmbedding,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: true,
            },
            None,
        )
        .expect("set policy");
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::VisualEmbedding,
                asset_ids: Some(asset_ids.to_vec()),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("submit analysis");
    let job = wait_job(admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
}

#[test]
fn cli_capabilities_candidates_writeback_and_delete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime) = start_core(tmp.path());
    let (asset_one, asset_two, _job_id) = seed_assets(&runtime, tmp.path());

    // capabilities on the admin channel.
    let capabilities = run_json(&runtime, &["capabilities", "--json"]);
    assert_eq!(capabilities["is_admin"], json!(true));
    assert_eq!(capabilities["effective_tier"], json!(null));
    assert_eq!(capabilities["job_scope"]["view"], json!("all"));
    assert_eq!(capabilities["job_scope"]["cancel"], json!("all"));
    assert_eq!(capabilities["candidate_sets"]["max_sets"], json!(16));
    assert_eq!(
        capabilities["candidate_sets"]["default_capacity"],
        json!(200)
    );
    assert_eq!(
        capabilities["candidate_sets"]["default_ttl_seconds"],
        json!(86400)
    );
    let methods = capabilities["allowed_methods"].as_array().unwrap();
    for method in [
        "session.capabilities",
        "candidates.create",
        "candidates.preview",
        "candidates.update_metadata",
        "assets.find_similar",
        "jobs.cancel",
    ] {
        assert!(
            methods.iter().any(|value| value == &json!(method)),
            "allowed_methods missing {method}"
        );
    }
    assert!(capabilities.get("token").is_none());
    assert!(!capabilities.to_string().contains("shiori_"));

    let human_capabilities = run_shiori(&runtime, &["capabilities"]);
    assert!(human_capabilities.status.success());
    let text = String::from_utf8_lossy(&human_capabilities.stdout);
    assert!(text.contains("Admin channel: true"), "{text}");
    assert!(text.contains("Candidate sets: max_sets=16"), "{text}");

    // Create, get, list and preview a candidate set.
    let items = json!([
        { "asset_id": asset_one, "frame_key": "f00" }
    ])
    .to_string();
    let created = run_json(
        &runtime,
        &[
            "candidate",
            "create",
            "--items",
            &items,
            "--name",
            "cli round",
            "--capacity",
            "10",
            "--ttl-seconds",
            "3600",
            "--idempotency-key",
            "cli-p41-cand",
            "--json",
        ],
    );
    let set_id = created["candidate_set_id"].as_str().unwrap().to_string();
    assert_eq!(created["name"], json!("cli round"));
    assert_eq!(created["owner_kind"], json!("admin"));
    assert_eq!(created["revision"], json!(1));
    assert_eq!(created["capacity"], json!(10));
    assert_eq!(created["count"], json!(1));
    assert_eq!(created["items"][0]["state"], json!("valid"));
    assert_eq!(created["items"][0]["frame_key"], json!("f00"));
    let replay = run_json(
        &runtime,
        &[
            "candidate",
            "create",
            "--items",
            &items,
            "--name",
            "cli round",
            "--capacity",
            "10",
            "--ttl-seconds",
            "3600",
            "--idempotency-key",
            "cli-p41-cand",
            "--json",
        ],
    );
    assert_eq!(replay["candidate_set_id"], json!(set_id));

    let got = run_json(
        &runtime,
        &["candidate", "get", "--candidate-set-id", &set_id, "--json"],
    );
    assert_eq!(got["candidate_set_id"], json!(set_id));
    assert_eq!(got["items"].as_array().unwrap().len(), 1);
    let human_get = run_shiori(
        &runtime,
        &["candidate", "get", "--candidate-set-id", &set_id],
    );
    assert!(human_get.status.success());
    assert!(String::from_utf8_lossy(&human_get.stdout).contains("Candidate set:"));

    let listed = run_json(&runtime, &["candidate", "list", "--limit", "1", "--json"]);
    assert_eq!(listed["sets"].as_array().unwrap().len(), 1);
    assert_eq!(listed["sets"][0]["candidate_set_id"], json!(set_id));

    let preview = run_json(
        &runtime,
        &[
            "candidate",
            "preview",
            "--candidate-set-id",
            &set_id,
            "--index",
            "0",
            "--kind",
            "frame",
            "--background",
            "dark",
            "--json",
        ],
    );
    assert_eq!(preview["candidate_set_id"], json!(set_id));
    assert_eq!(preview["state"], json!("valid"));
    assert_eq!(preview["preview"]["background"], json!("dark"));
    assert_eq!(preview["preview"]["asset_id"], json!(asset_one));
    let png_path = tmp.path().join("candidate-preview.png");
    let human_preview = run_shiori(
        &runtime,
        &[
            "candidate",
            "preview",
            "--candidate-set-id",
            &set_id,
            "--index",
            "0",
            "--kind",
            "frame",
            "--output",
            png_path.to_str().unwrap(),
        ],
    );
    assert!(
        human_preview.status.success(),
        "{}",
        String::from_utf8_lossy(&human_preview.stderr)
    );
    let preview_text = String::from_utf8_lossy(&human_preview.stdout);
    assert!(preview_text.contains("Candidate item:"), "{preview_text}");
    assert!(preview_text.contains("Wrote PNG to"), "{preview_text}");
    assert!(fs::metadata(&png_path).expect("png file").len() > 0);

    // Append with expected_revision; stale expectation fails with exit 1.
    let append_items = tmp.path().join("append-items.json");
    fs::write(
        &append_items,
        serde_json::to_vec(&json!([{ "asset_id": asset_two }])).unwrap(),
    )
    .unwrap();
    let updated = run_json(
        &runtime,
        &[
            "candidate",
            "update",
            "--candidate-set-id",
            &set_id,
            "--expected-revision",
            "1",
            "--items",
            append_items.to_str().unwrap(),
            "--mode",
            "append",
            "--json",
        ],
    );
    assert_eq!(updated["revision"], json!(2));
    assert_eq!(updated["count"], json!(2));
    let stale = run_shiori(
        &runtime,
        &[
            "candidate",
            "update",
            "--candidate-set-id",
            &set_id,
            "--expected-revision",
            "1",
            "--items",
            append_items.to_str().unwrap(),
            "--mode",
            "replace",
            "--json",
        ],
    );
    assert!(!stale.status.success());
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("stale_revision"),
        "{}",
        String::from_utf8_lossy(&stale.stderr)
    );

    // Candidate-referenced metadata writeback, dry run and stale capture.
    let write_items = tmp.path().join("write-items.json");
    fs::write(
        &write_items,
        serde_json::to_vec(&json!([
            { "index": 0, "patch": { "title": "CLI 候选写回" } }
        ]))
        .unwrap(),
    )
    .unwrap();
    let dry = run_json(
        &runtime,
        &[
            "candidate",
            "write-metadata",
            "--candidate-set-id",
            &set_id,
            "--items",
            write_items.to_str().unwrap(),
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(dry["dry_run"], json!(true));
    assert_eq!(dry["items"][0]["status"], json!("would_update"));
    assert_eq!(dry["success_count"], json!(1));
    let written = run_json(
        &runtime,
        &[
            "candidate",
            "write-metadata",
            "--candidate-set-id",
            &set_id,
            "--items",
            write_items.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(written["success_count"], json!(1));
    assert_eq!(written["items"][0]["asset_id"], json!(asset_one));
    assert_eq!(written["items"][0]["status"], json!("updated"));
    assert_eq!(written["items"][0]["metadata_revision"], json!(2));
    assert_eq!(
        written["items"][0]["metadata"]["fields"]["title"],
        json!("CLI 候选写回")
    );
    let stale_write = run_json(
        &runtime,
        &[
            "candidate",
            "write-metadata",
            "--candidate-set-id",
            &set_id,
            "--items",
            write_items.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(stale_write["failure_count"], json!(1));
    assert_eq!(
        stale_write["items"][0]["error"]["code"],
        json!("stale_revision")
    );
    let human_write = run_shiori(
        &runtime,
        &[
            "candidate",
            "write-metadata",
            "--candidate-set-id",
            &set_id,
            "--items",
            write_items.to_str().unwrap(),
            "--dry-run",
        ],
    );
    assert!(human_write.status.success());
    assert!(String::from_utf8_lossy(&human_write.stdout).contains("Status:"));

    // Delete then read fails.
    let deleted = run_json(
        &runtime,
        &[
            "candidate",
            "delete",
            "--candidate-set-id",
            &set_id,
            "--json",
        ],
    );
    assert_eq!(deleted["deleted"], json!(true));
    let missing = run_shiori(
        &runtime,
        &["candidate", "get", "--candidate-set-id", &set_id, "--json"],
    );
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("not_found"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );

    stop_core(&runtime);
}

#[test]
fn cli_find_similar_errors_success_and_preview() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime) = start_core(tmp.path());
    let (asset_one, asset_two, _job_id) = seed_assets(&runtime, tmp.path());

    // Invalid reference and missing visual provider report stable errors.
    let invalid_reference = run_shiori(&runtime, &["find-similar", "--reference", "{}", "--json"]);
    assert!(!invalid_reference.status.success());
    assert!(
        String::from_utf8_lossy(&invalid_reference.stderr).contains("invalid_reference"),
        "{}",
        String::from_utf8_lossy(&invalid_reference.stderr)
    );
    let reference_json = json!({ "asset_id": asset_one }).to_string();
    let no_provider = run_shiori(
        &runtime,
        &["find-similar", "--reference", &reference_json, "--json"],
    );
    assert!(!no_provider.status.success());
    assert!(
        String::from_utf8_lossy(&no_provider.stderr).contains("visual_provider_unavailable"),
        "{}",
        String::from_utf8_lossy(&no_provider.stderr)
    );

    // Configure a constant visual provider and analyze both assets.
    let stub = ConstantVisualStub::start();
    let mut admin = ApiClient::connect_admin(&runtime).expect("connect admin");
    configure_visual_analysis(
        &mut admin,
        &stub.endpoint,
        &[asset_one.clone(), asset_two.clone()],
    );

    // Reference from a JSON file, asset granularity.
    let reference_file = tmp.path().join("reference.json");
    fs::write(
        &reference_file,
        serde_json::to_vec(&json!({ "asset_id": asset_one })).unwrap(),
    )
    .unwrap();
    let result = run_json(
        &runtime,
        &[
            "find-similar",
            "--reference",
            reference_file.to_str().unwrap(),
            "--granularity",
            "asset",
            "--limit",
            "2",
            "--include-identical-sources",
            "--json",
        ],
    );
    assert_eq!(result["reference"]["asset_id"], json!(asset_one));
    assert!(!result["reference"]["frames"].as_array().unwrap().is_empty());
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["asset_id"], json!(asset_two));
    assert_eq!(
        items[0]["similar_reference"]["reference_asset_id"],
        json!(asset_one)
    );
    assert!(
        items[0]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["kind"] == json!("similar"))
    );
    assert_eq!(result["retrieval"]["modes_used"], json!(["visual_vector"]));

    // Preview request and human-readable output.
    let with_preview = run_json(
        &runtime,
        &[
            "find-similar",
            "--reference",
            &reference_json,
            "--preview-kind",
            "contact_sheet",
            "--preview-background",
            "dark",
            "--include-identical-sources",
            "--json",
        ],
    );
    assert_eq!(
        with_preview["items"][0]["preview_ref"]["kind"],
        json!("contact_sheet"),
        "response={with_preview}"
    );
    assert_eq!(
        with_preview["items"][0]["preview_ref"]["background"],
        json!("dark")
    );
    let human = run_shiori(
        &runtime,
        &[
            "find-similar",
            "--reference",
            &reference_json,
            "--include-identical-sources",
        ],
    );
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("Reference:"), "{text}");
    assert!(text.contains("Results:"), "{text}");

    // Candidate-set reference.
    let create_items = json!([{ "asset_id": asset_one }]).to_string();
    let created = run_json(
        &runtime,
        &["candidate", "create", "--items", &create_items, "--json"],
    );
    let set_id = created["candidate_set_id"].as_str().unwrap().to_string();
    let candidate_reference = json!({ "candidate_set_id": set_id, "index": 0 }).to_string();
    let candidate_result = run_json(
        &runtime,
        &[
            "find-similar",
            "--reference",
            &candidate_reference,
            "--include-identical-sources",
            "--json",
        ],
    );
    assert_eq!(
        candidate_result["reference"]["candidate_set_id"],
        json!(set_id)
    );
    assert_eq!(candidate_result["reference"]["candidate_index"], json!(0));
    assert_eq!(
        candidate_result["reference"]["candidate_state"],
        json!("valid")
    );
    assert_eq!(candidate_result["items"][0]["asset_id"], json!(asset_two));

    drop(stub);
    stop_core(&runtime);
}

#[test]
fn cli_job_cancel_terminal_queued_and_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (library, runtime) = start_core_with_env(
        tmp.path(),
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_EXPORT_STAGE_DELAY_MS", "2500"),
        ],
    );
    let (_asset_one, asset_two, import_job_id) = seed_assets(&runtime, tmp.path());

    // Terminal job: read-only outcome with published outputs.
    let terminal = run_json(
        &runtime,
        &[
            "job",
            "cancel",
            "--job-id",
            &import_job_id,
            "--reason",
            "already finished",
            "--json",
        ],
    );
    assert_eq!(terminal["cancel_outcome"], json!("already_terminal"));
    assert_eq!(terminal["status"], json!("succeeded"));
    assert_eq!(terminal["previous_status"], json!("succeeded"));
    assert_eq!(terminal["cancelled"], json!(false));
    let outputs = terminal["published_outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 2);
    assert!(
        outputs
            .iter()
            .all(|output| output["kind"] == json!("asset"))
    );
    let terminal_human = run_shiori(&runtime, &["job", "cancel", "--job-id", &import_job_id]);
    assert!(terminal_human.status.success());
    let text = String::from_utf8_lossy(&terminal_human.stdout);
    assert!(text.contains("Cancel outcome: already_terminal"), "{text}");
    assert!(text.contains("Published outputs: 2"), "{text}");

    // Keep the worker busy with a slowed export so the queued row stays queued
    // until the CLI cancels it deterministically.
    let blocker_dir = tmp.path().join("cli-blocker-out");
    fs::create_dir_all(&blocker_dir).unwrap();
    let blocker = run_json(
        &runtime,
        &[
            "export",
            "create",
            "--items",
            &json!([{ "asset_id": asset_two }]).to_string(),
            "--target-dir",
            blocker_dir.to_str().unwrap(),
            "--relative-dir",
            "blocker",
            "--json",
        ],
    );
    let blocker_job_id = blocker["job_id"].as_str().unwrap().to_string();
    let mut admin = ApiClient::connect_admin(&runtime).expect("connect admin");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: blocker_job_id.clone(),
            })
            .expect("blocker job view");
        if job.status == JobStatus::Running {
            break;
        }
        assert!(Instant::now() < deadline, "blocker did not start: {job:?}");
        std::thread::sleep(Duration::from_millis(10));
    }

    // Queued job is cancelled immediately and idempotently.
    let queued_job_id = "018f4c2a-0000-7000-8000-0000000000d1";
    insert_queued_admin_job(&library, queued_job_id);
    let cancelled = run_json(
        &runtime,
        &[
            "job",
            "cancel",
            "--job-id",
            queued_job_id,
            "--reason",
            "no longer needed",
            "--json",
        ],
    );
    assert_eq!(cancelled["cancel_outcome"], json!("cancelled"));
    assert_eq!(cancelled["previous_status"], json!("queued"));
    assert_eq!(cancelled["status"], json!("cancelled"));
    assert_eq!(cancelled["cancelled"], json!(true));
    assert_eq!(cancelled["reason"], json!("no longer needed"));
    assert_eq!(cancelled["published_outputs"], json!([]));
    let again = run_json(
        &runtime,
        &["job", "cancel", "--job-id", queued_job_id, "--json"],
    );
    assert_eq!(again["cancel_outcome"], json!("already_cancelled"));
    assert_eq!(again["status"], json!("cancelled"));
    assert_eq!(again["cancelled"], json!(true));

    // The job view exposes history; an owned export job can be cancelled via CLI.
    let job = run_json(
        &runtime,
        &["job", "get", "--job-id", queued_job_id, "--json"],
    );
    assert_eq!(job["status"], json!("cancelled"));
    let kinds: Vec<&str> = job["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, vec!["queued", "cancelled"]);

    let export_dir = tmp.path().join("cli-export-out");
    fs::create_dir_all(&export_dir).unwrap();
    let exported = run_json(
        &runtime,
        &[
            "export",
            "create",
            "--items",
            &json!([{ "asset_id": asset_two }]).to_string(),
            "--target-dir",
            export_dir.to_str().unwrap(),
            "--relative-dir",
            "cancel-cli",
            "--json",
        ],
    );
    let export_job_id = exported["job_id"].as_str().unwrap().to_string();
    // Wait for the export job to finish, then inspect cancel outcome.
    let job = wait_job(&mut admin, &export_job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let export_cancel = run_json(
        &runtime,
        &["job", "cancel", "--job-id", &export_job_id, "--json"],
    );
    assert_eq!(export_cancel["cancel_outcome"], json!("already_terminal"));
    assert_eq!(
        export_cancel["published_outputs"][0]["kind"],
        json!("delivery")
    );

    // Unknown job returns not_found with exit code 1.
    let missing = run_shiori(
        &runtime,
        &[
            "job",
            "cancel",
            "--job-id",
            "018f4c2a-0000-7000-8000-0000000000ff",
            "--json",
        ],
    );
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("not_found"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );

    stop_core(&runtime);
}
