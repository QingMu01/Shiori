use super::support::*;
use super::*;

#[test]
fn cli_provider_deployment_validation_and_capabilities() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let assets = seed_assets(&runtime, tmp.path(), &[("one", "CLI 4.2 asset")]);
    let asset_id = assets[0].as_str();
    let stub = Stub::start();

    // Hybrid requires explicit local capabilities and they must be a subset.
    let invalid_hybrid = run_shiori(
        &runtime,
        &provider_set_args(
            "bad-hybrid",
            &stub.endpoint,
            "model",
            "1",
            "text_embedding",
            "1",
            &["--deployment", "hybrid"],
        ),
    );
    assert!(!invalid_hybrid.status.success());
    let stderr = String::from_utf8_lossy(&invalid_hybrid.stderr);
    assert!(
        stderr.contains("invalid_request")
            && stderr.contains("invalid_value")
            && stderr.contains("local_capabilities"),
        "stderr: {stderr}"
    );

    let invalid_hybrid_subset = run_shiori(
        &runtime,
        &provider_set_args(
            "bad-hybrid-subset",
            &stub.endpoint,
            "model",
            "1",
            "text_embedding",
            "1",
            &[
                "--deployment",
                "hybrid",
                "--local-capability",
                "visual_embedding",
            ],
        ),
    );
    assert!(!invalid_hybrid_subset.status.success());
    assert!(
        String::from_utf8_lossy(&invalid_hybrid_subset.stderr).contains("local_capabilities"),
        "stderr: {}",
        String::from_utf8_lossy(&invalid_hybrid_subset.stderr)
    );

    // Local providers must not declare a local subset; external providers neither.
    for deployment in ["local", "external"] {
        let invalid = run_shiori(
            &runtime,
            &provider_set_args(
                &format!("bad-{deployment}"),
                &stub.endpoint,
                "model",
                "1",
                "text_embedding",
                "1",
                &[
                    "--deployment",
                    deployment,
                    "--local-capability",
                    "text_embedding",
                ],
            ),
        );
        assert!(!invalid.status.success());
        assert!(
            String::from_utf8_lossy(&invalid.stderr).contains("local_capabilities"),
            "stderr: {}",
            String::from_utf8_lossy(&invalid.stderr)
        );
    }

    // Shared image/text space requires both embedding capabilities.
    let invalid_shared = run_shiori(
        &runtime,
        &provider_set_args(
            "bad-shared",
            &stub.endpoint,
            "model",
            "1",
            "text_embedding",
            "1",
            &["--shared-image-text-space"],
        ),
    );
    assert!(!invalid_shared.status.success());
    let stderr = String::from_utf8_lossy(&invalid_shared.stderr);
    assert!(
        stderr.contains("shared_image_text_space"),
        "stderr: {stderr}"
    );

    // Valid local, hybrid, shared external and disabled external providers.
    let local = run_json(
        &runtime,
        &provider_set_args(
            "local-p",
            &stub.endpoint,
            "local-model",
            "1",
            "text_embedding,visual_embedding",
            "2",
            &["--deployment", "local"],
        ),
    );
    assert_eq!(local["provider"]["deployment"], json!("local"));
    assert_eq!(local["provider"]["local_capabilities"], json!(null));

    let hybrid = run_json(
        &runtime,
        &provider_set_args(
            "hybrid-p",
            &stub.endpoint,
            "hybrid-model",
            "3",
            "text_embedding,visual_embedding",
            "1",
            &[
                "--deployment",
                "hybrid",
                "--local-capability",
                "text_embedding",
            ],
        ),
    );
    assert_eq!(hybrid["provider"]["deployment"], json!("hybrid"));
    assert_eq!(
        hybrid["provider"]["local_capabilities"],
        json!(["text_embedding"])
    );

    let shared = run_json(
        &runtime,
        &provider_set_args(
            "shared-p",
            &stub.endpoint,
            "shared-model",
            "1",
            "text_embedding,visual_embedding",
            "1",
            &["--shared-image-text-space"],
        ),
    );
    assert_eq!(shared["provider"]["shared_image_text_space"], json!(true));
    assert_eq!(shared["provider"]["deployment"], json!(null));

    let disabled = run_json(
        &runtime,
        &provider_set_args(
            "disabled-p",
            &stub.endpoint,
            "disabled-model",
            "1",
            "text_embedding",
            "1",
            &["--enabled", "false"],
        ),
    );
    assert_eq!(disabled["provider"]["enabled"], json!(false));

    let capabilities = run_json(&runtime, &["analysis", "capabilities", "--json"]);
    assert_eq!(capabilities["active_heads"], json!([]));
    let providers = capabilities["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 4);

    let local_view = find_provider(providers, "local-p");
    assert_eq!(local_view["deployment"], json!("local"));
    assert_eq!(local_view["shared_image_text_space"], json!(false));
    assert_eq!(local_view["tasks"].as_array().unwrap().len(), 2);
    for task in local_view["tasks"].as_array().unwrap() {
        assert_eq!(task["locality"], json!("local"));
        assert_eq!(task["requires_outbound"], json!(false));
    }

    let hybrid_view = find_provider(providers, "hybrid-p");
    assert_eq!(hybrid_view["deployment"], json!("hybrid"));
    assert_eq!(hybrid_view["local_capabilities"], json!(["text_embedding"]));
    let hybrid_tasks = hybrid_view["tasks"].as_array().unwrap();
    let hybrid_text = hybrid_tasks
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    assert_eq!(hybrid_text["locality"], json!("local"));
    assert_eq!(hybrid_text["requires_outbound"], json!(false));
    let hybrid_visual = hybrid_tasks
        .iter()
        .find(|task| task["task_kind"] == "visual_embedding")
        .unwrap();
    assert_eq!(hybrid_visual["locality"], json!("external"));
    assert_eq!(hybrid_visual["requires_outbound"], json!(true));

    let shared_view = find_provider(providers, "shared-p");
    assert_eq!(shared_view["deployment"], json!("external"));
    assert_eq!(shared_view["shared_image_text_space"], json!(true));
    let shared_tasks = shared_view["tasks"].as_array().unwrap();
    let shared_text = shared_tasks
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    let shared_visual = shared_tasks
        .iter()
        .find(|task| task["task_kind"] == "visual_embedding")
        .unwrap();
    for task in [shared_text, shared_visual] {
        assert_eq!(task["locality"], json!("external"));
        assert_eq!(task["requires_outbound"], json!(true));
        assert_eq!(task["space_id"].as_str().unwrap().len(), 64);
    }
    assert_eq!(shared_text["space_id"], shared_visual["space_id"]);

    let disabled_view = find_provider(providers, "disabled-p");
    assert_eq!(disabled_view["enabled"], json!(false));
    assert_eq!(disabled_view["tasks"][0]["locality"], json!("external"));

    // Task rows report the policy-resolved provider, locality and state; no
    // index head is active yet. Policy resolution picks the first enabled
    // capable provider (hybrid-p) whose text task runs locally.
    let tasks = capabilities["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 5);
    let text_task = tasks
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    assert_eq!(text_task["provider_state"], json!("ready"));
    assert_eq!(text_task["active_provider_id"], json!("hybrid-p"));
    assert_eq!(text_task["active_model"], json!("hybrid-model"));
    assert_eq!(text_task["active_model_version"], json!("3"));
    assert_eq!(text_task["local"], json!(true));
    assert_eq!(text_task["requires_outbound"], json!(false));
    assert!(text_task.get("active_head_generation").is_none());
    assert_eq!(text_task["active_space_id"].as_str().unwrap().len(), 64);
    assert_eq!(capabilities["summary"]["total_active"], json!(1));
    assert_eq!(
        capabilities["summary"]["task_coverage"]
            .as_array()
            .unwrap()
            .len(),
        5
    );

    // Human output lists provider deployment/local/external tasks and heads.
    let human = run_shiori(&runtime, &["analysis", "capabilities"]);
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(
        text.contains(
            "Provider local-p deployment=local enabled=true model=local-model@1 shared_image_text_space=false local_tasks=[text_embedding,visual_embedding] external_tasks=[]"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "Provider hybrid-p deployment=hybrid enabled=true model=hybrid-model@3 shared_image_text_space=false local_tasks=[text_embedding] external_tasks=[visual_embedding]"
        ),
        "{text}"
    );
    assert!(text.contains("shared_image_text_space=true"), "{text}");
    assert!(text.contains("Summary: total_active=1"), "{text}");

    // Local targets report local calls with zero external calls and work with
    // outbound_authorized = false.
    set_policy(&runtime, "text_embedding", "local-p", false);
    let targets = json!([{"task_kind": "text_embedding", "provider_id": "local-p"}]).to_string();
    let preview_local = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            &targets,
            "--asset-id",
            asset_id,
            "--json",
        ],
    );
    assert_eq!(preview_local["targets"][0]["provider_id"], json!("local-p"));
    assert_eq!(preview_local["targets"][0]["pending_units"], json!(1));
    assert_eq!(preview_local["targets"][0]["estimated_calls"], json!(1));
    assert_eq!(
        preview_local["targets"][0]["estimated_cost_cents"],
        json!(2)
    );
    assert_eq!(preview_local["targets"][0]["external_calls"], json!(0));
    assert_eq!(preview_local["targets"][0]["local_calls"], json!(1));
    assert_eq!(preview_local["summary"]["local_calls"], json!(1));
    assert_eq!(preview_local["summary"]["external_calls"], json!(0));

    // Disabled providers stay restricted in preview.
    set_policy(&runtime, "text_embedding", "disabled-p", true);
    let disabled_targets =
        json!([{"task_kind": "text_embedding", "provider_id": "disabled-p"}]).to_string();
    let preview_disabled = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            &disabled_targets,
            "--asset-id",
            asset_id,
            "--json",
        ],
    );
    assert_eq!(preview_disabled["targets"][0]["pending_units"], json!(0));
    assert_eq!(preview_disabled["targets"][0]["restricted_units"], json!(1));
    assert_eq!(preview_disabled["targets"][0]["estimated_calls"], json!(0));
    assert_eq!(
        preview_disabled["targets"][0]["estimated_cost_cents"],
        json!(0)
    );
    assert_eq!(
        preview_disabled["targets"][0]["wait_reason"],
        json!("provider_disabled")
    );
    assert_eq!(preview_disabled["targets"][0]["external_calls"], json!(0));
    assert_eq!(preview_disabled["targets"][0]["local_calls"], json!(0));
}
