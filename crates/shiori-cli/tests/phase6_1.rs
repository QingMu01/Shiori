//! Phase 6.1 CLI + hub end-to-end tests against two real Core processes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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

fn run_raw(args: &[&str]) -> Output {
    Command::new(shiori_bin())
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin())
        .output()
        .expect("run shiori")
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

struct Core {
    library: PathBuf,
    runtime: PathBuf,
    stopped: bool,
}

impl Core {
    fn start(base: &Path, name: &str) -> Self {
        let library = base.join(name).join("library");
        let runtime = base.join(name).join("runtime");
        let library_str = library.to_string_lossy().into_owned();
        let runtime_str = runtime.to_string_lossy().into_owned();
        let output = run_raw(&[
            "--runtime-dir",
            &runtime_str,
            "core",
            "start",
            "--library",
            &library_str,
            "--json",
        ]);
        let started = parse_json(&output);
        assert_eq!(started["started"], json!(true));
        Self {
            library,
            runtime,
            stopped: false,
        }
    }

    fn stop(&mut self) {
        if !self.stopped {
            let runtime = self.runtime.to_string_lossy().into_owned();
            let _ = run_raw(&["--runtime-dir", &runtime, "core", "stop", "--json"]);
            self.stopped = true;
        }
    }

    fn restart(&mut self) {
        self.stop();
        let library_str = self.library.to_string_lossy().into_owned();
        let runtime_str = self.runtime.to_string_lossy().into_owned();
        let output = run_raw(&[
            "--runtime-dir",
            &runtime_str,
            "core",
            "start",
            "--library",
            &library_str,
            "--json",
        ]);
        let started = parse_json(&output);
        assert_eq!(started["started"], json!(true));
        self.stopped = false;
    }

    fn admin(&self) -> ApiClient {
        ApiClient::connect_admin(&self.runtime).expect("admin client")
    }

    fn library_id(&self) -> String {
        self.admin().server_info().expect("server info").library_id
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.stop();
    }
}

fn hub_raw(hub_dir: &Path, args: &[&str]) -> Output {
    let mut full = vec![
        "--hub-dir",
        hub_dir.to_str().expect("hub dir utf8"),
        "--json",
        "hub",
    ];
    full.extend_from_slice(args);
    run_raw(&full)
}

fn hub_json(hub_dir: &Path, args: &[&str]) -> Value {
    parse_json(&hub_raw(hub_dir, args))
}

fn hub_env_raw(hub_dir: &Path, args: &[&str]) -> Output {
    Command::new(shiori_bin())
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin())
        .env("SHIORI_HUB_DIR", hub_dir)
        .output()
        .expect("run shiori with SHIORI_HUB_DIR")
}

