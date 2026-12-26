use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use shiori_api::{
    ApiClient, AssetGetRequest, AssetsGetParams, MetadataPatch, MetadataUpdateMode,
    UpdateMetadataItem, UpdateMetadataParams,
};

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
        panic!(
            "shiori-core binary not found at {}; run cargo test --workspace",
            candidate.display()
        );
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

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn make_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    fn adler32(bytes: &[u8]) -> u32 {
        let mut a = 1u32;
        let mut b = 0u32;
        for byte in bytes {
            a = (a + *byte as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    fn chunk(kind: &[u8; 4], data: &[u8], output: &mut Vec<u8>) {
        output.extend_from_slice(&(data.len() as u32).to_be_bytes());
        output.extend_from_slice(kind);
        output.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(kind);
        crc_input.extend_from_slice(data);
        output.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0u8);
        let start = y * width as usize * 4;
        raw.extend_from_slice(&rgba[start..start + width as usize * 4]);
    }
    let mut zlib = vec![0x78, 0x01];
    let mut offset = 0usize;
    while offset < raw.len() {
        let end = (offset + 65535).min(raw.len());
        let slice = &raw[offset..end];
        zlib.push(if end == raw.len() { 1 } else { 0 });
        let len = slice.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(slice);
        offset = end;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr, &mut png);
    chunk(b"IDAT", &zlib, &mut png);
    chunk(b"IEND", &[], &mut png);
    png
}

fn asset_view(admin: &mut ApiClient, asset_id: &str) -> shiori_api::AssetView {
    admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items
        .remove(0)
        .asset
        .expect("asset")
}

#[test]
fn cli_metadata_collections_policies_tags_terms_audit_jobs_search_and_coverage() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(&samples).unwrap();
    let png = make_png(64, 64, &vec![140u8; 64 * 64 * 4]);
    for name in ["a.png", "b.png"] {
        fs::write(samples.join(name), &png).unwrap();
    }
    let manifest_path = tmp.path().join("manifest.json");
    let manifest = json!({
        "items": [
            {
                "source": "a.png",
                "metadata": {"title": "CLI 资产 A", "tags": ["标签A"]},
                "frame_structure": {"mode": "single"}
            },
            {
                "source": "b.png",
                "metadata": {"title": "CLI 资产 B", "tags": ["标签B"]},
                "frame_structure": {"mode": "single"}
            }
        ]
    });
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

    let started = run_json(
        &runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(started["started"], json!(true));
    let root = run_json(
        &runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let plan = run_json(
        &runtime,
        &[
            "import",
            "plan",
            "--root-id",
            &root_id,
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ],
    );
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = run_json(
        &runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    let import_job_id = commit["job_id"].as_str().unwrap().to_string();
    let items = commit["result"]["import_commit"]["items"]
        .as_array()
        .unwrap();
    let a = items[0]["asset_id"].as_str().unwrap().to_string();
    let b = items[1]["asset_id"].as_str().unwrap().to_string();

    // Metadata update (dry_run + fill_missing), idempotent actual update and revert.
    let dry_run = run_json(
        &runtime,
        &[
            "metadata",
            "update",
            "--asset-id",
            &a,
            "--expected-metadata-revision",
            "1",
            "--mode",
            "fill_missing",
            "--patch",
            r#"{"series":"系列A","notes":"说明"}"#,
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(dry_run["dry_run"], json!(true));
    assert_eq!(dry_run["status"], json!("succeeded"));
    assert_eq!(dry_run["items"][0]["status"], json!("would_update"));
    assert_eq!(dry_run["items"][0]["applied"], json!(false));
    assert_eq!(dry_run["items"][0]["metadata_revision"], json!(1));
    assert_eq!(
        dry_run["items"][0]["changed_fields"],
        json!(["series", "notes"])
    );

    let dry_run_text = run_shiori(
        &runtime,
        &[
            "metadata",
            "update",
            "--asset-id",
            &a,
            "--expected-metadata-revision",
            "1",
            "--mode",
            "fill_missing",
            "--patch",
            r#"{"series":"系列A","notes":"说明"}"#,
            "--dry-run",
        ],
    );
    assert!(dry_run_text.status.success());
    let text = String::from_utf8_lossy(&dry_run_text.stdout);
    assert!(text.contains("Status: succeeded"));
    assert!(text.contains("would_update"));

    let update_args = [
        "metadata",
        "update",
        "--asset-id",
        a.as_str(),
        "--expected-metadata-revision",
        "1",
        "--mode",
        "fill_missing",
        "--patch",
        r#"{"series":"系列A","notes":"说明"}"#,
        "--idempotency-key",
        "cli-meta-1",
        "--json",
    ];
    let updated = run_json(&runtime, &update_args);
    assert_eq!(updated["items"][0]["status"], json!("updated"));
    assert_eq!(updated["items"][0]["metadata_revision"], json!(2));
    assert_eq!(
        updated["items"][0]["changed_fields"],
        json!(["series", "notes"])
    );
    let replayed = run_json(&runtime, &update_args);
    assert_eq!(replayed, updated);

    let reverted = run_json(
        &runtime,
        &[
            "metadata",
            "revert",
            "--asset-id",
            &a,
            "--expected-metadata-revision",
            "2",
            "--to-revision",
            "1",
            "--field",
            "notes",
            "--json",
        ],
    );
    assert_eq!(reverted["items"][0]["status"], json!("updated"));
    assert_eq!(reverted["items"][0]["metadata_revision"], json!(3));
    assert_eq!(reverted["items"][0]["changed_fields"], json!(["notes"]));

    // Batch items file form.
    let items_file = tmp.path().join("metadata_items.json");
    fs::write(
        &items_file,
        serde_json::to_vec(&json!([{
            "asset_id": b,
            "expected_metadata_revision": 1,
            "patch": { "summary": "批量摘要" }
        }]))
        .unwrap(),
    )
    .unwrap();
    let batch_dry = run_json(
        &runtime,
        &[
            "metadata",
            "update",
            "--items",
            items_file.to_str().unwrap(),
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(batch_dry["items"][0]["status"], json!("would_update"));
    assert_eq!(batch_dry["items"][0]["changed_fields"], json!(["summary"]));

    // Extract metadata written by an AI data session, then accept it via CLI review.
    let ai_session = run_json(
        &runtime,
        &[
            "session",
            "issue",
            "--subject",
            "cli-ai",
            "--adapter",
            "mcp",
            "--tier",
            "metadata_write",
            "--principal-kind",
            "ai",
            "--json",
        ],
    );
    let token = ai_session["token"].as_str().unwrap().to_string();
    let mut data = ApiClient::connect_data(&runtime, &token).expect("data client");
    data.assets_update_metadata(
        &UpdateMetadataParams {
            approval_id: None,
            dry_run: None,
            atomic: None,
            items: vec![UpdateMetadataItem {
                asset_id: b.clone(),
                expected_metadata_revision: 1,
                expected_version: None,
                mode: Some(MetadataUpdateMode::Merge),
                patch: MetadataPatch {
                    category: Some("分类".to_string()),
                    ..MetadataPatch::default()
                },
            }],
        },
        None,
    )
    .expect("ai metadata update");
    let reviewed = run_json(
        &runtime,
        &[
            "metadata",
            "review",
            "--asset-id",
            &b,
            "--expected-metadata-revision",
            "2",
            "--field",
            "category",
            "--json",
        ],
    );
    assert_eq!(reviewed["items"][0]["status"], json!("reviewed"));
    assert_eq!(reviewed["items"][0]["applied"], json!(true));
    assert_eq!(reviewed["items"][0]["fields"], json!(["category"]));
    let reviewed_again = run_json(
        &runtime,
        &[
            "metadata",
            "review",
            "--asset-id",
            &b,
            "--expected-metadata-revision",
            "2",
            "--field",
            "category",
            "--json",
        ],
    );
    assert_eq!(reviewed_again["items"][0]["status"], json!("unchanged"));
    let mut admin = ApiClient::connect_admin(&runtime).expect("admin client");
    let a_view = asset_view(&mut admin, &a);
    assert_eq!(a_view.metadata_revision, 3);
    assert_eq!(a_view.metadata.fields.series.as_deref(), Some("系列A"));
    assert!(a_view.metadata.fields.notes.is_none());
    let b_view = asset_view(&mut admin, &b);
    assert_eq!(b_view.metadata_revision, 2);
    assert_eq!(b_view.metadata.fields.category.as_deref(), Some("分类"));
    assert_eq!(
        b_view
            .metadata
            .field_sources
            .get("category")
            .and_then(|source| source.review_status),
        Some(shiori_api::ReviewStatus::Accepted)
    );

    // Collections: create, list, add, search filters, coverage/batch scope, rename/remove/delete.
    let created = run_json(
        &runtime,
        &[
            "collection",
            "create",
            "--name",
            "集合甲",
            "--description",
            "测试集合",
            "--json",
        ],
    );
    let collection_id = created["operations"][0]["collection_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(created["operations"][0]["revision"], json!(1));
    let listed = run_json(&runtime, &["collection", "list", "--json"]);
    assert_eq!(
        listed["collections"][0]["collection_id"],
        json!(collection_id)
    );
    assert_eq!(listed["collections"][0]["name"], json!("集合甲"));
    let listed_text = run_shiori(&runtime, &["collection", "list"]);
    assert!(listed_text.status.success());
    assert!(String::from_utf8_lossy(&listed_text.stdout).contains("集合甲"));

    let added = run_json(
        &runtime,
        &[
            "collection",
            "add",
            "--collection-id",
            &collection_id,
            "--asset-id",
            &format!("{a},{b}"),
            "--json",
        ],
    );
    assert_eq!(added["operations"][0]["added"], json!([a, b]));
    assert_eq!(added["operations"][0]["revision"], json!(2));

    let search_collection = run_json(
        &runtime,
        &["search", "--collection", &collection_id, "--json"],
    );
    assert_eq!(search_collection["items"].as_array().unwrap().len(), 2);
    let search_series = run_json(
        &runtime,
        &[
            "search",
            "--collection",
            &collection_id,
            "--series",
            "系列A",
            "--json",
        ],
    );
    let series_items = search_series["items"].as_array().unwrap();
    assert_eq!(series_items.len(), 1);
    assert_eq!(series_items[0]["asset_id"], json!(a));
    assert_eq!(series_items[0]["series"], json!("系列A"));
    let search_series_text = run_shiori(
        &runtime,
        &[
            "search",
            "--collection",
            &collection_id,
            "--series",
            "系列A",
        ],
    );
    assert!(search_series_text.status.success());
    assert!(String::from_utf8_lossy(&search_series_text.stdout).contains("series: 系列A"));
    let search_category = run_json(
        &runtime,
        &[
            "search",
            "--collection",
            &collection_id,
            "--category",
            "分类",
            "--json",
        ],
    );
    let category_items = search_category["items"].as_array().unwrap();
    assert_eq!(category_items.len(), 1);
    assert_eq!(category_items[0]["asset_id"], json!(b));
    assert_eq!(category_items[0]["title"], json!("CLI 资产 B"));
    let search_category_text = run_shiori(
        &runtime,
        &[
            "search",
            "--collection",
            &collection_id,
            "--category",
            "分类",
        ],
    );
    assert!(search_category_text.status.success());
    assert!(
        String::from_utf8_lossy(&search_category_text.stdout).contains("\"category\":\"分类\"")
    );
    let search_missing = run_json(
        &runtime,
        &[
            "search",
            "--collection",
            &collection_id,
            "--missing-field",
            "series",
            "--json",
        ],
    );
    let missing_items = search_missing["items"].as_array().unwrap();
    assert_eq!(missing_items.len(), 1);
    assert_eq!(missing_items[0]["asset_id"], json!(b));

    let coverage = run_json(
        &runtime,
        &[
            "analysis",
            "coverage",
            "--collection",
            &collection_id,
            "--json",
        ],
    );
    assert_eq!(coverage["collection_id"], json!(collection_id));
    assert_eq!(coverage["total_active"], json!(2));
    let preview = run_json(
        &runtime,
        &[
            "analysis",
            "preview",
            "--task-kind",
            "semantic_analysis",
            "--collection-id",
            &collection_id,
            "--json",
        ],
    );
    assert_eq!(preview["eligible_assets"], json!(2));
    assert_eq!(preview["restricted_units"], json!(2));
    let submitted = run_json(
        &runtime,
        &[
            "analysis",
            "submit",
            "--task-kind",
            "semantic_analysis",
            "--collection-id",
            &collection_id,
            "--json",
        ],
    );
    assert_eq!(submitted["status"], json!("queued"));
    assert_eq!(submitted["unit_count"], json!(2));

    let renamed = run_json(
        &runtime,
        &[
            "collection",
            "rename",
            "--collection-id",
            &collection_id,
            "--name",
            "集合乙",
            "--expected-revision",
            "2",
            "--json",
        ],
    );
    assert_eq!(renamed["operations"][0]["revision"], json!(3));
    let removed = run_json(
        &runtime,
        &[
            "collection",
            "remove",
            "--collection-id",
            &collection_id,
            "--asset-id",
            &a,
            "--json",
        ],
    );
    assert_eq!(removed["operations"][0]["removed"], json!([a]));
    assert_eq!(removed["operations"][0]["revision"], json!(4));
    let deleted = run_json(
        &runtime,
        &[
            "collection",
            "delete",
            "--collection-id",
            &collection_id,
            "--expected-revision",
            "4",
            "--json",
        ],
    );
    assert_eq!(deleted["operations"][0]["status"], json!("applied"));
    let listed = run_json(&runtime, &["collection", "list", "--json"]);
    assert!(listed["collections"].as_array().unwrap().is_empty());

    // Field policies.
    let policies = run_json(&runtime, &["field-policy", "list", "--json"]);
    assert_eq!(policies["policies"].as_array().unwrap().len(), 10);
    let notes_policy = run_json(
        &runtime,
        &["field-policy", "get", "--field", "notes", "--json"],
    );
    assert_eq!(notes_policy["mode"], json!("open"));
    let restricted = run_json(
        &runtime,
        &[
            "field-policy",
            "set",
            "--field",
            "notes",
            "--mode",
            "restricted",
            "--allowed-kinds",
            "human",
            "--json",
        ],
    );
    assert_eq!(restricted["mode"], json!("restricted"));
    assert_eq!(restricted["allowed_kinds"], json!(["human"]));
    let opened = run_json(
        &runtime,
        &[
            "field-policy",
            "set",
            "--field",
            "notes",
            "--mode",
            "open",
            "--json",
        ],
    );
    assert_eq!(opened["mode"], json!("open"));
    assert_eq!(opened["allowed_kinds"], json!([]));

    // Tag promotion policy commands.
    let promotion = run_json(&runtime, &["tag-promotion", "get", "--json"]);
    assert_eq!(promotion["enabled"], json!(false));
    assert_eq!(promotion["min_confidence"], json!(0.8));
    let promotion_set = run_json(
        &runtime,
        &[
            "tag-promotion",
            "set",
            "--enabled",
            "true",
            "--min-confidence",
            "0.9",
            "--json",
        ],
    );
    assert_eq!(promotion_set["enabled"], json!(true));
    assert_eq!(promotion_set["min_confidence"], json!(0.9));
    let promotions = run_json(&runtime, &["tag-promotion", "list", "--json"]);
    assert!(promotions["promotions"].as_array().unwrap().is_empty());
    let missing_revert = run_shiori(
        &runtime,
        &[
            "tag-promotion",
            "revert",
            "--batch-key",
            "missing-batch",
            "--dry-run",
        ],
    );
    assert!(!missing_revert.status.success());
    assert!(
        String::from_utf8_lossy(&missing_revert.stderr).contains("not_found"),
        "stderr: {}",
        String::from_utf8_lossy(&missing_revert.stderr)
    );

    // Controlled terms.
    run_json(&runtime, &["controlled-terms", "list", "--json"]);
    let term = run_json(
        &runtime,
        &[
            "controlled-terms",
            "set",
            "--canonical",
            "受击反馈",
            "--alias",
            "hit feedback,impact feedback",
            "--json",
        ],
    );
    assert_eq!(term["term"]["canonical"], json!("受击反馈"));
    assert_eq!(
        term["term"]["aliases"],
        json!(["hit feedback", "impact feedback"])
    );
    let terms = run_json(&runtime, &["controlled-terms", "list", "--json"]);
    assert!(terms["terms"].as_array().unwrap().iter().any(|entry| {
        entry["canonical"] == json!("受击反馈")
            && entry["aliases"] == json!(["hit feedback", "impact feedback"])
    }));

    // Audit read and job list.
    let audit = run_json(
        &runtime,
        &[
            "audit",
            "read",
            "--command",
            "assets.update_metadata",
            "--limit",
            "50",
            "--json",
        ],
    );
    let events = audit["events"].as_array().unwrap();
    assert!(!events.is_empty());
    assert!(
        events
            .iter()
            .all(|event| event["command"] == json!("assets.update_metadata"))
    );
    assert!(audit["next_seq"].as_u64().unwrap() >= events.last().unwrap()["seq"].as_u64().unwrap());

    let jobs = run_json(
        &runtime,
        &[
            "job",
            "list",
            "--kind",
            "import_commit",
            "--status",
            "succeeded",
            "--limit",
            "1",
            "--json",
        ],
    );
    let jobs_list = jobs["jobs"].as_array().unwrap();
    assert_eq!(jobs_list.len(), 1);
    assert_eq!(jobs_list[0]["job_id"], json!(import_job_id));

    let _ = run_shiori(&runtime, &["core", "stop", "--json"]);
}
