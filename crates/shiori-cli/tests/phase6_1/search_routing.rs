use super::support::*;
use super::*;

fn assert_hub_paging_and_cursor_conflicts(hub_dir: &Path, alpha: &Core, shared_a: &ImportedAsset) {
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
        let page = hub_json(hub_dir, &arg_refs);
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
    let first = hub_json(hub_dir, &["search", "paging", "--limit", "2"]);
    let first_cursor = first["next_cursor"].as_str().expect("cursor").to_string();
    let mismatch = hub_failure(
        hub_dir,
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
        hub_dir,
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
        hub_dir,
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
}

fn assert_hub_routed_reads(
    hub_dir: &Path,
    tmp: &Path,
    alpha: &Core,
    shared_a: &ImportedAsset,
    alpha_x: &[u8],
) {
    // Routed reads return library ownership and read from the right Core.
    let asset_get = hub_json(
        hub_dir,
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
        hub_dir,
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
    let preview_path = tmp.join("route-preview.png");
    let preview_read = hub_json(
        hub_dir,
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

    let content_path = tmp.join("route-content.png");
    let content_read = hub_json(
        hub_dir,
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
        fs::read(&content_path).expect("content bytes").as_slice(),
        alpha_x,
        "routed content read must return the original alpha bytes"
    );
    let content_inspect = hub_json(
        hub_dir,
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

    assert_hub_paging_and_cursor_conflicts(&hub_dir, &alpha, &shared_a);

    assert_hub_routed_reads(&hub_dir, tmp.path(), &alpha, &shared_a, &alpha_x);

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
