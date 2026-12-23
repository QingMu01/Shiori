use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use shiori_api::*;

const TINY_PNG_HEX: &str = "89504e470d0a1a0a0000000d4948445200000004000000040806000000a9f19e7e0000001249444154789c63389162f41f1933902e0000029725d16361c04b0000000049454e44ae426082";
const TEST_CLOCK: &str = "2026-12-23T12:00:00Z";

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

fn run_failure(runtime: &Path, args: &[&str]) -> Output {
    let output = run_shiori(runtime, args);
    assert!(
        !output.status.success(),
        "command unexpectedly succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    output
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

struct CoreGuard {
    runtime: PathBuf,
}

impl Drop for CoreGuard {
    fn drop(&mut self) {
        let _ = run_shiori(&self.runtime, &["core", "stop", "--json"]);
    }
}

fn start_core(tmp: &Path) -> (PathBuf, PathBuf, CoreGuard) {
    let library = tmp.join("library");
    let runtime = tmp.join("runtime");
    let library_str = library.to_string_lossy().into_owned();
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(&runtime)
        .args(["core", "start", "--library", &library_str, "--json"])
        .env("SHIORI_CORE_BIN", core_bin())
        .env("SHIORI_ALLOW_TEST_FAULTS", "1")
        .env("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK);
    let output = command.output().expect("run shiori");
    let started = parse_json(&output);
    assert_eq!(started["started"], json!(true));
    let guard = CoreGuard {
        runtime: runtime.clone(),
    };
    (library, runtime, guard)
}

fn decode_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
        .collect()
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            return job;
        }
        assert!(std::time::Instant::now() < deadline, "job timeout: {job:?}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn seed_assets(runtime: &Path, tmp: &Path) -> (String, String) {
    let samples = tmp.join("samples");
    fs::create_dir_all(&samples).expect("samples dir");
    let png = decode_hex(TINY_PNG_HEX);
    fs::write(samples.join("rights-one.png"), &png).expect("write png one");
    fs::write(samples.join("rights-two.png"), &png).expect("write png two");
    let mut admin = ApiClient::connect_admin(runtime).expect("connect admin");
    let root = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples.to_string_lossy().into_owned(),
                label: Some("cli-p43".to_string()),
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
                        single("rights-one.png", "权利素材一"),
                        single("rights-two.png", "权利素材二"),
                    ],
                },
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    assert_eq!(plan.failure_count, 0, "plan failed: {:?}", plan.items);
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import commit result");
    };
    (
        result.items[0].asset_id.clone().expect("asset one"),
        result.items[1].asset_id.clone().expect("asset two"),
    )
}

