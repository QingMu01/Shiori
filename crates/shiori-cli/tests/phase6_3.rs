//! Phase 6.3 CLI + Core API end-to-end tests: event long polling, three-way
//! metadata merge, frame-structure merge and conflict decision records.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;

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

fn run_shiori_raw(runtime: &Path, args: &[&str]) -> Output {
    Command::new(shiori_bin())
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin())
        .output()
        .expect("run shiori")
}

fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    run_shiori_raw(runtime, args)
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

fn failure_text(runtime: &Path, args: &[&str]) -> (i32, String) {
    let output = run_shiori(runtime, args);
    assert!(
        !output.status.success(),
        "expected command to fail: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let code = output.status.code().unwrap_or(-1);
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stdout));
    (code, text)
}

struct Core {
    runtime: PathBuf,
    stopped: bool,
}

impl Core {
    fn start(base: &Path, name: &str) -> Self {
        let library = base.join(name).join("library");
        let runtime = base.join(name).join("runtime");
        let library_str = library.to_string_lossy().into_owned();
        let output = run_shiori_raw(
            &runtime,
            &["core", "start", "--library", &library_str, "--json"],
        );
        let started = parse_json(&output);
        assert_eq!(started["started"], json!(true), "{started}");
        let _ = library;
        Self {
            runtime,
            stopped: false,
        }
    }

    fn stop(&mut self) {
        if !self.stopped {
            let runtime = self.runtime.to_string_lossy().into_owned();
            let _ = run_shiori_raw(&self.runtime, &["core", "stop", "--json"]);
            let _ = runtime;
            self.stopped = true;
        }
    }

    fn admin(&self) -> ApiClient {
        ApiClient::connect_admin(&self.runtime).expect("admin client")
    }

    fn run_json(&self, args: &[&str]) -> Value {
        run_json(&self.runtime, args)
    }

    fn failure(&self, args: &[&str]) -> (i32, String) {
        failure_text(&self.runtime, args)
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.stop();
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

fn make_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            let value = (x as u8 * 17)
                .wrapping_add(y as u8 * 23)
                .wrapping_add(seed.wrapping_mul(31));
            raw.push(value);
            raw.push(value.wrapping_add(seed));
            raw.push(128);
            raw.push(255);
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let mut offset = 0usize;
    while offset < raw.len() {
        let end = (offset + 65535).min(raw.len());
        let slice = &raw[offset..end];
        zlib.push(if end == raw.len() { 1 } else { 0 });
        let len = u16::try_from(slice.len()).expect("chunk fits");
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(slice);
        offset = end;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(png_chunk(b"IHDR", &ihdr));
    out.extend(png_chunk(b"IDAT", &zlib));
    out.extend(png_chunk(b"IEND", &[]));
    out
}

fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write sample");
}

fn grid_spec(fps: f64) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: 2,
            rows: 1,
            origin: [0, 0],
            cell: [8, 8],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: vec!["f00".to_string(), "f01".to_string()],
            fps: Some(fps),
            frame_durations_ms: None,
            loop_play: true,
            pivot: None,
        }]),
    }
}

fn add_root(core: &Core, root_path: &Path) -> String {
    core.admin()
        .admin_import_root_add(
            &AddImportRootParams {
                path: root_path.to_string_lossy().into_owned(),
                label: Some("phase6-3".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

struct Imported {
    asset_id: String,
    version_id: String,
}

fn import_asset(
    core: &Core,
    root_id: &str,
    source: &str,
    title: &str,
    frame_structure: Option<FrameStructureSpec>,
) -> Imported {
    let mut admin = core.admin();
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![ImportManifestItem {
                        source: source.to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some(title.to_string()),
                            summary: Some(format!("{title} summary")),
                            tags: vec!["orig".to_string()],
                            ..MetadataFields::default()
                        }),
                        placement: None,
                        frame_structure,
                    }],
                },
                preview_options: None,
            },
            None,
        )
        .expect("plan import");
    assert_eq!(plan.failure_count, 0, "{plan:?}");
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
            .expect("job get");
        if job.status.is_terminal() {
            break job;
        }
        if Instant::now() >= deadline {
            panic!("import job did not finish: {job:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit result");
    };
    let item = result.items.first().expect("import item");
    Imported {
        asset_id: item.asset_id.clone().expect("asset id"),
        version_id: item.version_id.clone().expect("version id"),
    }
}

fn asset_revision(core: &Core, asset_id: &str) -> u64 {
    let result = core
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset get");
    result.items[0]
        .asset
        .as_ref()
        .expect("asset")
        .metadata_revision
}

fn asset_view(core: &Core, asset_id: &str) -> AssetView {
    let result = core
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset get");
    result.items[0].asset.clone().expect("asset")
}

fn issue_data(
    core: &Core,
    kind: PrincipalKind,
    principal_id: &str,
    tier: CapabilityTier,
    adapter: &str,
) -> (String, String, ApiClient) {
    let mut admin = core.admin();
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
    let client = ApiClient::connect_data(&core.runtime, issued.token.clone()).expect("data client");
    (issued.session.session_id, issued.token, client)
}

