use super::support::*;
use super::*;

fn configure_switching(runtime: &Path, stub: &Stub) {
    let _ = run_json(
        runtime,
        &provider_set_args(
            "stub-a",
            &stub.endpoint,
            "model-a",
            "1",
            "text_embedding",
            "1",
            &[],
        ),
    );
    let _ = run_json(
        runtime,
        &provider_set_args(
            "stub-b",
            &stub.endpoint,
            "model-b",
            "2",
            "text_embedding",
            "2",
            &[],
        ),
    );
    configure_settings(runtime, "100", "2");
    set_policy(runtime, "text_embedding", "stub-a", true);

    let baseline_job = submit_text_batch(runtime);
    let baseline = wait_job(runtime, &baseline_job);
    assert_eq!(baseline.status, JobStatus::Succeeded, "{baseline:?}");
    assert_eq!(stub.calls_with_task_model("text_embedding", "model-a"), 2);
}

fn assert_switch_capabilities_before(runtime: &Path) {
    // Capabilities before any head: policy-resolved provider identity.
    let capabilities_before = run_json(runtime, &["analysis", "capabilities", "--json"]);
    let text_before = capabilities_before["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    assert_eq!(text_before["active_provider_id"], json!("stub-a"));
    assert_eq!(text_before["active_model"], json!("model-a"));
    assert_eq!(text_before["active_model_version"], json!("1"));
    assert_eq!(text_before["provider_state"], json!("ready"));
    assert!(text_before.get("active_head_generation").is_none());
    assert_eq!(text_before["active_space_id"].as_str().unwrap().len(), 64);
    assert_eq!(
        capabilities_before["active_heads"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

fn preview_switch_targets(runtime: &Path, tmp: &Path) -> String {
    // Preview accepts JSON and a file path; scope supports asset IDs.
    let targets_file = tmp.join("switch-targets.json");
    fs::write(
        &targets_file,
        serde_json::to_vec(&json!([
            {"task_kind": "text_embedding", "provider_id": "stub-b"}
        ]))
        .unwrap(),
    )
    .unwrap();
    let preview = run_json(
        runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            targets_file.to_str().unwrap(),
            "--json",
        ],
    );
    let target = &preview["targets"][0];
    assert_eq!(target["task_kind"], json!("text_embedding"));
    assert_eq!(target["provider_id"], json!("stub-b"));
    assert_eq!(target["model"], json!("model-b"));
    assert_eq!(target["model_version"], json!("2"));
    let space_b = target["space_id"].as_str().unwrap().to_string();
    assert_eq!(space_b.len(), 64);
    assert!(target.get("current_generation").is_none());
    assert_eq!(target["eligible_assets"], json!(2));
    assert_eq!(target["pending_units"], json!(2));
    assert_eq!(target["reusable_units"], json!(0));
    assert_eq!(target["restricted_units"], json!(0));
    assert_eq!(target["estimated_calls"], json!(2));
    assert_eq!(target["estimated_cost_cents"], json!(4));
    assert_eq!(target["external_calls"], json!(2));
    assert_eq!(target["local_calls"], json!(0));
    assert_eq!(preview["summary"]["targets"], json!(1));
    assert_eq!(preview["summary"]["pending_units"], json!(2));
    assert_eq!(preview["summary"]["estimated_cost_cents"], json!(4));

    // Unknown asset IDs are excluded from preview.
    let missing_asset = "018f4c2a-0000-7000-8000-0000000000ff";
    let preview_excluded = run_json(
        runtime,
        &[
            "analysis",
            "switch",
            "preview",
            "--targets",
            &targets_file.to_string_lossy(),
            "--asset-id",
            missing_asset,
            "--json",
        ],
    );
    assert_eq!(preview_excluded["targets"][0]["eligible_assets"], json!(0));
    assert_eq!(preview_excluded["targets"][0]["pending_units"], json!(0));
    assert_eq!(
        preview_excluded["targets"][0]["excluded"][0]["asset_id"],
        json!(missing_asset)
    );
    assert_eq!(
        preview_excluded["targets"][0]["excluded"][0]["reason"],
        json!("not_found")
    );
    space_b
}

fn submit_switch_and_verify_batch(
    runtime: &Path,
    assets: &[String],
    stub: &Stub,
    space_b: &str,
) -> String {
    // Submit with idempotency replay and conflict on different parameters.
    let raw_targets = json!([{"task_kind": "text_embedding", "provider_id": "stub-b"}]).to_string();
    let submitted = run_json(
        runtime,
        &[
            "analysis",
            "switch",
            "submit",
            "--targets",
            &raw_targets,
            "--idempotency-key",
            "cli-switch-1",
            "--json",
        ],
    );
    let submitted_target = &submitted["targets"][0];
    assert_eq!(submitted_target["task_kind"], json!("text_embedding"));
    assert_eq!(submitted_target["provider_id"], json!("stub-b"));
    assert_eq!(submitted_target["model"], json!("model-b"));
    assert_eq!(submitted_target["model_version"], json!("2"));
    assert_eq!(submitted_target["space_id"], json!(space_b));
    assert_eq!(submitted_target["submit"]["status"], json!("queued"));
    assert_eq!(submitted_target["submit"]["unit_count"], json!(2));
    assert_eq!(submitted_target["submit"]["reused_count"], json!(0));
    assert_eq!(submitted_target["submit"]["estimated_cost_cents"], json!(4));
    let switch_job_id = submitted_target["submit"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    let replay = run_json(
        runtime,
        &[
            "analysis",
            "switch",
            "submit",
            "--targets",
            &raw_targets,
            "--idempotency-key",
            "cli-switch-1",
            "--json",
        ],
    );
    assert_eq!(
        replay["targets"][0]["submit"]["job_id"],
        json!(switch_job_id)
    );
    let conflict = run_shiori(
        runtime,
        &[
            "analysis",
            "switch",
            "submit",
            "--targets",
            &raw_targets,
            "--asset-id",
            &assets[0],
            "--idempotency-key",
            "cli-switch-1",
            "--json",
        ],
    );
    assert!(!conflict.status.success());
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        stderr.contains("conflict")
            && stderr.contains("idempotency_key_reused_with_different_params"),
        "stderr: {stderr}"
    );

    let switch_job = wait_job(runtime, &switch_job_id);
    assert_eq!(switch_job.status, JobStatus::Succeeded, "{switch_job:?}");
    let JobResult::AnalysisBatch(batch) = switch_job.result.expect("job result") else {
        panic!("expected analysis batch result");
    };
    assert_eq!(batch.counts.total, 2);
    assert_eq!(batch.counts.succeeded, 2);
    assert_eq!(stub.calls_with_task_model("text_embedding", "model-b"), 2);

    switch_job_id
}

#[test]
fn cli_switch_preview_submit_activate_rollback_and_index_status() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let assets = seed_assets(
        &runtime,
        tmp.path(),
        &[
            ("switch-one", "CLI switch one"),
            ("switch-two", "CLI switch two"),
        ],
    );
    let stub = Stub::start();

    configure_switching(&runtime, &stub);
    assert_switch_capabilities_before(&runtime);

    let space_b = preview_switch_targets(&runtime, tmp.path());

    let switch_job_id = submit_switch_and_verify_batch(&runtime, &assets, &stub, &space_b);

    // First activation has no previous head; rollback removes it and falls back
    // to policy resolution.
    let head = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "activate",
            "--task-kind",
            "text_embedding",
            "--provider-id",
            "stub-b",
            "--json",
        ],
    );
    assert_eq!(head["active"]["provider_id"], json!("stub-b"));
    assert_eq!(head["active"]["model"], json!("model-b"));
    assert_eq!(head["active"]["model_version"], json!("2"));
    assert_eq!(head["active"]["generation"], json!(1));
    assert_eq!(head["active"]["space_id"], json!(space_b));
    assert_eq!(head["active"]["switch_job_id"], json!(switch_job_id));
    assert!(head.get("previous").is_none());

    let capabilities_after = run_json(&runtime, &["analysis", "capabilities", "--json"]);
    let text_after = capabilities_after["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task_kind"] == "text_embedding")
        .unwrap();
    assert_eq!(text_after["active_provider_id"], json!("stub-b"));
    assert_eq!(text_after["active_model"], json!("model-b"));
    assert_eq!(text_after["active_head_generation"], json!(1));
    assert_eq!(text_after["active_space_id"], json!(space_b));
    let active_heads = capabilities_after["active_heads"].as_array().unwrap();
    assert_eq!(active_heads.len(), 1);
    assert_eq!(active_heads[0]["task_kind"], json!("text_embedding"));
    assert_eq!(active_heads[0]["active"]["space_id"], json!(space_b));

    let status_b = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    let head_b_status = &status_b["heads"][0];
    assert_eq!(
        head_b_status["head"]["active"]["provider_id"],
        json!("stub-b")
    );
    assert_eq!(head_b_status["head"]["active"]["generation"], json!(1));
    assert!(head_b_status.get("previous_coverage").is_none());
    assert_eq!(head_b_status["coverage"]["covered_assets"], json!(2));
    assert_eq!(head_b_status["build_job"]["job_id"], json!(switch_job_id));
    assert_eq!(head_b_status["build_job"]["provider_id"], json!("stub-b"));
    assert_eq!(head_b_status["build_job"]["status"], json!("succeeded"));
    let space_b_active = status_b["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|space| space["space_id"] == space_b.as_str())
        .expect("space b active");
    assert_eq!(space_b_active["active"], json!(true));
    assert_eq!(space_b_active["previous"], json!(false));

    let fallback = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "rollback",
            "--task-kind",
            "text_embedding",
            "--expected-generation",
            "1",
            "--json",
        ],
    );
    assert_eq!(fallback["task_kind"], json!("text_embedding"));
    assert_eq!(fallback["fallback_to_policy"], json!(true));
    assert!(
        fallback.get("head").map(Value::is_null).unwrap_or(true),
        "fallback rollback should omit head: {fallback}"
    );

    let status_fallback = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    assert_eq!(status_fallback["heads"].as_array().unwrap().len(), 1);
    assert!(
        status_fallback["heads"][0]
            .get("head")
            .map(Value::is_null)
            .unwrap_or(true)
    );
    let spaces_fallback = status_fallback["spaces"].as_array().unwrap();
    let space_b_fallback = spaces_fallback
        .iter()
        .find(|space| space["space_id"] == space_b.as_str())
        .expect("space b kept after rollback");
    assert_eq!(space_b_fallback["active"], json!(false));
    assert_eq!(space_b_fallback["previous"], json!(false));
    assert!(space_b_fallback["usage"]["cost_cents"].as_u64().unwrap() >= 4);
    assert!(
        space_b_fallback["usage"]["total_calls"].as_u64().unwrap() >= 2,
        "old space usage must be retained: {space_b_fallback}"
    );
    let active_space_fallback = status_fallback["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|space| space["active"] == json!(true))
        .expect("policy-resolved active space");
    assert_eq!(active_space_fallback["provider_id"], json!("stub-a"));

    // Activate b again, then activate a to form a two-generation head.
    let head_b = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "activate",
            "--task-kind",
            "text_embedding",
            "--provider-id",
            "stub-b",
            "--json",
        ],
    );
    assert_eq!(head_b["active"]["generation"], json!(1));

    let head_a = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "activate",
            "--task-kind",
            "text_embedding",
            "--provider-id",
            "stub-a",
            "--expected-generation",
            "1",
            "--json",
        ],
    );
    assert_eq!(head_a["active"]["provider_id"], json!("stub-a"));
    assert_eq!(head_a["active"]["model"], json!("model-a"));
    assert_eq!(head_a["active"]["model_version"], json!("1"));
    assert_eq!(head_a["active"]["generation"], json!(2));
    let space_a = head_a["active"]["space_id"].as_str().unwrap().to_string();
    assert_eq!(head_a["previous"]["provider_id"], json!("stub-b"));
    assert_eq!(head_a["previous"]["generation"], json!(1));
    assert_eq!(head_a["previous"]["space_id"], json!(space_b));

    let status = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    assert_eq!(status["heads"].as_array().unwrap().len(), 1);
    let head_status = &status["heads"][0];
    assert_eq!(head_status["task_kind"], json!("text_embedding"));
    assert_eq!(
        head_status["head"]["active"]["provider_id"],
        json!("stub-a")
    );
    assert_eq!(head_status["head"]["active"]["generation"], json!(2));
    assert_eq!(
        head_status["head"]["previous"]["provider_id"],
        json!("stub-b")
    );
    assert_eq!(head_status["coverage"]["covered_assets"], json!(2));
    assert_eq!(head_status["coverage"]["applicable_assets"], json!(2));
    assert_eq!(head_status["previous_coverage"]["covered_assets"], json!(2));
    assert!(
        head_status
            .get("build_job")
            .map(Value::is_null)
            .unwrap_or(true),
        "no switch job targets active head stub-a: {head_status}"
    );

    let spaces = status["spaces"].as_array().unwrap();
    let space_b_view = spaces
        .iter()
        .find(|space| space["space_id"] == space_b.as_str())
        .expect("space b");
    assert_eq!(space_b_view["provider_id"], json!("stub-b"));
    assert_eq!(space_b_view["tasks"], json!(["text_embedding"]));
    assert_eq!(space_b_view["active"], json!(false));
    assert_eq!(space_b_view["previous"], json!(true));
    assert_eq!(space_b_view["coverage"][0]["applicable_assets"], json!(2));
    assert_eq!(space_b_view["coverage"][0]["covered_assets"], json!(2));
    assert!(space_b_view["usage"]["cost_cents"].as_u64().unwrap() >= 4);
    assert!(space_b_view["usage"]["external_calls"].as_u64().unwrap() >= 2);
    assert_eq!(space_b_view["usage"]["local_calls"], json!(0));
    assert_eq!(
        space_b_view["usage"]["external_calls"],
        space_b_view["usage"]["total_calls"]
    );

    let space_a_view = spaces
        .iter()
        .find(|space| space["space_id"] == space_a.as_str())
        .expect("space a");
    assert_eq!(space_a_view["provider_id"], json!("stub-a"));
    assert_eq!(space_a_view["active"], json!(true));
    assert_eq!(space_a_view["previous"], json!(false));
    assert!(space_a_view["usage"]["cost_cents"].as_u64().unwrap() >= 2);
    assert_eq!(space_a_view["usage"]["local_calls"], json!(0));
    assert_eq!(
        space_a_view["usage"]["external_calls"],
        space_a_view["usage"]["total_calls"]
    );

    assert!(status["usage_today"]["external_calls"].as_u64().unwrap() >= 4);
    assert!(
        status["usage_today"]["external_spent_cents"]
            .as_u64()
            .unwrap()
            >= 6
    );
    assert_eq!(status["usage_today"]["local_calls"], json!(0));
    assert_eq!(status["usage_today"]["local_spent_cents"], json!(0));

    // Human index status includes heads, previous generation coverage, spaces,
    // cost and external/local call split.
    let human_status = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
        ],
    );
    assert!(human_status.status.success());
    let text = String::from_utf8_lossy(&human_status.stdout);
    assert!(
        text.contains("Head task=text_embedding provider=stub-a"),
        "{text}"
    );
    assert!(text.contains("previous provider=stub-b"), "{text}");
    assert!(text.contains("previous_coverage"), "{text}");
    assert!(text.contains("Space "), "{text}");
    assert!(text.contains("cost_cents="), "{text}");
    assert!(text.contains("external_calls="), "{text}");
    assert!(text.contains("local_calls=0"), "{text}");

    // Rollback swaps active and previous and increments the generation.
    let rolled = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "rollback",
            "--task-kind",
            "text_embedding",
            "--expected-generation",
            "2",
            "--json",
        ],
    );
    assert_eq!(rolled["fallback_to_policy"], json!(false));
    assert_eq!(rolled["head"]["active"]["provider_id"], json!("stub-b"));
    assert_eq!(rolled["head"]["active"]["generation"], json!(3));
    assert_eq!(rolled["head"]["previous"]["provider_id"], json!("stub-a"));
    assert_eq!(rolled["head"]["previous"]["generation"], json!(2));

    let human_rollback = run_shiori(
        &runtime,
        &[
            "analysis",
            "switch",
            "rollback",
            "--task-kind",
            "text_embedding",
        ],
    );
    assert!(human_rollback.status.success());
    let text = String::from_utf8_lossy(&human_rollback.stdout);
    assert!(
        text.contains("Head task=text_embedding provider=stub-a")
            && text.contains("generation=4")
            && text.contains("previous provider=stub-b"),
        "{text}"
    );

    let stale = run_shiori(
        &runtime,
        &[
            "analysis",
            "switch",
            "rollback",
            "--task-kind",
            "text_embedding",
            "--expected-generation",
            "1",
            "--json",
        ],
    );
    assert!(!stale.status.success());
    let stderr = String::from_utf8_lossy(&stale.stderr);
    assert!(
        stderr.contains("conflict") && stderr.contains("stale_generation"),
        "stderr: {stderr}"
    );
}

