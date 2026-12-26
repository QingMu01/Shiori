use super::support::*;
use super::*;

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
    let child = cli_runner()
        .command()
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
        started.elapsed() < shiori_testkit::wait::scaled(Duration::from_secs(4)),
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