#[test]
fn rights_get_revise_backfill_revert_search_and_errors() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let (a, b) = seed_assets(&runtime, tmp.path());

    // Revision 1 seed: all fields explicitly unknown.
    let initial = run_json(&runtime, &["rights", "get", "--asset-id", &a, "--json"]);
    assert_eq!(initial["revision"], json!(1));
    assert_eq!(initial["status"], json!("unknown"));
    assert_eq!(initial["fields"].as_object().unwrap().len(), 7);
    assert!(
        initial["fields"]
            .as_object()
            .unwrap()
            .values()
            .all(|field| field["known"] == json!(false))
    );

    // Revise with a revision precondition and idempotency key.
    let updates = json!({
        "license_scope": { "known": true, "value": "owned" },
        "valid_from": { "known": true, "value": "2026-12-01T00:00:00Z" },
        "valid_until": { "known": true, "value": "2030-01-01T00:00:00Z" },
        "responsible_party": { "known": true, "value": "alice" },
        "review_status": { "known": true, "value": "accepted" },
        "note": { "known": true, "value": "cli note" }
    });
    let revised = run_json(
        &runtime,
        &[
            "rights",
            "revise",
            "--asset-id",
            &a,
            "--expected-revision",
            "1",
            "--updates",
            &updates.to_string(),
            "--reason",
            "cli revise",
            "--idempotency-key",
            "p43-revise-1",
            "--json",
        ],
    );
    assert_eq!(revised["revision"], json!(2));
    assert_eq!(revised["status"], json!("valid"));
    assert_eq!(revised["fields"]["license_scope"]["value"], json!("owned"));
    assert_eq!(
        revised["field_sources"]["license_scope"]["policy"],
        json!("rights_revise")
    );
    assert_eq!(
        revised["field_sources"]["license_scope"]["reason"],
        json!("cli revise")
    );
    let replay = run_json(
        &runtime,
        &[
            "rights",
            "revise",
            "--asset-id",
            &a,
            "--expected-revision",
            "1",
            "--updates",
            &updates.to_string(),
            "--reason",
            "cli revise",
            "--idempotency-key",
            "p43-revise-1",
            "--json",
        ],
    );
    assert_eq!(replay["revision"], json!(2));
    let reused = run_failure(
        &runtime,
        &[
            "rights",
            "revise",
            "--asset-id",
            &a,
            "--expected-revision",
            "1",
            "--updates",
            r#"{"note":{"known":true,"value":"different"}}"#,
            "--idempotency-key",
            "p43-revise-1",
            "--json",
        ],
    );
    assert!(stderr_text(&reused).contains("conflict"));

    // Validation errors: invalid time format, value not allowed, unknown
    // field, stale revision, invalid CLI field names.
    let bad_time = run_failure(
        &runtime,
        &[
            "rights",
            "revise",
            "--asset-id",
            &a,
            "--expected-revision",
            "2",
            "--updates",
            r#"{"valid_until":{"known":true,"value":"2026-12-24"}}"#,
            "--json",
        ],
    );
    let text = stderr_text(&bad_time);
    assert!(text.contains("invalid_request"), "{text}");
    assert!(text.contains("invalid_time_format"), "{text}");

    let bad_value = run_failure(
        &runtime,
        &[
            "rights",
            "revise",
            "--asset-id",
            &a,
            "--expected-revision",
            "2",
            "--updates",
            r#"{"note":{"known":false,"value":"still here"}}"#,
            "--json",
        ],
    );
    assert!(stderr_text(&bad_value).contains("value_not_allowed"));

    let bad_field = run_failure(
        &runtime,
        &[
            "rights",
            "revise",
            "--asset-id",
            &a,
            "--expected-revision",
            "2",
            "--updates",
            r#"{"royalty_rate":{"known":true,"value":"5%"}}"#,
            "--json",
        ],
    );
    assert!(stderr_text(&bad_field).contains("unknown_field"));

    let stale = run_failure(
        &runtime,
        &[
            "rights",
            "revise",
            "--asset-id",
            &a,
            "--expected-revision",
            "1",
            "--updates",
            r#"{"note":{"known":true,"value":"stale"}}"#,
            "--json",
        ],
    );
    assert!(stderr_text(&stale).contains("stale_revision"));

    let bad_cli_field = run_shiori(
        &runtime,
        &[
            "rights",
            "get",
            "--asset-id",
            &a,
            "--fields",
            "royalty_rate",
            "--json",
        ],
    );
    assert_eq!(bad_cli_field.status.code(), Some(2));
    assert!(stderr_text(&bad_cli_field).contains("invalid rights field"));

    // Field filter, history and human output.
    let subset = run_json(
        &runtime,
        &[
            "rights",
            "get",
            "--asset-id",
            &a,
            "--fields",
            "license_scope,note",
            "--include-history",
            "--json",
        ],
    );
    assert_eq!(subset["fields"].as_object().unwrap().len(), 2);
    assert!(subset["fields"].get("valid_until").is_none());
    assert_eq!(subset["history"].as_array().unwrap().len(), 2);
    let human = run_shiori(
        &runtime,
        &["rights", "get", "--asset-id", &a, "--include-history"],
    );
    assert!(human.status.success());
    let human_text = String::from_utf8_lossy(&human.stdout);
    assert!(human_text.contains("Status: valid"), "{human_text}");
    assert!(
        human_text.contains("license_scope: known value=owned"),
        "{human_text}"
    );

    // Backfill only fills unknown fields and skips known ones; dry-run writes nothing.
    let items = json!({
        "items": [
            {
                "asset_id": a,
                "updates": {
                    "license_scope": { "known": true, "value": "free" },
                    "source_credential": { "known": true, "value": "cert-1" }
                }
            },
            {
                "asset_id": b,
                "updates": {
                    "license_scope": { "known": true, "value": "free" },
                    "note": { "known": true, "value": "b note" }
                }
            }
        ]
    });
    let dry = run_json(
        &runtime,
        &[
            "rights",
            "backfill",
            "--items",
            &items.to_string(),
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(dry["dry_run"], json!(true));
    assert_eq!(dry["success_count"], json!(2));
    assert_eq!(dry["items"][0]["status"], json!("would_update"));
    assert_eq!(dry["items"][0]["skipped_fields"], json!(["license_scope"]));
    assert_eq!(dry["items"][1]["status"], json!("would_update"));
    let after_dry = run_json(&runtime, &["rights", "get", "--asset-id", &b, "--json"]);
    assert_eq!(after_dry["revision"], json!(1));
    assert_eq!(after_dry["fields"]["note"]["known"], json!(false));

    let backfilled = run_json(
        &runtime,
        &[
            "rights",
            "backfill",
            "--items",
            &items.to_string(),
            "--batch-id",
            "cli-batch-1",
            "--idempotency-key",
            "p43-backfill-1",
            "--json",
        ],
    );
    assert_eq!(backfilled["batch_id"], json!("cli-batch-1"));
    assert_eq!(backfilled["items"][0]["status"], json!("updated"));
    assert_eq!(
        backfilled["items"][0]["changed_fields"],
        json!(["source_credential"])
    );
    assert_eq!(
        backfilled["items"][0]["skipped_fields"],
        json!(["license_scope"])
    );
    let b_view = run_json(
        &runtime,
        &[
            "rights",
            "get",
            "--asset-id",
            &b,
            "--include-history",
            "--json",
        ],
    );
    assert_eq!(b_view["fields"]["license_scope"]["value"], json!("free"));
    assert_eq!(b_view["fields"]["note"]["value"], json!("b note"));
    let last_history = b_view["history"].as_array().unwrap().last().unwrap();
    assert_eq!(last_history["source"]["policy"], json!("rights_backfill"));
    assert_eq!(last_history["source"]["batch_id"], json!("cli-batch-1"));

    let atomic = run_failure(
        &runtime,
        &[
            "rights",
            "backfill",
            "--items",
            &json!({
                "items": [
                    {
                        "asset_id": a,
                        "updates": { "responsible_party": { "known": true, "value": "carol" } }
                    },
                    {
                        "asset_id": "missing-asset",
                        "updates": { "note": { "known": true, "value": "nope" } }
                    }
                ]
            })
            .to_string(),
            "--atomic",
            "--json",
        ],
    );
    let text = stderr_text(&atomic);
    assert!(text.contains("conflict"), "{text}");
    assert!(text.contains("atomic_batch_aborted"), "{text}");
    let a_after_atomic = run_json(&runtime, &["rights", "get", "--asset-id", &a, "--json"]);
    assert_eq!(a_after_atomic["revision"], json!(3));
    assert_eq!(
        a_after_atomic["fields"]["responsible_party"]["known"],
        json!(true)
    );

    // Revert a field to an explicit unknown state at an earlier revision.
    let cleared = run_json(
        &runtime,
        &[
            "rights",
            "revise",
            "--asset-id",
            &a,
            "--expected-revision",
            "3",
            "--updates",
            r#"{"note":{"known":false}}"#,
            "--json",
        ],
    );
    assert_eq!(cleared["revision"], json!(4));
    assert_eq!(cleared["fields"]["note"]["known"], json!(false));
    let reverted = run_json(
        &runtime,
        &[
            "rights",
            "revert",
            "--asset-id",
            &a,
            "--expected-revision",
            "4",
            "--to-revision",
            "2",
            "--fields",
            "note",
            "--reason",
            "restore note",
            "--idempotency-key",
            "p43-revert-1",
            "--json",
        ],
    );
    assert_eq!(reverted["revision"], json!(5));
    assert_eq!(reverted["fields"]["note"]["value"], json!("cli note"));
    assert_eq!(reverted["fields"]["license_scope"]["value"], json!("owned"));
    assert_eq!(reverted["status"], json!("valid"));
    let stale_revert = run_failure(
        &runtime,
        &[
            "rights",
            "revert",
            "--asset-id",
            &a,
            "--expected-revision",
            "4",
            "--to-revision",
            "2",
            "--json",
        ],
    );
    assert!(stderr_text(&stale_revert).contains("stale_revision"));

    // CLI search passes rights filters through to Core.
    let search = run_json(
        &runtime,
        &[
            "search",
            "--filters",
            r#"{"rights_status":"valid","rights_review_status":"accepted"}"#,
            "--json",
        ],
    );
    let ids: Vec<&str> = search["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["asset_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![a.as_str()]);
    let free_search = run_json(
        &runtime,
        &[
            "search",
            "--filters",
            r#"{"rights_license_scope":"free"}"#,
            "--json",
        ],
    );
    let free_ids: Vec<&str> = free_search["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["asset_id"].as_str().unwrap())
        .collect();
    assert_eq!(free_ids, vec![b.as_str()]);
}

#[test]
fn access_rule_set_list_get_delete_and_errors() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let (a, _) = seed_assets(&runtime, tmp.path());

    let rule = json!({
        "principal_kind": "ai",
        "principal_id": "cli-agent",
        "effect": "allow",
        "resource_scope": "asset_ids",
        "asset_ids": [a.clone()],
        "field_scope": "names",
        "fields": ["license_scope"],
        "collection_scope": "all"
    });
    let created = run_json(
        &runtime,
        &[
            "access-rule",
            "set",
            "--rule",
            &rule.to_string(),
            "--idempotency-key",
            "p43-rule-1",
            "--json",
        ],
    );
    assert_eq!(created["created"], json!(true));
    let rule_id = created["rule"]["rule_id"].as_str().unwrap().to_string();
    assert_eq!(created["rule"]["revision"], json!(1));
    assert_eq!(created["rule"]["principal_id"], json!("cli-agent"));
    assert!(created["access_generation"].as_u64().unwrap() >= 1);

    let replay = run_json(
        &runtime,
        &[
            "access-rule",
            "set",
            "--rule",
            &rule.to_string(),
            "--idempotency-key",
            "p43-rule-1",
            "--json",
        ],
    );
    assert_eq!(replay["rule"]["rule_id"], json!(rule_id));
    assert_eq!(replay["rule"]["revision"], json!(1));

    let reuse = run_failure(
        &runtime,
        &[
            "access-rule",
            "set",
            "--rule",
            &json!({
                "principal_kind": "ai",
                "principal_id": "cli-agent",
                "effect": "deny",
                "resource_scope": "all",
                "field_scope": "all",
                "collection_scope": "all"
            })
            .to_string(),
            "--idempotency-key",
            "p43-rule-1",
            "--json",
        ],
    );
    assert!(stderr_text(&reuse).contains("conflict"));

    // Validation errors: unknown field name and invalid scope combination.
    let bad_field = run_failure(
        &runtime,
        &[
            "access-rule",
            "set",
            "--rule",
            &json!({
                "principal_kind": "ai",
                "principal_id": "cli-agent",
                "effect": "allow",
                "resource_scope": "all",
                "field_scope": "names",
                "fields": ["not_a_field"],
                "collection_scope": "all"
            })
            .to_string(),
            "--json",
        ],
    );
    assert!(stderr_text(&bad_field).contains("unknown_field"));
    let bad_scope = run_failure(
        &runtime,
        &[
            "access-rule",
            "set",
            "--rule",
            &json!({
                "principal_kind": "ai",
                "principal_id": "cli-agent",
                "effect": "allow",
                "resource_scope": "all",
                "asset_ids": [a.clone()],
                "field_scope": "all",
                "collection_scope": "all"
            })
            .to_string(),
            "--json",
        ],
    );
    assert!(stderr_text(&bad_scope).contains("invalid_request"));

    // List/get, including principal filters and client-side limit.
    let listed = run_json(
        &runtime,
        &[
            "access-rule",
            "list",
            "--principal-kind",
            "ai",
            "--principal-id",
            "cli-agent",
            "--json",
        ],
    );
    assert_eq!(listed["rules"].as_array().unwrap().len(), 1);
    assert_eq!(listed["rules"][0]["rule_id"], json!(rule_id));
    assert!(listed["access_generation"].as_u64().unwrap() >= 1);
    let no_rules = run_json(
        &runtime,
        &["access-rule", "list", "--principal-id", "other", "--json"],
    );
    assert!(no_rules["rules"].as_array().unwrap().is_empty());
    let limited = run_json(&runtime, &["access-rule", "list", "--limit", "0", "--json"]);
    assert!(limited["rules"].as_array().unwrap().is_empty());
    let got = run_json(
        &runtime,
        &["access-rule", "get", "--rule-id", &rule_id, "--json"],
    );
    assert_eq!(got["rule_id"], json!(rule_id));
    let missing = run_failure(
        &runtime,
        &[
            "access-rule",
            "get",
            "--rule-id",
            "018f4c2a-0000-7000-8000-0000000000ff",
            "--json",
        ],
    );
    assert!(stderr_text(&missing).contains("not_found"));

    // Update requires expected_revision; stale and missing revisions fail.
    let updated_rule = json!({
        "rule_id": rule_id.clone(),
        "principal_kind": "ai",
        "principal_id": "cli-agent",
        "effect": "allow",
        "resource_scope": "placement_prefix",
        "placement_prefix": "/team",
        "field_scope": "all",
        "collection_scope": "all"
    });
    let rule_file = tmp.path().join("rule-update.json");
    fs::write(&rule_file, serde_json::to_vec(&updated_rule).unwrap()).unwrap();
    let missing_expected = run_failure(
        &runtime,
        &[
            "access-rule",
            "set",
            "--rule",
            rule_file.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(stderr_text(&missing_expected).contains("missing_field"));
    let stale = run_failure(
        &runtime,
        &[
            "access-rule",
            "set",
            "--rule",
            rule_file.to_str().unwrap(),
            "--expected-revision",
            "7",
            "--json",
        ],
    );
    assert!(stderr_text(&stale).contains("stale_revision"));
    let updated = run_json(
        &runtime,
        &[
            "access-rule",
            "set",
            "--rule",
            rule_file.to_str().unwrap(),
            "--expected-revision",
            "1",
            "--json",
        ],
    );
    assert_eq!(updated["created"], json!(false));
    assert_eq!(updated["rule"]["revision"], json!(2));
    assert_eq!(updated["rule"]["resource_scope"], json!("placement_prefix"));
    assert_eq!(updated["rule"]["placement_prefix"], json!("/team"));
    assert!(updated["rule"].get("asset_ids").is_none());

    // Human view prints stable labels without internal paths.
    let human = run_shiori(&runtime, &["access-rule", "get", "--rule-id", &rule_id]);
    assert!(human.status.success());
    let human_text = String::from_utf8_lossy(&human.stdout);
    assert!(
        human_text.contains("placement_prefix: /team"),
        "{human_text}"
    );
    assert!(human_text.contains("field_scope: all"), "{human_text}");

    // Delete with stale revision fails, then succeeds and disappears.
    let stale_delete = run_failure(
        &runtime,
        &[
            "access-rule",
            "delete",
            "--rule-id",
            &rule_id,
            "--expected-revision",
            "1",
            "--json",
        ],
    );
    assert!(stderr_text(&stale_delete).contains("stale_revision"));
    let deleted = run_json(
        &runtime,
        &[
            "access-rule",
            "delete",
            "--rule-id",
            &rule_id,
            "--expected-revision",
            "2",
            "--idempotency-key",
            "p43-rule-delete-1",
            "--json",
        ],
    );
    assert_eq!(deleted["deleted"], json!(true));
    assert_eq!(deleted["rule_id"], json!(rule_id));
    let delete_replay = run_json(
        &runtime,
        &[
            "access-rule",
            "delete",
            "--rule-id",
            &rule_id,
            "--expected-revision",
            "2",
            "--idempotency-key",
            "p43-rule-delete-1",
            "--json",
        ],
    );
    assert_eq!(delete_replay["deleted"], json!(true));
    let gone = run_failure(
        &runtime,
        &["access-rule", "get", "--rule-id", &rule_id, "--json"],
    );
    assert!(stderr_text(&gone).contains("not_found"));
    let delete_missing = run_failure(
        &runtime,
        &[
            "access-rule",
            "delete",
            "--rule-id",
            "018f4c2a-0000-7000-8000-0000000000ff",
            "--json",
        ],
    );
    assert!(stderr_text(&delete_missing).contains("not_found"));
}
