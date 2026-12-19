use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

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
    if candidate.is_file() {
        candidate
    } else {
        panic!("shiori-core binary not found at {}", candidate.display());
    }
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

fn run_text(runtime: &Path, args: &[&str]) -> String {
    let output = run_shiori(runtime, args);
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stop_core(runtime: &Path) {
    let _ = run_shiori(runtime, &["core", "stop", "--json"]);
}

fn decode_hex(hex: &str) -> Vec<u8> {
    let bytes = hex.as_bytes();
    (0..bytes.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("valid hex"))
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

fn start_core(tmp: &Path) -> (PathBuf, PathBuf) {
    let library = tmp.join("library");
    let runtime = tmp.join("runtime");
    let library_str = library.to_string_lossy().into_owned();
    let started = run_json(
        &runtime,
        &["core", "start", "--library", &library_str, "--json"],
    );
    assert_eq!(started["started"], json!(true));
    (library, runtime)
}

fn import_tiny(admin: &mut ApiClient, root: &Path) -> (String, String) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("tiny.png"), decode_hex(TINY_PNG_HEX)).unwrap();
    let import_root = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("cli-samples".to_string()),
            },
            None,
        )
        .unwrap()
        .root
        .root_id;
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(import_root),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![ImportManifestItem {
                        source: "tiny.png".to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some("CLI小图".to_string()),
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
        .unwrap();
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .unwrap();
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    (
        result.items[0].asset_id.clone().unwrap(),
        result.items[0].version_id.clone().unwrap(),
    )
}

#[test]
fn cli_output_root_commands_scope_and_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let (_library, runtime) = start_core(tmp.path());
    let out_dir = tmp.path().join("out-root");
    fs::create_dir_all(&out_dir).unwrap();
    let out_str = out_dir.to_string_lossy().into_owned();

    let added = run_json(
        &runtime,
        &[
            "output-root",
            "add",
            "--path",
            &out_str,
            "--label",
            "games",
            "--json",
        ],
    );
    let root_id = added["root"]["root_id"].as_str().unwrap().to_string();
    assert_eq!(added["root"]["label"], json!("games"));
    assert_eq!(
        added["root"]["path"],
        json!(fs::canonicalize(&out_dir).unwrap().to_string_lossy())
    );
    let text = run_text(&runtime, &["output-root", "list"]);
    assert!(text.contains(&root_id), "{text}");
    assert!(
        text.contains(&out_str) || text.contains("out-root"),
        "{text}"
    );
    let listed = run_json(&runtime, &["output-root", "list", "--json"]);
    assert_eq!(listed["roots"].as_array().unwrap().len(), 1);

    // Duplicate path is an API error (exit 1); clap syntax errors exit 2.
    let duplicate = run_shiori(
        &runtime,
        &["output-root", "add", "--path", &out_str, "--json"],
    );
    assert_eq!(duplicate.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("conflict"));
    let missing = run_shiori(&runtime, &["output-root", "add"]);
    assert_eq!(missing.status.code(), Some(2));

    let issued = run_json(
        &runtime,
        &[
            "session",
            "issue",
            "--subject",
            "cli-export",
            "--adapter",
            "cli",
            "--tier",
            "full_content_write",
            "--json",
        ],
    );
    let session_id = issued["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let granted = run_json(
        &runtime,
        &[
            "output-root",
            "grant",
            "--session-id",
            &session_id,
            "--root-id",
            &root_id,
            "--json",
        ],
    );
    assert_eq!(granted["output_root_ids"], json!([root_id]));
    let granted_text = run_text(
        &runtime,
        &["output-root", "list", "--session-id", &session_id],
    );
    assert!(granted_text.contains(&root_id));
    let revoked = run_json(
        &runtime,
        &[
            "output-root",
            "revoke",
            "--session-id",
            &session_id,
            "--root-id",
            &root_id,
            "--json",
        ],
    );
    assert_eq!(revoked["output_root_ids"], json!([]));
    let removed = run_json(
        &runtime,
        &["output-root", "remove", "--root-id", &root_id, "--json"],
    );
    assert_eq!(removed["removed"], json!(true));
    let remove_again = run_shiori(&runtime, &["output-root", "remove", "--root-id", &root_id]);
    assert_eq!(remove_again.status.code(), Some(1));
    stop_core(&runtime);
}