fn hub_failure(hub_dir: &Path, args: &[&str]) -> String {
    let output = hub_raw(hub_dir, args);
    assert!(
        !output.status.success(),
        "expected hub command to fail: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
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

fn make_png(seed: u8) -> Vec<u8> {
    let width = 4u32;
    let height = 4u32;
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
    let len = u16::try_from(raw.len()).expect("stored block fits");
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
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

struct ImportedAsset {
    asset_id: String,
    version_id: String,
}

fn import_asset(
    core: &Core,
    root_id: &str,
    source: &str,
    title: &str,
    placement: &str,
) -> ImportedAsset {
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
                            tags: vec!["hub-test".to_string()],
                            ..MetadataFields::default()
                        }),
                        placement: Some(Placement {
                            path: placement.to_string(),
                        }),
                        frame_structure: None,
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
    ImportedAsset {
        asset_id: item.asset_id.clone().expect("asset id"),
        version_id: item.version_id.clone().expect("version id"),
    }
}

fn add_root(core: &Core, root_path: &Path) -> String {
    let mut admin = core.admin();
    admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root_path.to_string_lossy().into_owned(),
                label: Some("phase6-1".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

fn wait_search(core: &Core, query: &str, minimum: usize) -> Vec<SearchCard> {
    let mut admin = core.admin();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = admin
            .assets_search(&SearchParams {
                query: Some(query.to_string()),
                limit: Some(50),
                ..SearchParams::default()
            })
            .expect("search");
        if result.items.len() >= minimum {
            return result.items;
        }
        if Instant::now() >= deadline {
            panic!("search `{query}` did not reach {minimum} items: {result:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn add_library(hub: &Path, alias: &str, core: &Core, weight: Option<f64>) {
    let library = core.library.to_string_lossy().into_owned();
    let runtime = core.runtime.to_string_lossy().into_owned();
    let mut args = vec![
        "library",
        "add",
        "--alias",
        alias,
        "--library",
        &library,
        "--runtime-dir",
        &runtime,
    ];
    let weight_text;
    if let Some(weight) = weight {
        weight_text = weight.to_string();
        args.push("--weight");
        args.push(&weight_text);
    }
    let result = hub_json(hub, &args);
    assert_eq!(result["library"]["alias"], json!(alias));
}

fn find_card<'a>(items: &'a [Value], library: &str, title: &str) -> &'a Value {
    items
        .iter()
        .find(|item| item["library_alias"] == json!(library) && item["title"] == json!(title))
        .unwrap_or_else(|| panic!("card {library}/{title} not found in {items:?}"))
}

fn edit_hub_transfer(
    hub_dir: &Path,
    transfer_id: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>),
) {
    let path = hub_dir.join("hub.json");
    let mut state: Value =
        serde_json::from_slice(&fs::read(&path).expect("read hub state")).expect("parse hub state");
    let record = state["transfers"]
        .as_array_mut()
        .expect("transfers")
        .iter_mut()
        .find(|record| record["transfer_id"] == json!(transfer_id))
        .expect("transfer record");
    edit(record.as_object_mut().expect("record object"));
    fs::write(
        &path,
        serde_json::to_vec_pretty(&state).expect("encode hub state"),
    )
    .expect("write hub state");
}

fn edit_hub_library(
    hub_dir: &Path,
    alias: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>),
) {
    let path = hub_dir.join("hub.json");
    let mut state: Value =
        serde_json::from_slice(&fs::read(&path).expect("read hub state")).expect("parse hub state");
    let library = state["libraries"]
        .as_array_mut()
        .expect("libraries")
        .iter_mut()
        .find(|library| library["alias"] == json!(alias))
        .expect("library record");
    edit(library.as_object_mut().expect("library object"));
    fs::write(
        &path,
        serde_json::to_vec_pretty(&state).expect("encode hub state"),
    )
    .expect("write hub state");
}

fn delete_transfer_receipt(core: &mut Core, transfer_id: &str) {
    core.stop();
    {
        let db = rusqlite::Connection::open(core.library.join("catalog.db"))
            .expect("open catalog for receipt delete");
        db.execute(
            "DELETE FROM transfer_receipts WHERE transfer_id = ?1",
            rusqlite::params![transfer_id],
        )
        .expect("delete transfer receipt");
    }
    core.restart();
}

fn deny_asset_rule(source: &Core, asset_id: &str) -> (String, u64) {
    let result = source
        .admin()
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "shiori-hub".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.to_string()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("set deny access rule");
    (result.rule.rule_id, result.rule.revision)
}

fn delete_access_rule(source: &Core, rule_id: &str, revision: u64) {
    source
        .admin()
        .admin_access_rule_delete(
            &AccessRuleDeleteParams {
                rule_id: rule_id.to_string(),
                expected_revision: Some(revision),
            },
            None,
        )
        .expect("delete access rule");
}

#[test]
fn hub_library_probe_cross_search_dedup_paging_and_routing() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut alpha = Core::start(tmp.path(), "alpha");
    let mut beta = Core::start(tmp.path(), "beta");
    let alpha_root = tmp.path().join("alpha-root");
    let beta_root = tmp.path().join("beta-root");
    fs::create_dir_all(&alpha_root).unwrap();
    fs::create_dir_all(&beta_root).unwrap();
    let alpha_root_id = add_root(&alpha, &alpha_root);
    let beta_root_id = add_root(&beta, &beta_root);

    // Same name, different content.
    let alpha_x = make_png(1);
    let beta_y = make_png(2);
    write_file(&alpha_root, "shared.png", &alpha_x);
    write_file(&beta_root, "shared.png", &beta_y);
    let shared_a = import_asset(
        &alpha,
        &alpha_root_id,
        "shared.png",
        "Shared Name",
        "/shared/a",
    );
    let shared_b = import_asset(
        &beta,
        &beta_root_id,
        "shared.png",
        "Shared Name",
        "/shared/b",
    );

    // Different name, identical bytes.
    let duplicate_bytes = make_png(9);
    write_file(&alpha_root, "dup_alpha.png", &duplicate_bytes);
    write_file(&beta_root, "dup_beta.png", &duplicate_bytes);
    let dup_a = import_asset(
        &alpha,
        &alpha_root_id,
        "dup_alpha.png",
        "Duplicate Content",
        "/dup/a",
    );
    let dup_b = import_asset(
        &beta,
        &beta_root_id,
        "dup_beta.png",
        "Duplicate Content",
        "/dup/b",
    );

    // Weighted results with distinct content.
    write_file(&alpha_root, "weighted_a.png", &make_png(20));
    write_file(&beta_root, "weighted_b.png", &make_png(21));
    let weighted_a = import_asset(
        &alpha,
        &alpha_root_id,
        "weighted_a.png",
        "Weighted Target",
        "/weighted/a",
    );
    import_asset(
        &beta,
        &beta_root_id,
        "weighted_b.png",
        "Weighted Target",
        "/weighted/b",
    );

    // Paging corpus: 4 in alpha, 3 in beta.
    for index in 0..4u8 {
        let name = format!("paging_a_{index}.png");
        write_file(&alpha_root, &name, &make_png(30 + index));
        import_asset(
            &alpha,
            &alpha_root_id,
            &name,
            &format!("Paging A{index}"),
            &format!("/paging/a{index}"),
        );
    }
    for index in 0..3u8 {
        let name = format!("paging_b_{index}.png");
        write_file(&beta_root, &name, &make_png(40 + index));
        import_asset(
            &beta,
            &beta_root_id,
            &name,
            &format!("Paging B{index}"),
            &format!("/paging/b{index}"),
        );
    }
    wait_search(&alpha, "paging", 4);
    wait_search(&alpha, "Duplicate Content", 1);
    wait_search(&alpha, "Shared Name", 1);
    wait_search(&beta, "paging", 3);
    wait_search(&beta, "Duplicate Content", 1);
    wait_search(&beta, "Shared Name", 1);

    // Register libraries; duplicate alias/library id and identity mismatch fail.
    add_library(&hub_dir, "alpha", &alpha, Some(1.0));
    add_library(&hub_dir, "beta", &beta, Some(0.5));
    let duplicate_alias = hub_failure(
        &hub_dir,
        &[
            "library",
            "add",
            "--alias",
            "alpha",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &alpha.runtime.to_string_lossy(),
        ],
    );
    assert!(
        duplicate_alias.contains("alias_exists"),
        "{duplicate_alias}"
    );
    let duplicate_id = hub_failure(
        &hub_dir,
        &[
            "library",
            "add",
            "--alias",
            "alpha-2",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &alpha.runtime.to_string_lossy(),
        ],
    );
    assert!(duplicate_id.contains("library_id_exists"), "{duplicate_id}");
    let mismatch = hub_failure(
        &hub_dir,
        &[
            "library",
            "add",
            "--alias",
            "mismatch",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &beta.runtime.to_string_lossy(),
        ],
    );
    assert!(mismatch.contains("library_mismatch"), "{mismatch}");

    let listed = hub_json(&hub_dir, &["library", "list"]);
    assert_eq!(listed["libraries"].as_array().unwrap().len(), 2);
    let state_text = fs::read_to_string(hub_dir.join("hub.json")).expect("hub state text");
    assert!(
        !state_text.to_lowercase().contains("token"),
        "hub state must not persist tokens or secrets"
    );
    let probed = hub_json(&hub_dir, &["library", "probe"]);
    for item in probed["libraries"].as_array().unwrap() {
        assert_eq!(item["online"], json!(true), "{item}");
        assert_eq!(item["schema_version"], json!(23), "{item}");
        assert_eq!(item["matches_registration"], json!(true), "{item}");
    }

    // Same name different content stays as two cards.
    let shared_search = hub_json(
        &hub_dir,
        &[
            "search",
            "Shared Name",
            "--library",
            "alpha",
            "--library",
            "beta",
        ],
    );
    let items = shared_search["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{shared_search}");
    assert_eq!(shared_search["coverage"]["requested"], json!(2));
    assert_eq!(shared_search["coverage"]["online"], json!(2));
    assert_eq!(shared_search["coverage"]["offline"], json!(0));
    assert_eq!(shared_search["coverage"]["partial"], json!(false));
    assert_eq!(shared_search["has_more"], json!(false));
    let shared_alpha_card = find_card(items, "alpha", "Shared Name");
    let shared_beta_card = find_card(items, "beta", "Shared Name");
    assert_eq!(shared_alpha_card["asset_id"], json!(shared_a.asset_id));
    assert_eq!(shared_beta_card["asset_id"], json!(shared_b.asset_id));
    assert_eq!(
        shared_alpha_card["duplicate_sources"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        shared_beta_card["duplicate_sources"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(shared_alpha_card["library_id"], json!(alpha.library_id()));
    assert!(
        shared_search["index_generations"]
            .get(alpha.library_id())
            .is_some()
    );
    assert!(
        shared_search["index_generations"]
            .get(beta.library_id())
            .is_some()
    );
    assert!(
        shared_search["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note == "mixed_model_spaces")
    );

    // Different name identical content merges with duplicate_sources.
    let dup_search = hub_json(&hub_dir, &["search", "Duplicate Content"]);
    let dup_items = dup_search["items"].as_array().unwrap();
    assert_eq!(dup_items.len(), 1, "{dup_search}");
    let merged = &dup_items[0];
    assert_eq!(merged["library_alias"], json!("alpha"));
    assert_eq!(merged["duplicate_sources"].as_array().unwrap().len(), 1);
    let duplicate = &merged["duplicate_sources"][0];
    assert_eq!(duplicate["library_alias"], json!("beta"));
    let expected_dup_id = if merged["asset_id"] == json!(dup_a.asset_id) {
        &dup_b.asset_id
    } else {
        &dup_a.asset_id
    };
    assert_eq!(duplicate["asset_id"], json!(expected_dup_id));
    assert_eq!(merged["shared_version_id"], json!(false));

    // RRF with different weights: alpha (1.0) outranks beta (0.5).
    let weighted = hub_json(&hub_dir, &["search", "Weighted Target"]);
    let weighted_items = weighted["items"].as_array().unwrap();
    assert_eq!(weighted_items.len(), 2, "{weighted}");
    assert_eq!(weighted_items[0]["library_alias"], json!("alpha"));
    assert_eq!(weighted_items[0]["asset_id"], json!(weighted_a.asset_id));
    assert_eq!(weighted_items[1]["library_alias"], json!("beta"));
    assert!(
        weighted_items[0]["score"].as_f64().unwrap() > weighted_items[1]["score"].as_f64().unwrap()
    );
    assert!(
        weighted["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note == "mixed_model_spaces")
    );

    // Pagination without duplicates or omissions, then generation conflict.
    let mut seen = std::collections::BTreeSet::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut args = vec![
            "search".to_string(),
            "paging".to_string(),
            "--limit".to_string(),
            "2".to_string(),
        ];
        if let Some(cursor_value) = &cursor {
            args.push("--cursor".to_string());
            args.push(cursor_value.clone());
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let page = hub_json(&hub_dir, &arg_refs);
        pages += 1;
        for item in page["items"].as_array().unwrap() {
            let key = format!(
                "{}:{}",
                item["library_alias"].as_str().unwrap(),
                item["asset_id"].as_str().unwrap()
            );
            assert!(seen.insert(key), "duplicate across pages: {page}");
        }
        let has_more = page["has_more"].as_bool().unwrap();
        if has_more {
            cursor = Some(
                page["next_cursor"]
                    .as_str()
                    .expect("next cursor")
                    .to_string(),
            );
        } else {
            assert!(page["next_cursor"].is_null());
            break;
        }
        assert!(pages < 10);
    }
    assert_eq!(seen.len(), 7, "all paging assets returned once: {seen:?}");
    assert_eq!(pages, 4);

    // Cursor mismatch on query or limit is rejected.
    let first = hub_json(&hub_dir, &["search", "paging", "--limit", "2"]);
    let first_cursor = first["next_cursor"].as_str().expect("cursor").to_string();
    let mismatch = hub_failure(
        &hub_dir,
        &[
            "search",
            "paging",
            "--limit",
            "2",
            "--cursor",
            &first_cursor,
            "--library",
            "alpha",
        ],
    );
    assert!(mismatch.contains("cursor_mismatch"), "{mismatch}");
    let limit_mismatch = hub_failure(
        &hub_dir,
        &[
            "search",
            "paging",
            "--limit",
            "1",
            "--cursor",
            &first_cursor,
        ],
    );
    assert!(
        limit_mismatch.contains("cursor_mismatch"),
        "{limit_mismatch}"
    );

    // Change alpha index generation after a cursor was issued.
    {
        let mut admin = alpha.admin();
        let mut updates = std::collections::BTreeMap::new();
        updates.insert(
            "license_scope".to_string(),
            RightsFieldUpdate {
                known: true,
                value: Some("internal".to_string()),
            },
        );
        admin
            .admin_rights_revise(
                &AdminRightsReviseParams {
                    asset_id: shared_a.asset_id.clone(),
                    expected_revision: 1,
                    updates,
                    reason: Some("bump generation".to_string()),
                },
                None,
            )
            .expect("bump generation");
    }
    let generation_conflict = hub_failure(
        &hub_dir,
        &[
            "search",
            "paging",
            "--limit",
            "2",
            "--cursor",
            &first_cursor,
        ],
    );
    assert!(
        generation_conflict.contains("index_generation_changed"),
        "{generation_conflict}"
    );

    // Routed reads return library ownership and read from the right Core.
    let asset_get = hub_json(
        &hub_dir,
        &[
            "asset",
            "get",
            "--library",
            "alpha",
            "--asset-id",
            &shared_a.asset_id,
        ],
    );
    assert_eq!(asset_get["library_alias"], json!("alpha"));
    assert_eq!(asset_get["library_id"], json!(alpha.library_id()));
    assert_eq!(
        asset_get["items"][0]["asset"]["asset_id"],
        json!(shared_a.asset_id)
    );
    assert_eq!(
        asset_get["items"][0]["asset"]["metadata"]["fields"]["title"],
        json!("Shared Name")
    );

    let preview = hub_json(
        &hub_dir,
        &[
            "preview",
            "get",
            "--library",
            "alpha",
            "--asset-id",
            &shared_a.asset_id,
            "--kind",
            "frame",
        ],
    );
    assert_eq!(preview["library_alias"], json!("alpha"));
    assert_eq!(preview["asset_id"], json!(shared_a.asset_id));
    let preview_id = preview["preview_id"].as_str().expect("preview id");
    let preview_path = tmp.path().join("route-preview.png");
    let preview_read = hub_json(
        &hub_dir,
        &[
            "preview",
            "read",
            "--library",
            "alpha",
            "--preview-id",
            preview_id,
            "--output",
            &preview_path.to_string_lossy(),
        ],
    );
    assert_eq!(preview_read["library_alias"], json!("alpha"));
    let png_bytes = fs::read(&preview_path).expect("preview png");
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let content_path = tmp.path().join("route-content.png");
    let content_read = hub_json(
        &hub_dir,
        &[
            "content",
            "read",
            "--library",
            "alpha",
            "--asset-id",
            &shared_a.asset_id,
            "--output",
            &content_path.to_string_lossy(),
        ],
    );
    assert_eq!(content_read["library_alias"], json!("alpha"));
    assert_eq!(
        fs::read(&content_path).expect("content bytes"),
        alpha_x,
        "routed content read must return the original alpha bytes"
    );
    let content_inspect = hub_json(
        &hub_dir,
        &[
            "content",
            "inspect",
            "--library",
            "alpha",
            "--asset-id",
            &shared_a.asset_id,
        ],
    );
    assert_eq!(content_inspect["library_alias"], json!("alpha"));
    assert_eq!(content_inspect["library_id"], json!(alpha.library_id()));
    assert_eq!(content_inspect["asset_id"], json!(shared_a.asset_id));

    // Hidden/missing routing errors and offline routing errors are explicit.
    let wrong_library = hub_failure(
        &hub_dir,
        &[
            "asset",
            "get",
            "--library",
            "beta",
            "--asset-id",
            &shared_a.asset_id,
        ],
    );
    assert!(wrong_library.contains("not_found"), "{wrong_library}");

    // Offline library: probe reports offline, search keeps other results.
    beta.stop();
    let probe_offline = hub_json(&hub_dir, &["library", "probe", "--alias", "beta"]);
    assert_eq!(probe_offline["libraries"][0]["online"], json!(false));
    let offline_search = hub_json(
        &hub_dir,
        &[
            "search",
            "Shared Name",
            "--library",
            "alpha",
            "--library",
            "beta",
        ],
    );
    let offline_items = offline_search["items"].as_array().unwrap();
    assert_eq!(offline_items.len(), 1, "{offline_search}");
    assert_eq!(offline_items[0]["library_alias"], json!("alpha"));
    assert_eq!(offline_search["coverage"]["online"], json!(1));
    assert_eq!(offline_search["coverage"]["offline"], json!(1));
    assert_eq!(offline_search["coverage"]["partial"], json!(true));
    assert_eq!(offline_search["truncated"], json!(true));
    assert!(
        offline_search["truncation_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "offline_libraries")
    );
    assert_eq!(
        offline_search["coverage"]["libraries"][1]["online"],
        json!(false)
    );
    let offline_route = hub_failure(
        &hub_dir,
        &[
            "asset",
            "get",
            "--library",
            "beta",
            "--asset-id",
            &shared_b.asset_id,
        ],
    );
    assert!(offline_route.contains("library_offline"), "{offline_route}");
    // Offline does not remove the registration.
    let listed = hub_json(&hub_dir, &["library", "list"]);
    assert_eq!(listed["libraries"].as_array().unwrap().len(), 2);

    // All libraries offline returns an explicit empty result with coverage.
    alpha.stop();
    let all_offline = hub_json(&hub_dir, &["search", "Shared Name"]);
    assert_eq!(all_offline["items"].as_array().unwrap().len(), 0);
    assert_eq!(all_offline["coverage"]["online"], json!(0));
    assert_eq!(all_offline["coverage"]["offline"], json!(2));
    assert_eq!(all_offline["has_more"], json!(false));
    assert!(
        all_offline["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note == "all_libraries_offline")
    );

    // Restart beta and remove it by alias.
    beta.restart();
    let probed = hub_json(&hub_dir, &["library", "probe", "--alias", "beta"]);
    assert_eq!(probed["libraries"][0]["online"], json!(true));
    let removed = hub_json(&hub_dir, &["library", "remove", "--alias", "beta"]);
    assert_eq!(removed["removed"], json!(true));
    let unknown_remove = hub_failure(&hub_dir, &["library", "remove", "--alias", "beta"]);
    assert!(
        unknown_remove.contains("unknown_library"),
        "{unknown_remove}"
    );
    let listed = hub_json(&hub_dir, &["library", "list"]);
    assert_eq!(listed["libraries"].as_array().unwrap().len(), 1);
    let env_listed = parse_json(&hub_env_raw(
        &hub_dir,
        &["--json", "hub", "library", "list"],
    ));
    assert_eq!(env_listed["libraries"].as_array().unwrap().len(), 1);
    alpha.restart();
}

#[test]
fn hub_transfer_plan_commit_interrupt_resume_conflicts_and_audits() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut source = Core::start(tmp.path(), "source");
    let mut target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    let target_root_id = add_root(&target, &target_root);

    write_file(&source_root, "one.png", &make_png(51));
    write_file(&source_root, "two.png", &make_png(52));
    write_file(&source_root, "three.png", &make_png(53));
    write_file(&source_root, "four.png", &make_png(54));
    write_file(&target_root, "occupant.png", &make_png(55));
    let one = import_asset(&source, &source_root_id, "one.png", "Move One", "/art/one");
    let two = import_asset(&source, &source_root_id, "two.png", "Move Two", "/art/two");
    let three = import_asset(
        &source,
        &source_root_id,
        "three.png",
        "Move Three",
        "/art/blocked",
    );
    let four = import_asset(
        &source,
        &source_root_id,
        "four.png",
        "Move Four",
        "/art/changed",
    );
    let occupant = import_asset(
        &target,
        &target_root_id,
        "occupant.png",
        "Occupant",
        "/art/blocked",
    );

    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);

    // Plan is side-effect free: no receipts and no package directory.
    let plan_one = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &one.asset_id,
        ],
    );
    assert_eq!(plan_one["ready"], json!(true), "{plan_one}");
    assert_eq!(plan_one["source_version_id"], json!(one.version_id));
    assert_eq!(plan_one["placement"]["path"], json!("/art/one"));
    assert_eq!(plan_one["steps"], json!(["export", "import", "finalize"]));
    let transfer_one = plan_one["transfer_id"].as_str().unwrap().to_string();
    let package_one = PathBuf::from(plan_one["package_dir"].as_str().unwrap());
    assert!(!package_one.exists(), "plan must not write the package");
    assert!(
        package_one
            .to_string_lossy()
            .starts_with(&hub_dir.to_string_lossy().to_string())
    );
    let source_status_after_plan = source
        .admin()
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_one.clone(),
        })
        .expect("source status");
    assert!(source_status_after_plan.receipts.is_empty());
    let target_status_after_plan = target
        .admin()
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_one.clone(),
        })
        .expect("target status");
    assert!(target_status_after_plan.receipts.is_empty());
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: one.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );

    // Interrupt after export: target has no asset and no half package.
    let exported = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_one,
            "--stop-after",
            "export",
        ],
    );
    assert_eq!(exported["state"], json!("exported"), "{exported}");
    assert!(exported["exported_at"].is_string());
    assert!(exported["package_digest"].is_string());
    assert!(package_one.join("transfer.json").is_file());
    assert!(package_one.join("blobs").is_dir());
    let source_receipt = source
        .admin()
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_one.clone(),
        })
        .unwrap()
        .export
        .expect("source export receipt");
    assert_eq!(source_receipt.state, "exported");
    let target_absent = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: one.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(target_absent.items[0].asset.is_none());
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: one.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );
    // Import is not performed after export-only stop.
    let target_status = target
        .admin()
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_one.clone(),
        })
        .unwrap();
    assert!(target_status.import.is_none());

    // Simulate a crash where the export succeeded on Core but hub state was
    // not saved; resume must reconcile from the source receipt.
    edit_hub_transfer(&hub_dir, &transfer_one, |record| {
        record.insert("state".to_string(), json!("planned"));
        record.remove("exported_at");
        record.remove("package_digest");
        record.insert("steps".to_string(), json!([]));
    });

    // Resume completes the interrupted transfer and verifies both sides.
    let resumed_one = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_one],
    );
    assert_eq!(resumed_one["state"], json!("completed"), "{resumed_one}");
    assert_eq!(resumed_one["verified"], json!(true), "{resumed_one}");
    assert_eq!(resumed_one["verification"].as_array().unwrap().len(), 0);
    assert!(resumed_one["finalized_at"].is_string());
    assert_eq!(resumed_one["source_receipt"]["state"], json!("finalized"));
    assert_eq!(resumed_one["target_receipt"]["state"], json!("imported"));
    assert_eq!(resumed_one["source_asset"]["lifecycle"], json!("trashed"));
    assert_eq!(resumed_one["target_asset"]["lifecycle"], json!("active"));
    assert_eq!(
        resumed_one["target_asset"]["current_version_id"],
        json!(one.version_id)
    );
    assert_eq!(
        resumed_one["source_receipt"]["package_digest"],
        resumed_one["package_digest"]
    );
    assert_eq!(
        resumed_one["target_receipt"]["package_digest"],
        resumed_one["package_digest"]
    );
    let target_asset = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: one.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(target_asset.current_version_id, one.version_id);
    assert_eq!(
        target_asset.metadata.fields.title.as_deref(),
        Some("Move One")
    );
    let source_asset = source
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: one.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(source_asset.lifecycle.status, LifecycleState::Trashed);
    assert_eq!(source_asset.current_version_id, one.version_id);

    // Idempotent resume and duplicate commit do not re-apply side effects.
    let resumed_again = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_one],
    );
    assert_eq!(resumed_again["state"], json!("completed"));
    assert_eq!(resumed_again["verified"], json!(true));
    let commit_again = hub_json(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_one],
    );
    assert_eq!(commit_again["state"], json!("completed"));
    let target_after = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: one.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(target_after.lifecycle.status, LifecycleState::Active);
    assert_eq!(target_after.current_version_id, one.version_id);

    // Target offline after export: commit fails at import and state is kept.
    let plan_two = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &two.asset_id,
        ],
    );
    let transfer_two = plan_two["transfer_id"].as_str().unwrap().to_string();
    target.stop();
    let offline_error = hub_failure(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_two],
    );
    assert!(offline_error.contains("library_offline"), "{offline_error}");
    let state_two = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_two],
    );
    assert_eq!(state_two["state"], json!("exported"), "{state_two}");
    assert!(
        state_two["last_error"]["step"] == json!("import"),
        "{state_two}"
    );
    assert_eq!(state_two["target_online"], json!(false));
    assert_eq!(state_two["source_online"], json!(true));
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: two.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );
    target.restart();

    // resume --all completes pending transfers only.
    let resumed_all = hub_json(&hub_dir, &["transfer", "resume", "--all"]);
    let resumed_items = resumed_all["items"].as_array().unwrap();
    assert_eq!(resumed_items.len(), 1, "{resumed_all}");
    assert_eq!(resumed_items[0]["transfer_id"], json!(transfer_two));
    assert_eq!(resumed_items[0]["result"]["state"], json!("completed"));
    assert_eq!(resumed_items[0]["result"]["verified"], json!(true));
    assert!(resumed_items[0]["error"].is_null());
    let target_two = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: two.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(target_two.lifecycle.status, LifecycleState::Active);

    // Placement conflict: plan not ready, commit rejected, no side effects.
    let blocked_plan = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &three.asset_id,
        ],
    );
    assert_eq!(blocked_plan["ready"], json!(false), "{blocked_plan}");
    assert!(
        blocked_plan["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "placement_conflict")
    );
    let blocked_commit = hub_failure(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &three.asset_id,
        ],
    );
    assert!(blocked_commit.contains("plan_blocked"), "{blocked_commit}");
    let occupant_after = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: occupant.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(occupant_after.lifecycle.status, LifecycleState::Active);
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: three.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );

    // Override resolves placement; interrupt after import then resume finalizes.
    let override_plan = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &three.asset_id,
            "--placement",
            "/art/free",
        ],
    );
    assert_eq!(override_plan["ready"], json!(true), "{override_plan}");
    let transfer_three = override_plan["transfer_id"].as_str().unwrap().to_string();
    let imported_only = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_three,
            "--stop-after",
            "import",
        ],
    );
    assert_eq!(imported_only["state"], json!("imported"), "{imported_only}");
    assert_eq!(imported_only["imported_placement"], json!("/art/free"));
    assert_eq!(imported_only["source_asset"]["lifecycle"], json!("active"));
    assert_eq!(imported_only["target_asset"]["lifecycle"], json!("active"));
    assert_eq!(imported_only["source_receipt"]["state"], json!("exported"));
    assert_eq!(imported_only["target_receipt"]["state"], json!("imported"));
    // Shared history/version marker: both libraries carry the same version id
    // and identical content, so the merged card keeps duplicate provenance.
    let shared_version_search = hub_json(&hub_dir, &["search", "three.png"]);
    let shared_items = shared_version_search["items"].as_array().unwrap();
    assert_eq!(shared_items.len(), 1, "{shared_version_search}");
    assert_eq!(shared_items[0]["version_id"], json!(three.version_id));
    assert_eq!(shared_items[0]["shared_version_id"], json!(true));
    assert_eq!(
        shared_items[0]["duplicate_sources"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        shared_items[0]["duplicate_sources"][0]["version_id"],
        json!(three.version_id)
    );
    // Simulate hub state lost right after target import; resume reconciles the
    // target receipt without calling import again.
    edit_hub_transfer(&hub_dir, &transfer_three, |record| {
        record.insert("state".to_string(), json!("exported"));
        record.remove("imported_at");
        record.remove("imported_placement");
        record.remove("version_ids");
        record.remove("current_version_id");
        if let Some(steps) = record.get_mut("steps").and_then(Value::as_array_mut) {
            steps.retain(|step| step["step"] != json!("import"));
        }
    });
    // Source offline during resume keeps state; restart completes finalize.
    source.stop();
    let source_offline = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_three],
    );
    assert!(
        source_offline.contains("library_offline"),
        "{source_offline}"
    );
    let offline_three = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_three],
    );
    assert_eq!(offline_three["state"], json!("imported"), "{offline_three}");
    assert_eq!(offline_three["source_online"], json!(false));
    assert_eq!(offline_three["last_error"]["step"], json!("finalize"));
    source.restart();
    let resumed_three = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_three],
    );
    assert_eq!(
        resumed_three["state"],
        json!("completed"),
        "{resumed_three}"
    );
    assert_eq!(resumed_three["verified"], json!(true));
    assert_eq!(resumed_three["source_asset"]["lifecycle"], json!("trashed"));
    assert_eq!(resumed_three["imported_placement"], json!("/art/free"));

    // Source changed after export: finalize refuses and keeps recoverable state.
    let plan_four = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &four.asset_id,
        ],
    );
    let transfer_four = plan_four["transfer_id"].as_str().unwrap().to_string();
    let export_four = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_four,
            "--stop-after",
            "export",
        ],
    );
    assert_eq!(export_four["state"], json!("exported"));
    {
        let mut admin = source.admin();
        let view = admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: four.asset_id.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .clone()
            .unwrap();
        admin
            .assets_update_metadata(
                &UpdateMetadataParams {
                    dry_run: None,
                    atomic: None,
                    approval_id: None,
                    items: vec![UpdateMetadataItem {
                        asset_id: four.asset_id.clone(),
                        expected_metadata_revision: view.metadata_revision,
                        expected_version: Some(view.current_version_id.clone()),
                        mode: None,
                        patch: MetadataPatch {
                            summary: Some("changed before finalize".to_string()),
                            ..MetadataPatch::default()
                        },
                    }],
                },
                None,
            )
            .expect("modify source after export");
    }
    let changed_error = hub_failure(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_four],
    );
    assert!(changed_error.contains("source_changed"), "{changed_error}");
    let changed_status = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_four],
    );
    assert_eq!(
        changed_status["state"],
        json!("imported"),
        "{changed_status}"
    );
    assert_eq!(changed_status["last_error"]["step"], json!("finalize"));
    assert_eq!(changed_status["last_error"]["code"], json!("conflict"));
    assert_eq!(
        changed_status["last_error"]["details"]["reason"],
        json!("source_changed")
    );
    assert_eq!(changed_status["source_asset"]["lifecycle"], json!("active"));
    assert_eq!(changed_status["target_asset"]["lifecycle"], json!("active"));
    assert!(changed_status["verified"].is_null());
    let resume_four = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_four],
    );
    assert!(resume_four.contains("source_changed"), "{resume_four}");
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: four.asset_id.clone(),
                    version_id: None
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );

    // Status/list and hub + Core audits remain inspectable.
    let list = hub_json(&hub_dir, &["transfer", "list"]);
    assert!(list["transfers"].as_array().unwrap().len() >= 4);
    let state_doc: Value =
        serde_json::from_slice(&fs::read(hub_dir.join("hub.json")).expect("hub state"))
            .expect("state json");
    let ops: Vec<String> = state_doc["audit"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["op"].as_str().map(str::to_string))
        .collect();
    for expected in [
        "library.add",
        "transfer.plan",
        "transfer.export",
        "transfer.import",
        "transfer.finalize",
    ] {
        assert!(
            ops.iter().any(|op| op == expected),
            "missing hub audit {expected}: {ops:?}"
        );
    }
    let source_audits = source
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.transfer.export".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(source_audits.events.len(), 4);
    let target_audits = target
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.transfer.import".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert_eq!(target_audits.events.len(), 4);
    let finalize_audits = source
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.transfer.finalize".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .unwrap();
    assert!(finalize_audits.events.len() >= 3);

    // Completed status survives source going offline with verification unknown.
    source.stop();
    let offline_status = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_one],
    );
    assert_eq!(offline_status["state"], json!("completed"));
    assert_eq!(offline_status["source_online"], json!(false));
    assert!(offline_status["verified"].is_null());

    // Restart target -> source can be restarted cleanly for cleanup.
    source.restart();
    let final_status = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_one],
    );
    assert_eq!(final_status["verified"], json!(true));
}

