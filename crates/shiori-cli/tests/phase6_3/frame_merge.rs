use super::support::*;
use super::*;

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