fn set_title(client: &mut ApiClient, asset_id: &str, expected: u64, title: &str) {
    client
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.to_string(),
                    expected_metadata_revision: expected,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some(title.to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update title");
}

fn latest_seq(core: &Core) -> u64 {
    core.admin()
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("events read")
        .latest_seq
}

#[test]
fn events_watch_returns_times_out_and_wakes_on_other_session_writes() {
    let base = std::env::temp_dir().join(format!(
        "shiori-cli-phase6-3-events-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&base);
    let core = Core::start(&base, "core");
    let root = base.join("samples");
    write_file(&root, "a.png", &make_png(16, 8, 1));
    let root_id = add_root(&core, &root);
    let imported = import_asset(&core, &root_id, "a.png", "watch-title", None);

    // Immediate page with events.
    let immediate = core.run_json(&[
        "events",
        "watch",
        "--after-seq",
        "0",
        "--timeout-ms",
        "0",
        "--json",
    ]);
    assert_eq!(immediate["timed_out"], json!(false));
    assert!(!immediate["events"].as_array().unwrap().is_empty());
    assert_eq!(immediate["stream_epoch"], json!(0));
    assert_eq!(immediate["gap"], json!(false));
    assert!(immediate["latest_seq"].as_u64().unwrap() >= 1);

    // Text output is stable and includes the fields scripts parse.
    let text = run_shiori(
        &core.runtime,
        &["events", "watch", "--after-seq", "0", "--timeout-ms", "0"],
    );
    assert!(text.status.success());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("event_type=asset.created"), "{stdout}");
    for key in [
        "next_seq=",
        "latest_seq=",
        "stream_epoch=",
        "has_more=",
        "gap=",
        "timed_out=false",
    ] {
        assert!(stdout.contains(key), "missing {key} in {stdout}");
    }

    let (session_id, _token, mut writer) = issue_data(
        &core,
        PrincipalKind::Ai,
        "watch-ai",
        CapabilityTier::MetadataWrite,
        "watch-adapter",
    );

    // Zero timeout without new events returns an empty timed_out page.
    let tail = latest_seq(&core);
    let timeout_zero = core.run_json(&[
        "events",
        "watch",
        "--after-seq",
        &tail.to_string(),
        "--timeout-ms",
        "0",
        "--json",
    ]);
    assert_eq!(timeout_zero["timed_out"], json!(true));
    assert!(timeout_zero["events"].as_array().unwrap().is_empty());
    assert_eq!(timeout_zero["next_seq"], json!(tail));
    assert_eq!(timeout_zero["latest_seq"], json!(tail));
    assert_eq!(timeout_zero["has_more"], json!(false));

    // Waiting times out after the requested delay.
    let started = Instant::now();
    let waited = core.run_json(&[
        "events",
        "watch",
        "--after-seq",
        &tail.to_string(),
        "--timeout-ms",
        "150",
        "--json",
    ]);
    let elapsed = started.elapsed();
    assert_eq!(waited["timed_out"], json!(true));
    assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(4), "{elapsed:?}");

    // Another session's write wakes the long poll and carries actor + diff.
    let child = Command::new(shiori_bin())
        .arg("--runtime-dir")
        .arg(&core.runtime)
        .args([
            "events",
            "watch",
            "--after-seq",
            &tail.to_string(),
            "--timeout-ms",
            "5000",
            "--json",
        ])
        .env("SHIORI_CORE_BIN", core_bin())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn watch");
    let started = Instant::now();
    std::thread::sleep(Duration::from_millis(150));
    set_title(&mut writer, &imported.asset_id, 1, "watch title");
    let output = child.wait_with_output().expect("watch output");
    let woke = parse_json(&output);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "watch did not wake promptly"
    );
    assert_eq!(woke["timed_out"], json!(false));
    assert_eq!(woke["stream_epoch"], json!(0));
    let event = woke["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["event_type"] == "asset.metadata_updated")
        .expect("metadata event");
    assert_eq!(event["data"]["asset_id"], json!(imported.asset_id));
    assert_eq!(event["data"]["changed_fields"], json!(["title"]));
    assert_eq!(event["data"]["metadata_revision"], json!(2));
    assert_eq!(event["data"]["previous_revision"], json!(1));
    assert_eq!(event["data"]["actor"]["principal_kind"], json!("ai"));
    assert_eq!(event["data"]["actor"]["principal_id"], json!("watch-ai"));
    assert_eq!(event["data"]["actor"]["session_id"], json!(session_id));
    assert_eq!(event["data"]["actor"]["adapter"], json!("watch-adapter"));
    let wake_seq = woke["next_seq"].as_u64().unwrap();
    assert!(wake_seq > tail);

    // Reconnecting with the same cursor does not replay events.
    let again = core.run_json(&[
        "events",
        "watch",
        "--after-seq",
        &wake_seq.to_string(),
        "--timeout-ms",
        "0",
        "--json",
    ]);
    assert_eq!(again["timed_out"], json!(true));
    assert!(again["events"].as_array().unwrap().is_empty());

    // Pagination by limit does not repeat or lose sequence numbers.
    let paged = core.run_json(&[
        "events",
        "watch",
        "--after-seq",
        "0",
        "--limit",
        "1",
        "--timeout-ms",
        "0",
        "--json",
    ]);
    assert_eq!(paged["events"].as_array().unwrap().len(), 1);
    assert_eq!(paged["events"][0]["seq"], json!(1));
    assert_eq!(paged["has_more"], json!(true));
    assert_eq!(paged["next_seq"], json!(1));

    // Invalid bounds are rejected with a non-zero exit.
    let (code, text) = core.failure(&["events", "watch", "--limit", "0", "--json"]);
    assert_ne!(code, 0);
    assert!(
        text.contains("invalid_request") || text.contains("out_of_range"),
        "{text}"
    );
    let (code, text) = core.failure(&["events", "watch", "--timeout-ms", "30001", "--json"]);
    assert_ne!(code, 0);
    assert!(
        text.contains("invalid_request") || text.contains("out_of_range"),
        "{text}"
    );
    let (code, _text) = core.failure(&["events", "watch", "--after-seq", "-1"]);
    assert_eq!(code, 2);

    drop(core);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn merge_metadata_conflicts_choices_dry_run_idempotency_and_acl() {
    let base = std::env::temp_dir().join(format!(
        "shiori-cli-phase6-3-merge-meta-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&base);
    let core = Core::start(&base, "core");
    let root = base.join("samples");
    write_file(&root, "art.png", &make_png(16, 8, 2));
    write_file(&root, "hidden.png", &make_png(16, 8, 3));
    let root_id = add_root(&core, &root);
    let asset = import_asset(&core, &root_id, "art.png", "base title", None);
    let hidden = import_asset(&core, &root_id, "hidden.png", "hidden asset", None);
    let (_h1, _h1_token, mut h1) = issue_data(
        &core,
        PrincipalKind::Human,
        "merge-h1",
        CapabilityTier::MetadataWrite,
        "h1",
    );

    // H1 advances the asset to revision 2.
    set_title(&mut h1, &asset.asset_id, 1, "A title");
    assert_eq!(asset_revision(&core, &asset.asset_id), 2);

    // Unresolved conflict: exit 0, structured needs_resolution, no write.
    let unresolved = core.run_json(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "1",
        "--expected-revision",
        "2",
        "--patch",
        r#"{"title":"B title"}"#,
        "--json",
    ]);
    assert_eq!(unresolved["status"], json!("needs_resolution"));
    assert_eq!(unresolved["dry_run"], json!(false));
    assert_eq!(unresolved["conflicts"][0]["field"], json!("title"));
    assert_eq!(unresolved["conflicts"][0]["base"], json!("base title"));
    assert_eq!(unresolved["conflicts"][0]["local"], json!("B title"));
    assert_eq!(unresolved["conflicts"][0]["current"], json!("A title"));
    assert_eq!(unresolved["applied_fields"], json!([]));
    assert_eq!(unresolved["decisions"], json!([]));
    assert_eq!(unresolved["revision"], json!(2));
    assert_eq!(asset_revision(&core, &asset.asset_id), 2);

    // The human-readable output documents the same conflict.
    let text = run_shiori(
        &core.runtime,
        &[
            "asset",
            "merge-metadata",
            "--asset-id",
            &asset.asset_id,
            "--base-revision",
            "1",
            "--expected-revision",
            "2",
            "--patch",
            r#"{"title":"B title"}"#,
        ],
    );
    assert!(text.status.success());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("Status: needs_resolution"), "{stdout}");
    assert!(stdout.contains("Conflicts: 1"), "{stdout}");
    assert!(stdout.contains("base=\"base title\""), "{stdout}");
    assert!(stdout.contains("local=\"B title\""), "{stdout}");
    assert!(stdout.contains("current=\"A title\""), "{stdout}");

    // Choices file, dry_run previews without writing; revision stays 2.
    let choices_path = base.join("choices-local.json");
    fs::write(&choices_path, r#"[{"field":"title","decision":"local"}]"#).expect("write choices");
    let dry = core.run_json(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "1",
        "--expected-revision",
        "2",
        "--patch",
        r#"{"title":"B title"}"#,
        "--choices",
        choices_path.to_str().unwrap(),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(dry["status"], json!("would_merge"));
    assert_eq!(dry["dry_run"], json!(true));
    assert_eq!(dry["applied_fields"], json!(["title"]));
    assert_eq!(dry["decisions"][0]["decision"], json!("local"));
    assert_eq!(dry["decisions"][0]["chosen_value"], json!("B title"));
    assert_eq!(dry["revision"], json!(2));
    assert_eq!(asset_revision(&core, &asset.asset_id), 2);

    // Formal merge writes revision 3 and records the decision.
    let merged = core.run_json(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "1",
        "--expected-revision",
        "2",
        "--patch",
        r#"{"title":"B title"}"#,
        "--choices",
        choices_path.to_str().unwrap(),
        "--idempotency-key",
        "cli-merge-local",
        "--json",
    ]);
    assert_eq!(merged["status"], json!("merged"));
    assert_eq!(merged["revision"], json!(3));
    assert_eq!(merged["applied_fields"], json!(["title"]));
    assert_eq!(merged["decisions"][0]["field"], json!("title"));
    assert_eq!(merged["decisions"][0]["decision"], json!("local"));
    assert_eq!(merged["decisions"][0]["chosen_value"], json!("B title"));
    assert_eq!(merged["metadata"]["revision"], json!(3));
    assert_eq!(merged["metadata"]["fields"]["title"], json!("B title"));
    assert_eq!(merged["metadata"]["fields"]["tags"], json!(["orig"]));
    assert_eq!(asset_revision(&core, &asset.asset_id), 3);

    // Idempotent replay returns the original response without a new revision.
    let replay = core.run_json(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "1",
        "--expected-revision",
        "2",
        "--patch",
        r#"{"title":"B title"}"#,
        "--choices",
        choices_path.to_str().unwrap(),
        "--idempotency-key",
        "cli-merge-local",
        "--json",
    ]);
    assert_eq!(replay, merged);
    assert_eq!(asset_revision(&core, &asset.asset_id), 3);

    // Same key with different params is rejected, and stale/missing bases fail.
    let (code, text) = core.failure(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "1",
        "--expected-revision",
        "2",
        "--patch",
        r#"{"title":"different"}"#,
        "--choices",
        choices_path.to_str().unwrap(),
        "--idempotency-key",
        "cli-merge-local",
        "--json",
    ]);
    assert_ne!(code, 0);
    assert!(text.contains("conflict"), "{text}");
    let (code, text) = core.failure(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "1",
        "--expected-revision",
        "2",
        "--patch",
        r#"{"summary":"x"}"#,
        "--json",
    ]);
    assert_ne!(code, 0);
    assert!(text.contains("stale_revision"), "{text}");
    // The stale error must not echo the current authoritative metadata body.
    assert!(!text.contains("B title"), "{text}");
    let (code, text) = core.failure(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "99",
        "--expected-revision",
        "3",
        "--patch",
        r#"{"summary":"x"}"#,
        "--json",
    ]);
    assert_ne!(code, 0);
    assert!(text.contains("invalid_base_revision"), "{text}");
    let bad = run_shiori(
        &core.runtime,
        &[
            "asset",
            "merge-metadata",
            "--asset-id",
            &asset.asset_id,
            "--base-revision",
            "1",
            "--expected-revision",
            "3",
            "--patch",
            "not-json",
            "--json",
        ],
    );
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        stderr.contains("failed to read patch") || stderr.contains("not valid JSON"),
        "{stderr}"
    );
    let bad = run_shiori(
        &core.runtime,
        &[
            "asset",
            "merge-metadata",
            "--asset-id",
            &asset.asset_id,
            "--base-revision",
            "1",
            "--expected-revision",
            "3",
            "--patch",
            "[]",
            "--json",
        ],
    );
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("JSON object"));

    // Choices on non-conflicting fields and invalid manual JSON/type are rejected.
    let valid_patch = r#"{"summary":"local summary"}"#;
    let (code, text) = core.failure(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "3",
        "--expected-revision",
        "3",
        "--patch",
        valid_patch,
        "--choices",
        r#"[{"field":"title","decision":"local"}]"#,
        "--json",
    ]);
    assert_ne!(code, 0);
    assert!(text.contains("field_not_conflicting"), "{text}");
    assert!(!text.contains("B title"), "{text}");

    // current selection keeps the authoritative conflict value.
    set_title(&mut h1, &asset.asset_id, 3, "A2");
    let current = core.run_json(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "3",
        "--expected-revision",
        "4",
        "--patch",
        r#"{"title":"B2","series":"local-series"}"#,
        "--choices",
        r#"[{"field":"title","decision":"current"}]"#,
        "--json",
    ]);
    assert_eq!(current["status"], json!("merged"));
    assert_eq!(current["revision"], json!(5));
    assert_eq!(current["applied_fields"], json!(["series"]));
    assert_eq!(current["metadata"]["fields"]["title"], json!("A2"));
    assert_eq!(
        current["metadata"]["fields"]["series"],
        json!("local-series")
    );
    assert_eq!(current["decisions"][0]["decision"], json!("current"));
    assert_eq!(current["decisions"][0]["chosen_value"], json!("A2"));

    // manual selection writes the caller's validated value.
    set_title(&mut h1, &asset.asset_id, 5, "A3");
    let manual = core.run_json(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &asset.asset_id,
        "--base-revision",
        "5",
        "--expected-revision",
        "6",
        "--patch",
        r#"{"title":"B3"}"#,
        "--choices",
        r#"[{"field":"title","decision":"manual","value":"Merged title"}]"#,
        "--json",
    ]);
    assert_eq!(manual["status"], json!("merged"));
    assert_eq!(manual["revision"], json!(7));
    assert_eq!(manual["metadata"]["fields"]["title"], json!("Merged title"));
    assert_eq!(manual["decisions"][0]["decision"], json!("manual"));
    assert_eq!(
        manual["decisions"][0]["chosen_value"],
        json!("Merged title")
    );

    // Hidden asset and hidden field ACL are enforced by Core without leaking values.
    let (_ai_session, _ai_token, mut ai) = issue_data(
        &core,
        PrincipalKind::Ai,
        "merge-ai-cli",
        CapabilityTier::MetadataWrite,
        "ai-cli",
    );
    let mut admin = core.admin();
    admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-ai-cli".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset.asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow asset");
    admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "merge-ai-cli".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset.asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["notes".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny notes");
    let merge_params =
        |asset_id: &str, base: u64, expected: u64, patch: Value| MetadataMergeParams {
            asset_id: asset_id.to_string(),
            base_revision: base,
            expected_revision: expected,
            patch: serde_json::from_value(patch).expect("patch"),
            choices: None,
            approval_id: None,
            dry_run: None,
        };
    let hidden_error = ai
        .assets_merge_metadata(
            &merge_params(&hidden.asset_id, 1, 1, json!({"summary": "x"})),
            None,
        )
        .expect_err("hidden asset");
    let ClientError::Api(hidden_error) = hidden_error else {
        panic!("expected API error");
    };
    assert_eq!(hidden_error.code, ErrorCode::NotFound);
    assert!(!hidden_error.to_string().contains("hidden asset"));
    let field_error = ai
        .assets_merge_metadata(
            &merge_params(&asset.asset_id, 7, 7, json!({"notes": "x"})),
            None,
        )
        .expect_err("hidden field");
    let ClientError::Api(field_error) = field_error else {
        panic!("expected API error");
    };
    assert_eq!(field_error.code, ErrorCode::OutOfScope);
    assert_eq!(
        field_error.details.get("reason").and_then(Value::as_str),
        Some("field_out_of_scope")
    );
    assert!(!field_error.to_string().contains("B title"));
    let filtered = ai
        .assets_merge_metadata(
            &merge_params(&asset.asset_id, 7, 7, json!({"category": "acl-cat"})),
            Some("cli-acl-key"),
        )
        .expect("filtered merge");
    assert_eq!(filtered.status, MetadataMergeStatus::Merged);
    assert_eq!(filtered.revision, Some(8));
    let metadata = filtered.metadata.as_ref().expect("metadata");
    assert!(metadata.fields.notes.is_none());
    assert!(!metadata.field_sources.contains_key("notes"));

    // The CLI decision list exposes the recorded metadata decisions.
    let listed = core.run_json(&[
        "conflict-decisions",
        "list",
        "--asset-id",
        &asset.asset_id,
        "--kind",
        "metadata",
        "--limit",
        "200",
        "--json",
    ]);
    let decisions = listed["decisions"].as_array().unwrap();
    assert!(decisions.len() >= 4);
    assert!(decisions.iter().all(|decision| {
        decision["kind"] == "metadata" && decision["asset_id"] == json!(asset.asset_id)
    }));
    let local_decision = decisions
        .iter()
        .find(|decision| decision["expected_ref"] == "2" && decision["result_ref"] == "3")
        .expect("local decision");
    assert_eq!(local_decision["base_ref"], "1");
    assert_eq!(local_decision["choices"][0]["decision"], "local");
    assert_eq!(local_decision["choices"][0]["base"], "base title");
    assert_eq!(local_decision["choices"][0]["local"], "B title");
    assert_eq!(local_decision["choices"][0]["current"], "A title");
    assert_eq!(local_decision["choices"][0]["final"], "B title");
    let text = run_shiori(
        &core.runtime,
        &[
            "conflict-decisions",
            "list",
            "--asset-id",
            &asset.asset_id,
            "--kind",
            "metadata",
        ],
    );
    assert!(text.status.success());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("decision_id="), "{stdout}");
    assert!(stdout.contains("kind=metadata"), "{stdout}");
    assert!(stdout.contains("has_more="), "{stdout}");

    drop(core);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn merge_frame_structure_dry_run_versions_stale_and_decisions() {
    let base = std::env::temp_dir().join(format!(
        "shiori-cli-phase6-3-merge-frame-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&base);
    let core = Core::start(&base, "core");
    let root = base.join("samples");
    write_file(&root, "frames.png", &make_png(16, 8, 4));
    let root_id = add_root(&core, &root);
    let imported = import_asset(
        &core,
        &root_id,
        "frames.png",
        "frame-title",
        Some(grid_spec(8.0)),
    );
    let v1 = imported.version_id.clone();
    assert_eq!(
        asset_view(&core, &imported.asset_id).version.version_number,
        1
    );

    let fps12 = serde_json::to_string(&grid_spec(12.0)).unwrap();
    let fps24 = serde_json::to_string(&grid_spec(24.0)).unwrap();

    // dry_run reports would_merge with summary/diff and creates no version.
    let dry = core.run_json(&[
        "asset",
        "merge-frame-structure",
        "--asset-id",
        &imported.asset_id,
        "--base-version-id",
        &v1,
        "--expected-version-id",
        &v1,
        "--frame-structure",
        &fps12,
        "--choices",
        r#"[{"field":"fps","decision":"manual","value":12}]"#,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(dry["status"], json!("would_merge"));
    assert_eq!(dry["dry_run"], json!(true));
    assert!(dry.get("version_id").is_none());
    assert!(dry.get("version_number").is_none());
    assert_eq!(dry["summary"]["fps"], json!(12.0));
    assert_eq!(dry["diff"]["changed"], json!(true));
    assert_eq!(
        dry["diff"]["sequences_changed"][0]["fields"],
        json!(["fps"])
    );
    assert_eq!(dry["decisions"][0]["field"], json!("fps"));
    assert_eq!(dry["decisions"][0]["decision"], json!("manual"));
    assert_eq!(dry["decisions"][0]["value"], json!(12));
    assert_eq!(asset_view(&core, &imported.asset_id).current_version_id, v1);

    // Formal merge creates version 2 and records the decision.
    let merged = core.run_json(&[
        "asset",
        "merge-frame-structure",
        "--asset-id",
        &imported.asset_id,
        "--base-version-id",
        &v1,
        "--expected-version-id",
        &v1,
        "--frame-structure",
        &fps12,
        "--choices",
        r#"[{"field":"fps","decision":"manual","value":12}]"#,
        "--idempotency-key",
        "cli-frame-merge-1",
        "--json",
    ]);
    assert_eq!(merged["status"], json!("merged"));
    let v2 = merged["version_id"].as_str().expect("v2").to_string();
    assert_ne!(v2, v1);
    assert_eq!(merged["version_number"], json!(2));
    assert_eq!(merged["summary"]["fps"], json!(12.0));
    assert_eq!(merged["diff"]["changed"], json!(true));
    let view = asset_view(&core, &imported.asset_id);
    assert_eq!(view.current_version_id, v2);
    assert_eq!(view.version.version_number, 2);
    assert_eq!(view.version.origin, VersionOrigin::StructureUpdate);
    assert_eq!(view.version.sequences[0].fps, Some(12.0));

    // Idempotent replay returns the same version.
    let replay = core.run_json(&[
        "asset",
        "merge-frame-structure",
        "--asset-id",
        &imported.asset_id,
        "--base-version-id",
        &v1,
        "--expected-version-id",
        &v1,
        "--frame-structure",
        &fps12,
        "--choices",
        r#"[{"field":"fps","decision":"manual","value":12}]"#,
        "--idempotency-key",
        "cli-frame-merge-1",
        "--json",
    ]);
    assert_eq!(replay, merged);
    assert_eq!(asset_view(&core, &imported.asset_id).current_version_id, v2);

    // A concurrent writer still expecting v1 gets stale_version.
    let (code, text) = core.failure(&[
        "asset",
        "merge-frame-structure",
        "--asset-id",
        &imported.asset_id,
        "--base-version-id",
        &v1,
        "--expected-version-id",
        &v1,
        "--frame-structure",
        &fps24,
        "--json",
    ]);
    assert_ne!(code, 0);
    assert!(text.contains("stale_version"), "{text}");
    assert_eq!(asset_view(&core, &imported.asset_id).current_version_id, v2);

    // The stale writer re-reads v2 and merges from historical baseline v1 to v3.
    let resolved = core.run_json(&[
        "asset",
        "merge-frame-structure",
        "--asset-id",
        &imported.asset_id,
        "--base-version-id",
        &v1,
        "--expected-version-id",
        &v2,
        "--frame-structure",
        &fps24,
        "--json",
    ]);
    assert_eq!(resolved["status"], json!("merged"));
    let v3 = resolved["version_id"].as_str().expect("v3").to_string();
    assert_eq!(resolved["version_number"], json!(3));
    assert_eq!(resolved["base_version_id"], json!(v1));
    assert_eq!(resolved["expected_version_id"], json!(v2));
    assert_eq!(asset_view(&core, &imported.asset_id).current_version_id, v3);
    assert_eq!(
        asset_view(&core, &imported.asset_id).version.sequences[0].fps,
        Some(24.0)
    );

    // Text output is stable for dry runs.
    let text = run_shiori(
        &core.runtime,
        &[
            "asset",
            "merge-frame-structure",
            "--asset-id",
            &imported.asset_id,
            "--base-version-id",
            &v3,
            "--expected-version-id",
            &v3,
            "--frame-structure",
            &fps24,
            "--dry-run",
        ],
    );
    assert!(text.status.success());
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("Status: would_no_changes"), "{stdout}");
    assert!(stdout.contains("Dry run: true"), "{stdout}");

    // Same structure returns no_changes and creates no version/decision.
    let no_changes = core.run_json(&[
        "asset",
        "merge-frame-structure",
        "--asset-id",
        &imported.asset_id,
        "--base-version-id",
        &v3,
        "--expected-version-id",
        &v3,
        "--frame-structure",
        &fps24,
        "--json",
    ]);
    assert_eq!(no_changes["status"], json!("no_changes"));
    assert!(no_changes.get("version_id").is_none());
    assert_eq!(asset_view(&core, &imported.asset_id).current_version_id, v3);

    // Invalid baseline is rejected.
    let (code, text) = core.failure(&[
        "asset",
        "merge-frame-structure",
        "--asset-id",
        &imported.asset_id,
        "--base-version-id",
        "not-a-version",
        "--expected-version-id",
        &v3,
        "--frame-structure",
        &fps24,
        "--json",
    ]);
    assert_ne!(code, 0);
    assert!(text.contains("invalid_base_version"), "{text}");

    // Historical versions remain readable.
    let mut admin = core.admin();
    for (version_id, number, fps) in [
        (v1.as_str(), 1u32, 8.0f64),
        (v2.as_str(), 2, 12.0),
        (v3.as_str(), 3, 24.0),
    ] {
        let result = admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: imported.asset_id.clone(),
                    version_id: Some(version_id.to_string()),
                }],
                include_suggestions: None,
            })
            .expect("get historical");
        let asset = result.items[0].asset.as_ref().expect("asset");
        assert_eq!(asset.selected_version_id, version_id);
        assert_eq!(asset.version.version_number, number);
        assert_eq!(asset.version.sequences[0].fps, Some(fps));
    }

    // Decisions were recorded for v2 and v3 only.
    let listed = core.run_json(&[
        "conflict-decisions",
        "list",
        "--asset-id",
        &imported.asset_id,
        "--kind",
        "frame_structure",
        "--limit",
        "200",
        "--json",
    ]);
    let decisions = listed["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 2);
    let results: Vec<&str> = decisions
        .iter()
        .filter_map(|decision| decision["result_ref"].as_str())
        .collect();
    assert!(results.contains(&v2.as_str()));
    assert!(results.contains(&v3.as_str()));
    assert!(decisions.iter().all(|decision| {
        decision["base_ref"] == json!(v1)
            && decision["detail"]["summary"]["fps"].is_number()
            && decision["detail"]["diff"]["changed"] == json!(true)
    }));
    let with_choice = decisions
        .iter()
        .find(|decision| !decision["choices"].as_array().unwrap().is_empty())
        .expect("decision choices");
    assert_eq!(with_choice["choices"][0]["field"], json!("fps"));
    assert_eq!(with_choice["choices"][0]["decision"], json!("manual"));
    assert_eq!(with_choice["choices"][0]["value"], json!(12));

    drop(core);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn conflict_decisions_list_paginates_and_filters() {
    let base = std::env::temp_dir().join(format!(
        "shiori-cli-phase6-3-decisions-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&base);
    let core = Core::start(&base, "core");
    let root = base.join("samples");
    write_file(&root, "a.png", &make_png(16, 8, 5));
    write_file(&root, "b.png", &make_png(16, 8, 6));
    let root_id = add_root(&core, &root);
    let a = import_asset(&core, &root_id, "a.png", "alpha", Some(grid_spec(8.0)));
    let b = import_asset(&core, &root_id, "b.png", "beta", Some(grid_spec(8.0)));
    let (_h, _token, mut h1) = issue_data(
        &core,
        PrincipalKind::Human,
        "decision-human",
        CapabilityTier::FullContentWrite,
        "h1",
    );

    // Two metadata merge decisions on asset A.
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: a.asset_id.clone(),
                expected_metadata_revision: 1,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    title: Some("A1".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("A1");
    let m1 = core.run_json(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &a.asset_id,
        "--base-revision",
        "1",
        "--expected-revision",
        "2",
        "--patch",
        r#"{"title":"local-a"}"#,
        "--choices",
        r#"[{"field":"title","decision":"local"}]"#,
        "--json",
    ]);
    assert_eq!(m1["status"], json!("merged"));
    h1.assets_update_metadata(
        &UpdateMetadataParams {
            dry_run: None,
            atomic: None,
            approval_id: None,
            items: vec![UpdateMetadataItem {
                asset_id: a.asset_id.clone(),
                expected_metadata_revision: 3,
                expected_version: None,
                mode: None,
                patch: MetadataPatch {
                    title: Some("A3".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("A3");
    let m2 = core.run_json(&[
        "asset",
        "merge-metadata",
        "--asset-id",
        &a.asset_id,
        "--base-revision",
        "3",
        "--expected-revision",
        "4",
        "--patch",
        r#"{"title":"local-a3","series":"series-a3"}"#,
        "--choices",
        r#"[{"field":"title","decision":"current"}]"#,
        "--json",
    ]);
    assert_eq!(m2["status"], json!("merged"));
    assert_eq!(m2["applied_fields"], json!(["series"]));

    // One frame structure merge decision on asset B.
    let fps12 = serde_json::to_string(&grid_spec(12.0)).unwrap();
    let f1 = core.run_json(&[
        "asset",
        "merge-frame-structure",
        "--asset-id",
        &b.asset_id,
        "--base-version-id",
        &b.version_id,
        "--expected-version-id",
        &b.version_id,
        "--frame-structure",
        &fps12,
        "--json",
    ]);
    assert_eq!(f1["status"], json!("merged"));

    // Global list with limit 2 paginates by decision_id without duplicates.
    let first = core.run_json(&["conflict-decisions", "list", "--limit", "2", "--json"]);
    let first_ids: Vec<String> = first["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|decision| decision["decision_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(first_ids.len(), 2);
    assert_eq!(first["has_more"], json!(true));
    let cursor = first["next_cursor"].as_str().expect("next cursor");
    let second = core.run_json(&[
        "conflict-decisions",
        "list",
        "--limit",
        "2",
        "--cursor",
        cursor,
        "--json",
    ]);
    let second_ids: Vec<String> = second["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|decision| decision["decision_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(second_ids.len(), 1);
    assert_eq!(second["has_more"], json!(false));
    let mut all = first_ids.clone();
    all.extend(second_ids);
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 3);

    // Filters by asset and kind.
    let metadata_only = core.run_json(&[
        "conflict-decisions",
        "list",
        "--asset-id",
        &a.asset_id,
        "--kind",
        "metadata",
        "--json",
    ]);
    assert_eq!(metadata_only["decisions"].as_array().unwrap().len(), 2);
    assert!(
        metadata_only["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|decision| decision["kind"] == "metadata"
                && decision["asset_id"] == json!(a.asset_id))
    );
    let frame_only = core.run_json(&[
        "conflict-decisions",
        "list",
        "--kind",
        "frame_structure",
        "--json",
    ]);
    assert_eq!(frame_only["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(frame_only["decisions"][0]["asset_id"], json!(b.asset_id));

    // Invalid cursor and kind are rejected.
    let (code, text) = core.failure(&[
        "conflict-decisions",
        "list",
        "--cursor",
        "missing-cursor",
        "--json",
    ]);
    assert_ne!(code, 0);
    assert!(text.contains("invalid_cursor"), "{text}");
    let (code, text) = core.failure(&["conflict-decisions", "list", "--kind", "bogus"]);
    assert_eq!(code, 2);
    assert!(text.contains("invalid kind"), "{text}");

    drop(core);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn cli_help_and_usage_errors_stay_consistent() {
    let runtime =
        std::env::temp_dir().join(format!("shiori-cli-phase6-3-help-{}", std::process::id()));
    let _ = fs::remove_dir_all(&runtime);

    let help = run_shiori(&runtime, &["events", "watch", "--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for needle in ["--after-seq", "--limit", "--timeout-ms", "--follow"] {
        assert!(stdout.contains(needle), "missing {needle} in {stdout}");
    }

    let help = run_shiori(&runtime, &["asset", "merge-metadata", "--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for needle in [
        "--asset-id",
        "--base-revision",
        "--expected-revision",
        "--patch",
        "--choices",
        "--dry-run",
        "--idempotency-key",
        "needs_resolution",
    ] {
        assert!(stdout.contains(needle), "missing {needle} in {stdout}");
    }

    let help = run_shiori(&runtime, &["asset", "merge-frame-structure", "--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for needle in [
        "--asset-id",
        "--base-version-id",
        "--expected-version-id",
        "--frame-structure",
        "--choices",
        "--dry-run",
        "--idempotency-key",
    ] {
        assert!(stdout.contains(needle), "missing {needle} in {stdout}");
    }

    let help = run_shiori(&runtime, &["conflict-decisions", "list", "--help"]);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    for needle in ["--asset-id", "--kind", "--limit", "--cursor"] {
        assert!(stdout.contains(needle), "missing {needle} in {stdout}");
    }

    // Missing required arguments and unknown flags exit with clap's usage code.
    for args in [
        vec!["asset", "merge-metadata"],
        vec!["asset", "merge-frame-structure"],
        vec!["events", "watch", "--unknown-flag"],
        vec!["conflict-decisions", "list", "--limit", "abc"],
    ] {
        let output = run_shiori(&runtime, &args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "expected usage error for {args:?}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let _ = fs::remove_dir_all(&runtime);
}