#[test]
fn hub_transfer_package_validation_failure_and_source_restore() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut source = Core::start(tmp.path(), "source");
    let mut target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    add_root(&target, &target_root);

    let original = make_png(61);
    write_file(&source_root, "tamper.png", &original);
    let asset = import_asset(
        &source,
        &source_root_id,
        "tamper.png",
        "Tamper Target",
        "/art/tamper",
    );
    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);

    let plan = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset.asset_id,
        ],
    );
    assert_eq!(plan["ready"], json!(true), "{plan}");
    let transfer_id = plan["transfer_id"].as_str().unwrap().to_string();
    let package_dir = PathBuf::from(plan["package_dir"].as_str().unwrap());

    let exported = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_id,
            "--stop-after",
            "export",
        ],
    );
    assert_eq!(exported["state"], json!("exported"), "{exported}");
    let original_manifest: Value =
        serde_json::from_slice(&fs::read(package_dir.join("transfer.json")).expect("manifest"))
            .expect("manifest json");
    let original_exported_at = original_manifest["exported_at"].clone();
    let original_digest = original_manifest["package_digest"].clone();
    assert!(original_exported_at.is_string());
    let first_blob = fs::read_dir(package_dir.join("blobs"))
        .expect("blobs dir")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.is_file())
        .expect("one exported blob");
    let mut corrupted = fs::read(&first_blob).expect("read blob");
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    fs::write(&first_blob, &corrupted).expect("corrupt blob");

    // A tampered package fails import validation without creating a target
    // asset or changing the active source, while keeping the exported state.
    let corrupt_error = hub_failure(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_id],
    );
    assert!(
        corrupt_error.contains("blob_digest_mismatch"),
        "{corrupt_error}"
    );
    let corrupt_status = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_id],
    );
    assert_eq!(
        corrupt_status["state"],
        json!("exported"),
        "{corrupt_status}"
    );
    assert_eq!(
        corrupt_status["last_error"]["step"],
        json!("import"),
        "{corrupt_status}"
    );
    assert_eq!(corrupt_status["source_asset"]["lifecycle"], json!("active"));
    assert!(corrupt_status["verified"].is_null());
    let target_absent = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(target_absent.items[0].asset.is_none());

    // Removing the corrupt directory lets the existing export receipt rebuild
    // the package and complete the transfer idempotently.
    fs::remove_dir_all(&package_dir).expect("remove corrupt package");
    let completed = hub_json(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_id],
    );
    assert_eq!(completed["state"], json!("completed"), "{completed}");
    assert_eq!(completed["verified"], json!(true), "{completed}");
    assert_eq!(
        completed["source_asset"]["lifecycle"],
        json!("trashed"),
        "{completed}"
    );
    assert_eq!(
        completed["target_asset"]["lifecycle"],
        json!("active"),
        "{completed}"
    );
    assert_eq!(
        completed["target_asset"]["current_version_id"],
        json!(asset.version_id)
    );
    assert!(package_dir.join("transfer.json").is_file());
    let rebuilt_manifest: Value =
        serde_json::from_slice(&fs::read(package_dir.join("transfer.json")).expect("manifest"))
            .expect("manifest json");
    assert_eq!(
        rebuilt_manifest["exported_at"], original_exported_at,
        "receipt rebuild must preserve the original export timestamp and digest"
    );
    assert_eq!(rebuilt_manifest["package_digest"], original_digest);
    let replay = hub_json(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_id],
    );
    assert_eq!(replay["state"], json!("completed"));
    assert_eq!(replay["verified"], json!(true));

    // Source versions and blobs stay recoverable after finalize.
    let source_runtime = source.runtime.to_string_lossy().into_owned();
    let restored = parse_json(&run_raw(&[
        "--runtime-dir",
        &source_runtime,
        "--json",
        "asset",
        "restore",
        "--asset-id",
        &asset.asset_id,
    ]));
    assert_eq!(restored["success_count"], json!(1), "{restored}");
    assert_eq!(
        restored["items"][0]["status"],
        json!("restored"),
        "{restored}"
    );
    let source_asset = source
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(source_asset.lifecycle.status, LifecycleState::Active);
    assert_eq!(source_asset.current_version_id, asset.version_id);
    let restored_path = tmp.path().join("restored-source.png");
    let restored_read = hub_json(
        &hub_dir,
        &[
            "content",
            "read",
            "--library",
            "source",
            "--asset-id",
            &asset.asset_id,
            "--output",
            &restored_path.to_string_lossy(),
        ],
    );
    assert_eq!(restored_read["library_alias"], json!("source"));
    assert_eq!(
        fs::read(&restored_path).expect("restored bytes"),
        original,
        "restored source must still serve the original blob"
    );
    let target_still_active = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(target_still_active.lifecycle.status, LifecycleState::Active);

    source.stop();
    target.stop();
}

