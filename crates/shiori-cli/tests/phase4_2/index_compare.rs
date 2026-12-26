use super::support::*;
use super::*;

#[test]
fn cli_index_compare_frozen_samples_and_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (_library, runtime, _guard) = start_core(tmp.path());
    let assets = seed_assets(&runtime, tmp.path(), &[("compare-one", "ALPHA_MATCH")]);
    let asset_id = assets[0].clone();
    let stub = Stub::start();

    let _ = run_json(
        &runtime,
        &provider_set_args(
            "empty",
            &stub.endpoint,
            "model-empty",
            "1",
            "text_embedding",
            "1",
            &[],
        ),
    );
    let _ = run_json(
        &runtime,
        &provider_set_args(
            "good",
            &stub.endpoint,
            "model-good",
            "1",
            "text_embedding",
            "3",
            &[],
        ),
    );
    configure_settings(&runtime, "100", "2");
    set_policy(&runtime, "text_embedding", "good", true);

    let good_job = submit_text_batch(&runtime);
    let good = wait_job(&runtime, &good_job);
    assert_eq!(good.status, JobStatus::Succeeded, "{good:?}");
    assert_eq!(
        stub.calls_with_task_model("text_embedding", "model-good"),
        1
    );

    let status_before = run_json(&runtime, &["analysis", "index", "status", "--json"]);
    assert!(
        status_before["heads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|head| head["task_kind"] == "text_embedding")
            .and_then(|head| head.get("head"))
            .map(Value::is_null)
            .unwrap_or(true),
        "compare must start without an active head: {status_before}"
    );

    let samples_file = tmp.path().join("samples.json");
    fs::write(
        &samples_file,
        serde_json::to_vec(&json!([
            {
                "id": "q1",
                "query": "zzz_nomatch_token",
                "expected_asset_ids": [asset_id]
            },
            {
                "id": "q2",
                "query": "zzz_nomatch_token",
                "no_result": true
            },
            {
                "id": "q3",
                "query": "zzz_nomatch_token",
                "must_exclude_asset_ids": [asset_id]
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let compared = run_json(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--provider-ids",
            "empty,good",
            "--samples",
            samples_file.to_str().unwrap(),
            "--limit",
            "5",
            "--json",
        ],
    );
    assert_eq!(compared["task_kind"], json!("text_embedding"));
    assert_eq!(compared["from"]["provider_id"], json!("empty"));
    assert_eq!(compared["from"]["model"], json!("model-empty"));
    assert_eq!(compared["to"]["provider_id"], json!("good"));
    assert_eq!(compared["to"]["model"], json!("model-good"));
    assert_eq!(compared["k"], json!(5));
    assert_eq!(compared["sample_hash"].as_str().unwrap().len(), 64);

    assert_eq!(compared["from_metrics"]["queries"], json!(3));
    assert_eq!(compared["from_metrics"]["recall_at_k"], json!(0.0));
    assert_eq!(compared["from_metrics"]["mrr"], json!(0.0));
    assert_eq!(compared["from_metrics"]["ndcg_at_k"], json!(0.0));
    assert_eq!(compared["from_metrics"]["no_result_accuracy"], json!(1.0));
    assert_eq!(
        compared["from_metrics"]["hard_constraint_violations"],
        json!(0)
    );
    assert_eq!(compared["from_metrics"]["provider_calls"], json!(0));
    assert_eq!(compared["from_metrics"]["cost_cents"], json!(0));
    assert_eq!(
        compared["from_metrics"]["per_query"][0]["result_asset_ids"],
        json!([])
    );
    assert_eq!(
        compared["from_metrics"]["per_query"][1]["no_result_correct"],
        json!(true)
    );

    assert_eq!(compared["to_metrics"]["queries"], json!(3));
    assert_eq!(compared["to_metrics"]["recall_at_k"], json!(1.0));
    assert_eq!(compared["to_metrics"]["mrr"], json!(1.0));
    assert_eq!(compared["to_metrics"]["ndcg_at_k"], json!(1.0));
    assert_eq!(compared["to_metrics"]["no_result_accuracy"], json!(0.0));
    assert_eq!(
        compared["to_metrics"]["hard_constraint_violations"],
        json!(1)
    );
    assert_eq!(compared["to_metrics"]["provider_calls"], json!(3));
    assert_eq!(compared["to_metrics"]["cost_cents"], json!(9));
    assert_eq!(
        compared["to_metrics"]["per_query"][0]["result_asset_ids"],
        json!([asset_id])
    );
    assert_eq!(
        compared["to_metrics"]["per_query"][1]["no_result_correct"],
        json!(false)
    );

    assert_eq!(compared["delta"]["recall_at_k"], json!(1.0));
    assert_eq!(compared["delta"]["mrr"], json!(1.0));
    assert_eq!(compared["delta"]["ndcg_at_k"], json!(1.0));
    assert_eq!(compared["delta"]["no_result_accuracy"], json!(-1.0));
    assert_eq!(compared["delta"]["hard_constraint_violations"], json!(1));
    assert_eq!(compared["delta"]["provider_calls"], json!(3));
    assert_eq!(compared["delta"]["cost_cents"], json!(9));
    assert!(compared["notes"].as_array().unwrap().iter().any(|note| {
        note.as_str()
            .unwrap_or("")
            .contains("active index head is unchanged")
    }));

    // Query embeddings used the compared provider identity and were billed.
    assert_eq!(
        stub.calls_with_task_model("query_embedding", "model-good"),
        3
    );
    assert_eq!(
        stub.calls_with_task_model("query_embedding", "model-empty"),
        0
    );
    let usage = run_json(&runtime, &["analysis", "usage", "--json"]);
    assert_eq!(usage["external_calls"], json!(4));
    assert_eq!(usage["external_spent_cents"], json!(12));

    // The active head and policy are unchanged after compare.
    let status_after = run_json(&runtime, &["analysis", "index", "status", "--json"]);
    assert!(
        status_after["heads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|head| head["task_kind"] == "text_embedding")
            .and_then(|head| head.get("head"))
            .map(Value::is_null)
            .unwrap_or(true),
        "compare must not change the head: {status_after}"
    );
    let policy = run_json(
        &runtime,
        &[
            "analysis",
            "policy",
            "get",
            "--task-kind",
            "text_embedding",
            "--json",
        ],
    );
    assert_eq!(policy["provider_id"], json!("good"));

    // Human output summarizes spaces, metrics and deltas.
    let human = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--from",
            "provider:empty",
            "--to",
            "provider:good",
            "--samples",
            samples_file.to_str().unwrap(),
            "--limit",
            "5",
        ],
    );
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("Compare task=text_embedding"), "{text}");
    assert!(
        text.contains("From: provider=empty model=model-empty@1"),
        "{text}"
    );
    assert!(
        text.contains("To: provider=good model=model-good@1"),
        "{text}"
    );
    assert!(text.contains("Delta:"), "{text}");
    assert!(text.contains("recall_at_k=1.0000"), "{text}");

    // Errors: selector requirements, missing active head, task restriction and
    // invalid sample payloads exit non-zero with stable reasons.
    let one_provider = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--provider-ids",
            "good",
            "--samples",
            samples_file.to_str().unwrap(),
        ],
    );
    assert!(!one_provider.status.success());
    assert!(
        String::from_utf8_lossy(&one_provider.stderr).contains("exactly two"),
        "stderr: {}",
        String::from_utf8_lossy(&one_provider.stderr)
    );

    let combined = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--provider-ids",
            "empty,good",
            "--from",
            "provider:empty",
            "--samples",
            samples_file.to_str().unwrap(),
        ],
    );
    assert!(!combined.status.success());
    assert!(
        String::from_utf8_lossy(&combined.stderr).contains("cannot be combined"),
        "stderr: {}",
        String::from_utf8_lossy(&combined.stderr)
    );

    let no_head = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--from",
            "head:active",
            "--to",
            "provider:good",
            "--samples",
            samples_file.to_str().unwrap(),
        ],
    );
    assert!(!no_head.status.success());
    let stderr = String::from_utf8_lossy(&no_head.stderr);
    assert!(
        stderr.contains("conflict") && stderr.contains("no_index_head"),
        "stderr: {stderr}"
    );

    let invalid_task = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "semantic_analysis",
            "--provider-ids",
            "empty,good",
            "--samples",
            samples_file.to_str().unwrap(),
        ],
    );
    assert!(!invalid_task.status.success());
    let stderr = String::from_utf8_lossy(&invalid_task.stderr);
    assert!(
        stderr.contains("invalid_request") && stderr.contains("invalid_value"),
        "stderr: {stderr}"
    );

    let invalid_samples = run_shiori(
        &runtime,
        &[
            "analysis",
            "index",
            "compare",
            "--task-kind",
            "text_embedding",
            "--provider-ids",
            "empty,good",
            "--samples",
            "[{\"expected_asset_ids\":[\"018f4c2a-0000-7000-8000-0000000000ff\"]}]",
        ],
    );
    assert!(!invalid_samples.status.success());
    let stderr = String::from_utf8_lossy(&invalid_samples.stderr);
    assert!(
        stderr.contains("invalid compare sample"),
        "stderr: {stderr}"
    );
}
