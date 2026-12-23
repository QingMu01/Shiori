mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use base64::Engine as _;
use common::{McpClient, sibling_bin, write_samples};
use serde_json::{Value, json};
use shiori_api::ApiClient;

fn shiori_bin() -> PathBuf {
    sibling_bin("shiori")
}

fn run_cli(runtime: &Path, args: &[&str]) -> Output {
    let output = Command::new(shiori_bin())
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", sibling_bin("shiori-core"))
        .output()
        .expect("run shiori");
    assert!(
        output.status.success(),
        "shiori {:?} failed: status={} stdout={} stderr={}",
        args,
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn parse_cli_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid CLI JSON ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn wait_core_ready(runtime: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(mut client) = ApiClient::connect_admin(runtime)
            && client.admin_server_info().is_ok()
        {
            return;
        }
        assert!(Instant::now() < deadline, "core did not become ready");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn wait_index_ready(runtime: &Path, expected: u64) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(mut admin) = ApiClient::connect_admin(runtime)
            && let Ok(result) = admin.assets_search(&shiori_api::SearchParams::default())
            && result.retrieval.coverage.total_active == expected
            && result.retrieval.coverage.lexical_indexed == expected
            && result.retrieval.coverage.derived_features_indexed == expected
        {
            return;
        }
        assert!(Instant::now() < deadline, "index did not become ready");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn decode_b64(value: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .expect("base64")
}

fn png_from_block(block: &Value) -> Vec<u8> {
    decode_b64(block["data"].as_str().expect("image data"))
}

fn result_item(response: &Value) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "rpc error: {response}"
    );
    let result = &response["result"];
    assert_eq!(result["isError"], json!(false), "tool error: {result}");
    result.clone()
}

#[test]
fn trial_handoff_cli_import_two_mcp_clients_restart_and_validator() {
    let tmp = tempfile::tempdir().expect("tmp");
    let samples_root = tmp.path().join("samples");
    let samples = write_samples(&samples_root);
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let library_str = library.to_string_lossy().into_owned();
    let runtime_str = runtime.to_string_lossy().into_owned();
    let samples_str = samples_root.to_string_lossy().into_owned();
    let manifest_str = samples.manifest_path.to_string_lossy().into_owned();

    // Empty directory -> CLI start, CLI import A-D, CLI issue read-only sessions.
    let started = parse_cli_json(&run_cli(
        &runtime,
        &["core", "start", "--library", &library_str, "--json"],
    ));
    assert_eq!(started["started"], json!(true));
    wait_core_ready(&runtime);
    let root_response = parse_cli_json(&run_cli(
        &runtime,
        &["import-root", "add", &samples_str, "--json"],
    ));
    let root_id = root_response["root"]["root_id"]
        .as_str()
        .unwrap()
        .to_string();
    let plan = parse_cli_json(&run_cli(
        &runtime,
        &[
            "import",
            "plan",
            "--root-id",
            &root_id,
            "--manifest",
            &manifest_str,
            "--json",
        ],
    ));
    assert_eq!(plan["success_count"], json!(4));
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let job = parse_cli_json(&run_cli(
        &runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    ));
    assert_eq!(job["status"], json!("succeeded"));
    let items = job["result"]["import_commit"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    let asset_id = |index: usize| items[index]["asset_id"].as_str().unwrap().to_string();
    let version_id = |index: usize| items[index]["version_id"].as_str().unwrap().to_string();
    let a_asset = asset_id(0);
    let a_version = version_id(0);
    let b_asset = asset_id(1);
    let b_version = version_id(1);
    let job_id = job["job_id"].as_str().unwrap().to_string();

    let session1 = parse_cli_json(&run_cli(
        &runtime,
        &[
            "session",
            "issue",
            "--subject",
            "trial-ai-1",
            "--adapter",
            "mcp",
            "--client",
            "trial-client-1",
            "--tier",
            "read_only",
            "--json",
        ],
    ));
    let token1 = session1["token"].as_str().unwrap().to_string();
    let session2 = parse_cli_json(&run_cli(
        &runtime,
        &[
            "session",
            "issue",
            "--subject",
            "trial-ai-2",
            "--adapter",
            "mcp",
            "--client",
            "trial-client-2",
            "--tier",
            "read_only",
            "--json",
        ],
    ));
    let token2 = session2["token"].as_str().unwrap().to_string();
    wait_index_ready(&runtime, 4);

    // Two independent stdio MCP clients (two sessions) see the same thirteen read-only tools.
    let mut client1 = McpClient::start(&runtime, &token1);
    client1.initialize_and_notify();
    let mut client2 = McpClient::start(&runtime, &token2);
    client2.initialize_and_notify();
    for client in [&mut client1, &mut client2] {
        let list = client.request("tools/list", json!({}));
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "search_assets",
                "get_assets",
                "get_previews",
                "read_content",
                "list_facets",
                "get_job",
                "export_assets",
                "find_similar",
                "manage_candidates",
                "cancel_job",
                "get_capabilities",
                "get_rights",
                "inspect_content"
            ]
        );
    }

    let search_args = json!({
        "query": "向上爆发",
        "filters": {
            "transparent": true,
            "cell_size": { "width": 64, "height": 64 },
            "playback_frame_count": 7,
            "fps": 12.0,
            "loop": false
        },
        "preview": { "kind": "contact_sheet", "inline": true, "columns": 4 }
    });
    let search1 = result_item(&client1.tools_call("search_assets", search_args.clone()));
    let search2 = result_item(&client2.tools_call("search_assets", search_args.clone()));
    for result in [&search1, &search2] {
        let structured = &result["structuredContent"];
        assert_eq!(structured["items"].as_array().unwrap().len(), 1);
        assert_eq!(structured["items"][0]["asset_id"], json!(a_asset));
        assert_eq!(structured["items"][0]["version_id"], json!(a_version));
        assert_eq!(
            structured["items"][0]["inline_preview"]["preview"]["frames"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
    }
    assert_eq!(
        search1["structuredContent"]["items"],
        search2["structuredContent"]["items"]
    );

    // Second call: request the filmstrip for the version, locate f04.
    let filmstrip = result_item(&client1.tools_call(
        "get_previews",
        json!({ "asset_id": a_asset, "version_id": a_version, "kind": "filmstrip" }),
    ));
    let preview = &filmstrip["structuredContent"]["preview"];
    assert_eq!(preview["kind"], json!("filmstrip"));
    assert_eq!(preview["version_id"], json!(a_version));
    let frames = preview["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 7);
    assert_eq!(frames[4]["frame_key"], json!("f04"));
    assert_eq!(frames[4]["label"], json!(5));
    assert_eq!(
        frames[4]["source_rect"],
        json!({ "x": 0, "y": 64, "width": 64, "height": 64 })
    );
    let preview_id = preview["preview_id"].as_str().unwrap().to_string();
    let preview_uri = format!("shiori://preview/{preview_id}");

    // Retrieve original image + playback info.
    let assets_info = result_item(
        &client1.tools_call("get_assets", json!({ "items": [{ "asset_id": a_asset }] })),
    );
    let a_view = &assets_info["structuredContent"]["items"][0]["asset"];
    assert_eq!(a_view["selected_version_id"], json!(a_version));
    assert_eq!(
        a_view["version"]["frame_structure_summary"]["playback_frame_count"],
        json!(7)
    );
    assert_eq!(
        a_view["version"]["frame_structure_summary"]["fps"],
        json!(12.0)
    );
    assert_eq!(
        a_view["version"]["frame_structure_summary"]["loop"],
        json!(false)
    );
    assert_eq!(
        a_view["version"]["sequences"][0]["frames"]
            .as_array()
            .unwrap()
            .len(),
        7
    );

    let content_result = result_item(&client1.tools_call(
        "read_content",
        json!({ "asset_id": a_asset, "version_id": a_version }),
    ));
    let content_blocks = content_result["content"].as_array().unwrap();
    let image_block = content_blocks
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    let original_bytes = png_from_block(image_block);
    assert_eq!(common::sha256_hex(&original_bytes), samples.atlas_sha256);
    assert_eq!(
        content_result["structuredContent"]["sha256"],
        json!(samples.atlas_sha256)
    );

    // Resource reads are tied to the current MCP session and stable across clients.
    let content_uri = format!("shiori://content/{a_asset}/{a_version}/primary");
    let content_resource = client2.resources_read(&content_uri);
    assert!(content_resource["error"].is_null());
    let content_blob = decode_b64(
        content_resource["result"]["contents"][0]["blob"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(content_blob, original_bytes);
    let preview_resource = client2.resources_read(&preview_uri);
    assert!(preview_resource["error"].is_null());
    assert_eq!(
        preview_resource["result"]["contents"][0]["_meta"]["shiori"]["preview"]["preview_id"],
        json!(preview_id)
    );

    // Restart one MCP client: same token/session still resolves the same IDs.
    let mut client1_restarted = McpClient::start(&runtime, &token1);
    client1_restarted.initialize_and_notify();
    let restarted_search =
        result_item(&client1_restarted.tools_call("search_assets", search_args.clone()));
    assert_eq!(
        restarted_search["structuredContent"]["items"][0]["asset_id"],
        json!(a_asset)
    );
    assert_eq!(
        restarted_search["structuredContent"]["items"][0]["version_id"],
        json!(a_version)
    );
    assert_eq!(
        restarted_search["structuredContent"]["items"],
        search1["structuredContent"]["items"]
    );

    // Restart Core (CLI stop/start) while keeping the session and library.
    let stopped = parse_cli_json(&run_cli(&runtime, &["core", "stop", "--json"]));
    assert_eq!(stopped["stopped"], json!(true));
    let restarted = parse_cli_json(&run_cli(
        &runtime,
        &["core", "start", "--library", &library_str, "--json"],
    ));
    assert_eq!(restarted["started"], json!(true));
    wait_core_ready(&runtime);

    // Existing MCP processes reconnect per call; results and references match.
    let post_restart_search = result_item(&client2.tools_call("search_assets", search_args));
    assert_eq!(
        post_restart_search["structuredContent"]["items"],
        search1["structuredContent"]["items"]
    );
    let post_restart_preview = result_item(&client2.tools_call(
        "get_previews",
        json!({ "asset_id": a_asset, "version_id": a_version, "kind": "filmstrip" }),
    ));
    assert_eq!(
        post_restart_preview["structuredContent"]["preview"]["preview_id"],
        json!(preview_id)
    );
    let post_restart_job = result_item(&client2.tools_call("get_job", json!({ "job_id": job_id })));
    assert_eq!(
        post_restart_job["structuredContent"]["status"],
        json!("succeeded")
    );

    // Validator: A's original bytes with A's reference/playlist passes; the
    // same bytes with B's reference/playback info fail even though hashes match.
    let b_info = result_item(
        &client1_restarted.tools_call("get_assets", json!({ "items": [{ "asset_id": b_asset }] })),
    );
    let b_view = &b_info["structuredContent"]["items"][0]["asset"];
    let validate_pick = |asset_id: &str,
                         version_id: &str,
                         summary: &Value,
                         sequences: &Value,
                         bytes: &[u8]|
     -> Result<(), String> {
        if common::sha256_hex(bytes) != samples.atlas_sha256 {
            return Err("source sha256 mismatch".to_string());
        }
        if asset_id != a_asset || version_id != a_version {
            return Err("version reference mismatch".to_string());
        }
        let frames = sequences[0]["frames"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let expected: Vec<String> = (0..7).map(|index| format!("f{index:02}")).collect();
        let actual: Vec<String> = frames
            .iter()
            .map(|frame| frame.as_str().unwrap_or_default().to_string())
            .collect();
        if actual != expected {
            return Err("playback frame list mismatch".to_string());
        }
        if summary["playback_frame_count"] != json!(7)
            || summary["fps"] != json!(12.0)
            || summary["loop"] != json!(false)
        {
            return Err("playback parameters mismatch".to_string());
        }
        Ok(())
    };
    let a_summary = &a_view["version"]["frame_structure_summary"];
    let a_sequences = &a_view["version"]["sequences"];
    assert!(
        validate_pick(
            &a_asset,
            &a_version,
            a_summary,
            a_sequences,
            &original_bytes
        )
        .is_ok()
    );
    let b_summary = &b_view["version"]["frame_structure_summary"];
    let b_sequences = &b_view["version"]["sequences"];
    assert_eq!(
        b_view["version"]["technical_facts"]["sha256"],
        json!(samples.atlas_sha256)
    );
    assert_eq!(b_summary["playback_frame_count"], json!(8));
    let b_error = validate_pick(
        &b_asset,
        &b_version,
        b_summary,
        b_sequences,
        &original_bytes,
    )
    .expect_err("B reference with A bytes must fail validation");
    assert!(
        b_error.contains("version") || b_error.contains("playback"),
        "unexpected validation error: {b_error}"
    );

    // Stop the CLI-managed Core at the end.
    let stopped = parse_cli_json(&run_cli(&runtime, &["core", "stop", "--json"]));
    assert_eq!(stopped["stopped"], json!(true));
    let _ = runtime_str;
    drop(client1);
    drop(client1_restarted);
    drop(client2);
}

#[test]
fn mcp_dependency_boundary_does_not_reference_core_crate() {
    let manifest = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("read mcp Cargo.toml");
    assert!(
        !manifest.contains("shiori-core"),
        "shiori-mcp must not depend on shiori-core: {manifest}"
    );
    assert!(manifest.contains("shiori-api"));
    let main_source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"))
        .expect("read mcp main.rs");
    assert!(!main_source.contains("shiori_core"));
    assert!(!main_source.contains("catalog.db"));
    assert!(!main_source.contains("admin.token"));
}