#[test]
fn cli_switch_cancel_skips_queued_units_and_keeps_head_unset() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let _assets = seed_assets(
        &runtime,
        tmp.path(),
        &[
            ("cancel-one", "CLI cancel one"),
            ("cancel-two", "CLI cancel two"),
        ],
    );
    let stub = Stub::start();

    let _ = run_json(
        &runtime,
        &provider_set_args(
            "stub-c",
            &stub.endpoint,
            "model-c",
            "1",
            "text_embedding",
            "1",
            &[],
        ),
    );
    configure_settings(&runtime, "100", "1");
    set_policy(&runtime, "text_embedding", "stub-c", true);
    stub.block_task("text_embedding");

    let targets = json!([{"task_kind": "text_embedding", "provider_id": "stub-c"}]).to_string();
    let submitted = run_json(
        &runtime,
        &[
            "analysis",
            "switch",
            "submit",
            "--targets",
            &targets,
            "--json",
        ],
    );
    let job_id = submitted["targets"][0]["submit"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(submitted["targets"][0]["submit"]["unit_count"], json!(2));

    assert!(
        stub.wait_block_started(Duration::from_secs(10)),
        "in-flight switch unit did not reach the provider"
    );
    // Wait for the job to be observed running before cancelling.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let job = run_json(&runtime, &["job", "get", "--job-id", &job_id, "--json"]);
        if job["status"] == json!("running") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "job did not enter running: {job}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let cancel = run_json(
        &runtime,
        &[
            "job",
            "cancel",
            "--job-id",
            &job_id,
            "--reason",
            "switch no longer needed",
            "--json",
        ],
    );
    assert_eq!(cancel["previous_status"], json!("running"));
    assert_eq!(cancel["status"], json!("running"));
    assert_eq!(cancel["cancel_outcome"], json!("cancel_requested"));
    assert_eq!(cancel["cancelled"], json!(false));
    assert_eq!(cancel["reason"], json!("switch no longer needed"));

    stub.release();
    let finished = wait_job(&runtime, &job_id);
    assert_eq!(finished.status, JobStatus::Cancelled, "{finished:?}");
    assert_eq!(
        stub.calls_with_task_model("text_embedding", "model-c"),
        1,
        "queued pinned units must not be dispatched after cancellation"
    );

    let status = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "status",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    assert!(
        status["heads"][0]
            .get("head")
            .map(Value::is_null)
            .unwrap_or(true),
        "cancelled build must not change the head: {status}"
    );
    let space = status["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|space| space["provider_id"] == "stub-c")
        .expect("in-flight result space");
    assert_eq!(space["coverage"][0]["covered_assets"], json!(1));
    assert_eq!(space["usage"]["total_calls"], json!(1));
    assert_eq!(space["usage"]["cost_cents"], json!(1));
    assert_eq!(space["usage"]["external_calls"], json!(1));
    assert_eq!(status["usage_today"]["external_calls"], json!(1));
    assert_eq!(status["usage_today"]["external_spent_cents"], json!(1));
    assert_eq!(status["usage_today"]["local_calls"], json!(0));

    let again = run_json(&runtime, &["job", "cancel", "--job-id", &job_id, "--json"]);
    assert_eq!(again["cancel_outcome"], json!("already_cancelled"));
    assert_eq!(again["cancelled"], json!(true));
}