#[test]
fn hub_cli_help_lists_coordination_commands() {
    let cases: &[(&[&str], &[&str])] = &[
        (
            &["hub", "--help"],
            &[
                "library", "search", "asset", "preview", "content", "transfer",
            ],
        ),
        (
            &["hub", "library", "--help"],
            &["add", "list", "remove", "probe"],
        ),
        (&["hub", "asset", "--help"], &["get"]),
        (&["hub", "preview", "--help"], &["get", "read"]),
        (&["hub", "content", "--help"], &["read", "inspect"]),
        (
            &["hub", "content", "inspect", "--help"],
            &[
                "--library",
                "--asset-id",
                "--include-units",
                "--units-limit",
                "--units-cursor",
            ],
        ),
        (
            &["hub", "transfer", "--help"],
            &["plan", "commit", "status", "resume", "list"],
        ),
        (
            &["hub", "transfer", "commit", "--help"],
            &[
                "--transfer-id",
                "--plan",
                "--source",
                "--target",
                "--asset-id",
                "--stop-after",
            ],
        ),
    ];
    for (args, expected) in cases {
        let output = run_raw(args);
        assert!(
            output.status.success(),
            "help failed for {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        for token in *expected {
            assert!(
                stdout.contains(token),
                "{args:?} help missing {token}: {stdout}"
            );
        }
    }
    let resume = run_raw(&["hub", "transfer", "resume"]);
    assert_eq!(resume.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&resume.stderr).contains("exactly one of --transfer-id or --all"),
        "{}",
        String::from_utf8_lossy(&resume.stderr)
    );
}