#[test]
fn cli_export_save_as_and_job_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let (_library, runtime) = start_core(tmp.path());
    let mut admin = ApiClient::connect_admin(&runtime).expect("admin client");
    let samples = tmp.path().join("samples");
    let (asset_id, version_id) = import_tiny(&mut admin, &samples);

    let out_dir = tmp.path().join("cli-out");
    fs::create_dir_all(&out_dir).unwrap();
    let out_str = out_dir.to_string_lossy().into_owned();
    let root = run_json(
        &runtime,
        &["output-root", "add", "--path", &out_str, "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let items = json!([{ "asset_id": asset_id }]).to_string();

    // JSON + wait prints the JobView with the ExportJobResult summary.
    let waited = run_json(
        &runtime,
        &[
            "export",
            "create",
            "--root-id",
            &root_id,
            "--relative-dir",
            "cli-export",
            "--items",
            &items,
            "--idempotency-key",
            "cli-export-1",
            "--wait",
            "--json",
        ],
    );
    assert_eq!(waited["kind"], json!("export_assets"));
    assert_eq!(waited["status"], json!("succeeded"));
    let export_result = &waited["result"]["export_assets"];
    let delivery_id = export_result["delivery_id"].as_str().unwrap().to_string();
    assert_eq!(export_result["aborted"], json!(false));
    assert_eq!(export_result["success_count"], json!(1));
    assert_eq!(export_result["items"][0]["output_count"], json!(1));
    let manifest_sha = export_result["manifest_sha256"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(manifest_sha.len(), 64);
    let target = out_dir.join("cli-export");
    assert!(target.join("manifest.json").is_file());
    assert!(target.join("items/0000/frames/f00.png").is_file());

    // Text output never prints the absolute output root path.
    let text = run_text(
        &runtime,
        &[
            "export",
            "create",
            "--root-id",
            &root_id,
            "--relative-dir",
            "cli-text",
            "--items",
            &items,
            "--wait",
        ],
    );
    assert!(text.contains("Result: export_assets"), "{text}");
    assert!(text.contains("delivery_id="), "{text}");
    assert!(
        !text.contains(&out_str),
        "text output leaked root path: {text}"
    );

    // Existing target fails with exit code 1.
    let conflict = run_shiori(
        &runtime,
        &[
            "export",
            "create",
            "--root-id",
            &root_id,
            "--relative-dir",
            "cli-export",
            "--items",
            &items,
        ],
    );
    assert_eq!(conflict.status.code(), Some(1));

    let list = run_json(&runtime, &["export", "list", "--json"]);
    assert_eq!(list["deliveries"].as_array().unwrap().len(), 2);
    assert!(!list.to_string().contains(&out_str));
    let filtered = run_json(
        &runtime,
        &["export", "list", "--status", "delivered", "--json"],
    );
    assert_eq!(filtered["deliveries"].as_array().unwrap().len(), 2);
    let list_text = run_text(&runtime, &["export", "list"]);
    assert!(list_text.contains("delivered"));
    assert!(!list_text.contains(&out_str));
    let get = run_json(
        &runtime,
        &[
            "export",
            "get",
            "--delivery-id",
            &delivery_id,
            "--include-manifest",
            "--json",
        ],
    );
    assert_eq!(get["delivery"]["delivery_id"], json!(delivery_id));
    let manifest_json = get["manifest_json"].as_str().unwrap();
    assert!(manifest_json.starts_with("{\"items\":["));
    let get_text = run_text(
        &runtime,
        &[
            "export",
            "get",
            "--delivery-id",
            &delivery_id,
            "--include-manifest",
        ],
    );
    assert!(get_text.contains("delivery_id="), "{get_text}");
    assert!(get_text.contains("manifest_json="), "{get_text}");
    let missing = run_shiori(
        &runtime,
        &[
            "export",
            "get",
            "--delivery-id",
            "00000000-0000-4000-8000-000000000000",
        ],
    );
    assert_eq!(missing.status.code(), Some(1));
    let bad_status = run_shiori(&runtime, &["export", "list", "--status", "bogus"]);
    assert_eq!(bad_status.status.code(), Some(2));

    let jobs = run_json(
        &runtime,
        &["job", "list", "--kind", "export_assets", "--json"],
    );
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 2);
    let waited_job_id = waited["job_id"].as_str().unwrap().to_string();
    let job_text = run_text(&runtime, &["job", "get", "--job-id", &waited_job_id]);
    assert!(job_text.contains("Kind: export_assets"), "{job_text}");
    assert!(job_text.contains("Result: export_assets"), "{job_text}");

    // Save-as via CLI with metadata, placement, wait and JSON output.
    let metadata = tmp.path().join("metadata.json");
    fs::write(
        &metadata,
        r#"{"title":"CLI另存","tags":["标签"]}"#.as_bytes(),
    )
    .unwrap();
    let saved = run_json(
        &runtime,
        &[
            "asset",
            "save-as",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--placement",
            "/cli-saved",
            "--metadata",
            &metadata.to_string_lossy(),
            "--wait",
            "--json",
        ],
    );
    assert_eq!(saved["kind"], json!("save_as"));
    assert_eq!(saved["status"], json!("succeeded"));
    let save_result = &saved["result"]["save_as"];
    let new_asset_id = save_result["asset_id"].as_str().unwrap().to_string();
    assert_eq!(save_result["asset_class"], json!("static_image"));
    assert_eq!(save_result["frame_count"], json!(1));
    assert_eq!(save_result["file_count"], json!(1));
    assert_eq!(save_result["source_asset_id"], json!(asset_id));
    assert_eq!(save_result["source_version_id"], json!(version_id));

    let manifest_view = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &new_asset_id, "--json"],
    );
    let new_asset = &manifest_view["items"][0]["asset"];
    assert_eq!(new_asset["placement"]["path"], json!("/cli-saved"));
    assert_eq!(new_asset["metadata"]["fields"]["title"], json!("CLI另存"));
    assert_eq!(
        new_asset["metadata"]["fields"]["relations"],
        json!([{"kind": "derived_from", "asset_id": asset_id}])
    );
    assert_eq!(
        new_asset["derivation"]["processor"],
        json!({"id": "shiori-save-as", "version": "1"})
    );
    assert_eq!(
        new_asset["derivation"]["selection"],
        json!({"scope": "all"})
    );

    // Text save-as summary.
    let save_text = run_text(
        &runtime,
        &["asset", "save-as", "--asset-id", &asset_id, "--wait"],
    );
    assert!(
        save_text.contains("Result: save_as asset_id="),
        "{save_text}"
    );
    assert!(save_text.contains("frame_count=1"), "{save_text}");

    // Selection from a file and delivery reference.
    let selection = tmp.path().join("selection.json");
    fs::write(
        &selection,
        br#"{"scope":"frames","frame_keys":["f00"],"timing":{"fps":12,"loop":false}}"#,
    )
    .unwrap();
    let selection_str = selection.to_string_lossy().into_owned();
    let linked = run_json(
        &runtime,
        &[
            "asset",
            "save-as",
            "--asset-id",
            &asset_id,
            "--selection",
            &selection_str,
            "--delivery-id",
            &delivery_id,
            "--delivery-item-index",
            "0",
            "--idempotency-key",
            "cli-save-1",
            "--wait",
            "--json",
        ],
    );
    assert_eq!(linked["status"], json!("succeeded"));
    let linked_id = linked["result"]["save_as"]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let linked_view = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &linked_id, "--json"],
    );
    let derivation = &linked_view["items"][0]["asset"]["derivation"];
    assert_eq!(derivation["source_delivery_id"], json!(delivery_id));
    assert_eq!(derivation["source_delivery_item_index"], json!(0));
    assert_eq!(derivation["selection"]["frame_keys"], json!(["f00"]));
    assert_eq!(
        derivation["selection"]["timing"]["fps"].as_f64(),
        Some(12.0)
    );

    let jobs = run_json(&runtime, &["job", "list", "--kind", "save_as", "--json"]);
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 3);
    stop_core(&runtime);
}
