use super::support::*;
use super::*;

fn assert_merge_metadata_acl(core: &Core, asset: &Imported, hidden: &Imported) {
    // Hidden asset and hidden field ACL are enforced by Core without leaking values.
    let (_ai_session, _ai_token, mut ai) = issue_data(
        core,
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

    assert_merge_metadata_acl(&core, &asset, &hidden);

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