#[test]
fn hub_transfer_resume_skips_uncommitted_plans() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let source = Core::start(tmp.path(), "source");
    let target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    let target_root_id = add_root(&target, &target_root);
    write_file(&source_root, "ready.png", &make_png(71));
    write_file(&source_root, "blocked.png", &make_png(72));
    write_file(&target_root, "occupant.png", &make_png(73));
    let ready = import_asset(
        &source,
        &source_root_id,
        "ready.png",
        "Ready Plan",
        "/art/ready",
    );
    let blocked = import_asset(
        &source,
        &source_root_id,
        "blocked.png",
        "Blocked Plan",
        "/art/blocked-plan",
    );
    let occupant = import_asset(
        &target,
        &target_root_id,
        "occupant.png",
        "Occupant Plan",
        "/art/blocked-plan",
    );
    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);

    // A pure ready plan is a no-op for both resume --all and single resume.
    let ready_plan = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &ready.asset_id,
        ],
    );
    assert_eq!(ready_plan["ready"], json!(true), "{ready_plan}");
    let ready_id = ready_plan["transfer_id"].as_str().unwrap().to_string();
    let ready_package = PathBuf::from(ready_plan["package_dir"].as_str().unwrap());
    let resumed_all = hub_json(&hub_dir, &["transfer", "resume", "--all"]);
    assert!(
        resumed_all["items"].as_array().unwrap().is_empty(),
        "{resumed_all}"
    );
    let resumed_ready = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &ready_id],
    );
    assert_eq!(resumed_ready["state"], json!("planned"), "{resumed_ready}");
    assert!(!ready_package.exists());
    assert!(
        source
            .admin()
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: ready_id.clone(),
            })
            .unwrap()
            .receipts
            .is_empty()
    );
    assert!(
        target
            .admin()
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: ready_id.clone(),
            })
            .unwrap()
            .receipts
            .is_empty()
    );
    assert_eq!(
        source
            .admin()
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: ready.asset_id.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .unwrap()
            .items[0]
            .asset
            .as_ref()
            .unwrap()
            .lifecycle
            .status,
        LifecycleState::Active
    );

    // A blocked plan is never exported by resume either.
    let blocked_plan = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &blocked.asset_id,
        ],
    );
    assert_eq!(blocked_plan["ready"], json!(false), "{blocked_plan}");
    let blocked_id = blocked_plan["transfer_id"].as_str().unwrap().to_string();
    let blocked_package = PathBuf::from(blocked_plan["package_dir"].as_str().unwrap());
    let resumed_all_blocked = hub_json(&hub_dir, &["transfer", "resume", "--all"]);
    assert!(
        resumed_all_blocked["items"].as_array().unwrap().is_empty(),
        "{resumed_all_blocked}"
    );
    let blocked_resume = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &blocked_id],
    );
    assert!(blocked_resume.contains("plan_blocked"), "{blocked_resume}");
    assert!(!blocked_package.exists());
    assert!(
        source
            .admin()
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: blocked_id.clone(),
            })
            .unwrap()
            .receipts
            .is_empty()
    );
    assert!(
        target
            .admin()
            .admin_transfer_status(&TransferStatusParams {
                transfer_id: blocked_id.clone(),
            })
            .unwrap()
            .receipts
            .is_empty()
    );
    let occupant_after = target
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: occupant.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(occupant_after.lifecycle.status, LifecycleState::Active);
}

#[test]
fn hub_transfer_finalize_requires_verified_receipts_on_both_sides() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let source = Core::start(tmp.path(), "source");
    let mut target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    add_root(&target, &target_root);
    write_file(&source_root, "offline-a.png", &make_png(74));
    write_file(&source_root, "offline-b.png", &make_png(75));
    let asset_a = import_asset(
        &source,
        &source_root_id,
        "offline-a.png",
        "Offline Target A",
        "/art/offline-a",
    );
    let asset_b = import_asset(
        &source,
        &source_root_id,
        "offline-b.png",
        "Missing Receipt B",
        "/art/offline-b",
    );
    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);
    let target_library_id = target.library_id();

    // Case A: hub recorded imported_at but target is offline. Resume must not
    // finalize until the target is back and its receipt can be verified.
    let plan_a = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset_a.asset_id,
        ],
    );
    let transfer_a = plan_a["transfer_id"].as_str().unwrap().to_string();
    let imported_a = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_a,
            "--stop-after",
            "import",
        ],
    );
    assert_eq!(imported_a["state"], json!("imported"), "{imported_a}");
    target.stop();
    let offline_resume = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_a],
    );
    assert!(
        offline_resume.contains("library_offline"),
        "{offline_resume}"
    );
    let status_a = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_a],
    );
    assert_eq!(status_a["state"], json!("imported"), "{status_a}");
    assert_eq!(
        status_a["source_asset"]["lifecycle"],
        json!("active"),
        "{status_a}"
    );
    assert_eq!(status_a["source_receipt"]["state"], json!("exported"));
    assert!(status_a["verified"].is_null(), "{status_a}");
    target.restart();
    let resumed_a = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_a],
    );
    assert_eq!(resumed_a["state"], json!("completed"), "{resumed_a}");
    assert_eq!(resumed_a["verified"], json!(true), "{resumed_a}");
    assert_eq!(resumed_a["source_asset"]["lifecycle"], json!("trashed"));

    // Case B: source export receipt is finalized but the target import receipt
    // is missing. Neither commit nor resume may mark the transfer completed.
    let plan_b = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset_b.asset_id,
        ],
    );
    let transfer_b = plan_b["transfer_id"].as_str().unwrap().to_string();
    let imported_b = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_b,
            "--stop-after",
            "import",
        ],
    );
    assert_eq!(imported_b["state"], json!("imported"), "{imported_b}");
    let digest_b = imported_b["package_digest"]
        .as_str()
        .expect("package digest")
        .to_string();
    delete_transfer_receipt(&mut target, &transfer_b);
    source
        .admin()
        .admin_transfer_finalize(
            &TransferFinalizeParams {
                transfer_id: transfer_b.clone(),
                target_library_id: target_library_id.clone(),
                package_digest: digest_b,
            },
            None,
        )
        .expect("source finalize directly");
    let source_b = source
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_b.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(source_b.lifecycle.status, LifecycleState::Trashed);
    let commit_b = hub_failure(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_b],
    );
    assert!(commit_b.contains("target_receipt_missing"), "{commit_b}");
    let status_b = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_b],
    );
    assert_ne!(status_b["state"], json!("completed"), "{status_b}");
    assert_eq!(status_b["state"], json!("imported"), "{status_b}");
    assert!(status_b["target_receipt"].is_null(), "{status_b}");
    assert!(status_b["verified"].is_null(), "{status_b}");
    let resume_b = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_b],
    );
    assert!(resume_b.contains("target_receipt_missing"), "{resume_b}");
    let status_b_again = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_b],
    );
    assert_ne!(status_b_again["state"], json!("completed"));
}

#[test]
fn hub_runtime_identity_mismatch_blocks_search_routing_and_transfer() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut alpha = Core::start(tmp.path(), "alpha");
    let beta = Core::start(tmp.path(), "beta");
    let beta_root = tmp.path().join("beta-root");
    fs::create_dir_all(&beta_root).unwrap();
    let beta_root_id = add_root(&beta, &beta_root);
    write_file(&beta_root, "secret.png", &make_png(76));
    let beta_asset = import_asset(
        &beta,
        &beta_root_id,
        "secret.png",
        "Beta Secret Content",
        "/beta/secret",
    );
    wait_search(&beta, "Beta Secret Content", 1);
    add_library(&hub_dir, "alpha", &alpha, None);
    add_library(&hub_dir, "beta", &beta, None);

    // Point alpha's registration at beta's runtime and library while keeping
    // alpha's library identity in the registry.
    edit_hub_library(&hub_dir, "alpha", |library| {
        library.insert(
            "runtime_dir".to_string(),
            json!(beta.runtime.to_string_lossy().into_owned()),
        );
        library.insert(
            "library_dir".to_string(),
            json!(beta.library.to_string_lossy().into_owned()),
        );
    });

    let search = hub_json(
        &hub_dir,
        &["search", "Beta Secret Content", "--library", "alpha"],
    );
    assert!(search["items"].as_array().unwrap().is_empty(), "{search}");
    assert_eq!(search["coverage"]["online"], json!(0), "{search}");
    assert_eq!(search["coverage"]["offline"], json!(1), "{search}");
    let coverage = &search["coverage"]["libraries"][0];
    assert_eq!(coverage["online"], json!(false));
    assert_eq!(
        coverage["error_code"],
        json!("library_mismatch"),
        "{search}"
    );
    assert_eq!(search["index_generations"].as_object().unwrap().len(), 0);

    let route_error = hub_failure(
        &hub_dir,
        &[
            "asset",
            "get",
            "--library",
            "alpha",
            "--asset-id",
            &beta_asset.asset_id,
        ],
    );
    assert!(route_error.contains("library_mismatch"), "{route_error}");
    assert!(
        !route_error.contains("Beta Secret Content"),
        "{route_error}"
    );

    let transfer_error = hub_failure(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "alpha",
            "--target",
            "beta",
            "--asset-id",
            &beta_asset.asset_id,
        ],
    );
    assert!(
        transfer_error.contains("library_mismatch"),
        "{transfer_error}"
    );
    assert!(
        !transfer_error.contains("Beta Secret Content"),
        "{transfer_error}"
    );
    alpha.stop();
}

#[test]
fn hub_transfer_rechecks_source_visibility_before_export_and_finalize() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let source = Core::start(tmp.path(), "source");
    let target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    let target_root = tmp.path().join("target-root");
    fs::create_dir_all(&source_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    add_root(&target, &target_root);
    write_file(&source_root, "deny-export.png", &make_png(77));
    write_file(&source_root, "deny-finalize.png", &make_png(78));
    let deny_export = import_asset(
        &source,
        &source_root_id,
        "deny-export.png",
        "Deny Export",
        "/art/deny-export",
    );
    let deny_finalize = import_asset(
        &source,
        &source_root_id,
        "deny-finalize.png",
        "Deny Finalize",
        "/art/deny-finalize",
    );
    add_library(&hub_dir, "source", &source, None);
    add_library(&hub_dir, "target", &target, None);

    // Deny rule added after plan blocks commit and resume before export.
    let plan_export = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &deny_export.asset_id,
        ],
    );
    let transfer_export = plan_export["transfer_id"].as_str().unwrap().to_string();
    let package_export = PathBuf::from(plan_export["package_dir"].as_str().unwrap());
    let (rule_id, rule_revision) = deny_asset_rule(&source, &deny_export.asset_id);
    let commit_denied = hub_failure(
        &hub_dir,
        &["transfer", "commit", "--transfer-id", &transfer_export],
    );
    assert!(
        commit_denied.contains("not_found") || commit_denied.contains("out_of_scope"),
        "{commit_denied}"
    );
    assert!(!package_export.exists());
    let status_denied = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_export],
    );
    assert_eq!(
        status_denied["source_receipt"],
        Value::Null,
        "{status_denied}"
    );
    assert_eq!(
        status_denied["target_receipt"],
        Value::Null,
        "{status_denied}"
    );
    assert_eq!(status_denied["source_asset"]["lifecycle"], json!("active"));
    let resume_denied = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_export],
    );
    assert!(
        resume_denied.contains("not_found") || resume_denied.contains("out_of_scope"),
        "{resume_denied}"
    );
    assert!(!package_export.exists());
    delete_access_rule(&source, &rule_id, rule_revision);
    let resumed_export = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_export],
    );
    assert_eq!(resumed_export["state"], json!("completed"));
    assert_eq!(resumed_export["verified"], json!(true));
    assert_eq!(
        resumed_export["source_asset"]["lifecycle"],
        json!("trashed")
    );

    // Deny rule added after export blocks finalize while source stays active.
    let plan_finalize = hub_json(
        &hub_dir,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &deny_finalize.asset_id,
        ],
    );
    let transfer_finalize = plan_finalize["transfer_id"].as_str().unwrap().to_string();
    let exported_finalize = hub_json(
        &hub_dir,
        &[
            "transfer",
            "commit",
            "--transfer-id",
            &transfer_finalize,
            "--stop-after",
            "export",
        ],
    );
    assert_eq!(exported_finalize["state"], json!("exported"));
    let (rule_id, rule_revision) = deny_asset_rule(&source, &deny_finalize.asset_id);
    let resume_finalize_denied = hub_failure(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_finalize],
    );
    assert!(
        resume_finalize_denied.contains("not_found")
            || resume_finalize_denied.contains("out_of_scope"),
        "{resume_finalize_denied}"
    );
    let status_finalize = hub_json(
        &hub_dir,
        &["transfer", "status", "--transfer-id", &transfer_finalize],
    );
    assert_ne!(status_finalize["state"], json!("completed"));
    assert_eq!(
        status_finalize["source_asset"]["lifecycle"],
        json!("active")
    );
    assert_eq!(
        status_finalize["source_receipt"]["state"],
        json!("exported")
    );
    delete_access_rule(&source, &rule_id, rule_revision);
    let resumed_finalize = hub_json(
        &hub_dir,
        &["transfer", "resume", "--transfer-id", &transfer_finalize],
    );
    assert_eq!(resumed_finalize["state"], json!("completed"));
    assert_eq!(resumed_finalize["verified"], json!(true));
    assert_eq!(
        resumed_finalize["source_asset"]["lifecycle"],
        json!("trashed")
    );
}

#[test]
fn hub_search_forwards_preview_and_frame_result_level() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let alpha = Core::start(tmp.path(), "alpha");
    let alpha_root = tmp.path().join("alpha-root");
    fs::create_dir_all(&alpha_root).unwrap();
    let alpha_root_id = add_root(&alpha, &alpha_root);
    write_file(&alpha_root, "preview.png", &make_png(79));
    import_asset(
        &alpha,
        &alpha_root_id,
        "preview.png",
        "Preview Target",
        "/art/preview",
    );
    wait_search(&alpha, "Preview Target", 1);
    add_library(&hub_dir, "alpha", &alpha, None);

    let preview_search = hub_json(
        &hub_dir,
        &[
            "search",
            "Preview Target",
            "--preview-kind",
            "contact_sheet",
        ],
    );
    let preview_items = preview_search["items"].as_array().unwrap();
    assert_eq!(preview_items.len(), 1, "{preview_search}");
    let preview_ref = &preview_items[0]["preview_ref"];
    assert!(preview_ref.is_object(), "{preview_search}");
    assert!(
        preview_ref["preview_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "{preview_search}"
    );
    assert_eq!(preview_ref["kind"], json!("contact_sheet"));

    let frame_search = hub_json(
        &hub_dir,
        &["search", "Preview Target", "--result-level", "frame"],
    );
    let frame_items = frame_search["items"].as_array().unwrap();
    assert!(!frame_items.is_empty(), "{frame_search}");
    assert_eq!(frame_items[0]["result_level"], json!("frame"));
    assert!(frame_items[0]["frame_key"].as_str().is_some());
}

#[test]
fn hub_plan_rejects_package_dir_overlap_and_symlink() {
    let tmp = tempfile::tempdir().expect("tmp");
    let source = Core::start(tmp.path(), "source");
    let mut target = Core::start(tmp.path(), "target");
    let source_root = tmp.path().join("source-root");
    fs::create_dir_all(&source_root).unwrap();
    let source_root_id = add_root(&source, &source_root);
    write_file(&source_root, "hubbad.png", &make_png(80));
    let asset = import_asset(
        &source,
        &source_root_id,
        "hubbad.png",
        "Hub Bad Path",
        "/art/hubbad",
    );

    // Hub directory inside the source library overlaps the package target.
    let overlapping_hub = source.library.join("hub-state");
    add_library(&overlapping_hub, "source", &source, None);
    add_library(&overlapping_hub, "target", &target, None);
    let overlap_plan = hub_json(
        &overlapping_hub,
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset.asset_id,
        ],
    );
    assert_eq!(overlap_plan["ready"], json!(false), "{overlap_plan}");
    assert!(
        overlap_plan["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| {
                blocker["code"] == "package_dir_invalid"
                    && blocker["details"]["reason"] == "path_not_allowed"
            }),
        "{overlap_plan}"
    );

    #[cfg(unix)]
    {
        let real_hub = tmp.path().join("real-hub");
        fs::create_dir_all(&real_hub).unwrap();
        let link_hub = tmp.path().join("link-hub");
        std::os::unix::fs::symlink(&real_hub, &link_hub).unwrap();
        add_library(&link_hub, "source", &source, None);
        add_library(&link_hub, "target", &target, None);
        let symlink_plan = hub_json(
            &link_hub,
            &[
                "transfer",
                "plan",
                "--source",
                "source",
                "--target",
                "target",
                "--asset-id",
                &asset.asset_id,
            ],
        );
        assert_eq!(symlink_plan["ready"], json!(false), "{symlink_plan}");
        assert!(
            symlink_plan["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| {
                    blocker["code"] == "package_dir_invalid"
                        && blocker["details"]["reason"] == "symlink_not_allowed"
                }),
            "{symlink_plan}"
        );
    }
    target.stop();
}
