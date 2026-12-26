use super::support::*;
use super::*;

#[test]
fn shiori_search_binary_is_isolated_deterministic_and_bounded() {
    let tmp = tempfile::tempdir().expect("tmp");
    let isolated = tmp.path().join("isolated");
    fs::create_dir_all(&isolated).expect("isolated dir");
    let snapshot_path = isolated.join("snapshot.json");

    let doc = |asset_id: &str, version_id: &str| SnapshotDocument {
        asset_id: asset_id.to_string(),
        version_id: version_id.to_string(),
        filename: "file.png".to_string(),
        title: String::new(),
        summary: String::new(),
        description: String::new(),
        tags: Vec::new(),
        aliases: Vec::new(),
        semantic_summary: String::new(),
        semantic_description: String::new(),
        semantic_tags: Vec::new(),
        semantic_scenes: Vec::new(),
        ocr: Vec::new(),
        content: Vec::new(),
        ocr_content: Vec::new(),
    };
    let mut d1 = doc("asset-a", "ver-1");
    d1.title = "Quartz".to_string();
    let mut d2 = doc("asset-b", "ver-2");
    d2.summary = "quartz quartz".to_string();
    let mut d3 = doc("asset-c", "ver-3");
    d3.description = "quartz description".to_string();
    let mut d4 = doc("asset-d", "ver-4");
    d4.content = vec!["quartz content".to_string()];
    let mut d5 = doc("asset-e", "ver-5");
    d5.ocr = vec!["quartz ocr".to_string()];
    let mut d6 = doc("asset-f", "ver-6");
    d6.tags = vec!["quartz".to_string()];
    let mut hidden = doc("asset-g", "ver-7");
    hidden.title = "Quartz Hidden".to_string();
    let snapshot = SnapshotFile {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        library_id: "isolated-lib".to_string(),
        index_generation: 3,
        generated_at: "2026-12-24T00:00:00Z".to_string(),
        documents: vec![d1, d2, d3, d4, d5, d6, hidden],
    };
    fs::write(&snapshot_path, serde_json::to_vec(&snapshot).unwrap()).expect("write snapshot");
    let ready = tmp.path().join("search.ready");
    let (mut service, endpoint) = SearchProc::start(&snapshot_path, &ready);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&ready).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(fs::read_to_string(&ready).unwrap(), format!("{endpoint}\n"));

    let request = |generation: u64, terms: &[&str], candidates: &[(&str, &str)], limit: u32| {
        json!({
            "library_id": "isolated-lib",
            "index_generation": generation,
            "terms": terms,
            "candidate_ids": candidates
                .iter()
                .map(|(asset_id, version_id)| json!({"asset_id": asset_id, "version_id": version_id}))
                .collect::<Vec<_>>(),
            "limit": limit
        })
    };
    let all_candidates = [
        ("asset-a", "ver-1"),
        ("asset-b", "ver-2"),
        ("asset-c", "ver-3"),
        ("asset-d", "ver-4"),
        ("asset-e", "ver-5"),
        ("asset-f", "ver-6"),
    ];
    let mut line = serde_json::to_vec(&request(3, &["quartz"], &all_candidates, 4)).unwrap();
    line.push(b'\n');
    let response = tcp_exchange(&endpoint, &line);
    assert_eq!(response["ok"], json!(true));
    assert_eq!(response["library_id"], json!("isolated-lib"));
    assert_eq!(response["index_generation"], json!(3));
    assert_eq!(response["total_matched"], json!(6));
    assert_eq!(response["truncated"], json!(true));
    let ids: Vec<String> = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["asset_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        ids,
        vec!["asset-a", "asset-f", "asset-e", "asset-b"],
        "deterministic score order"
    );
    assert!(response["results"].as_array().unwrap().iter().all(|row| {
        row["matched_terms"] == json!(["quartz"]) && row["score"].as_i64().unwrap() > 0
    }));

    // Case-insensitive normalization and duplicate candidates are stable.
    let mut dup = serde_json::to_vec(&request(
        3,
        &["QUARTZ", "quartz"],
        &[
            ("asset-a", "ver-1"),
            ("asset-a", "ver-1"),
            ("asset-b", "old"),
        ],
        20,
    ))
    .unwrap();
    dup.push(b'\n');
    let response = tcp_exchange(&endpoint, &dup);
    assert_eq!(response["total_matched"], json!(1));
    assert_eq!(response["results"][0]["asset_id"], json!("asset-a"));

    // Out-of-scope snapshot document (present in snapshot but absent from
    // candidate_ids) and wrong versions never match.
    let mut scope =
        serde_json::to_vec(&request(3, &["quartz"], &[("asset-a", "ver-2")], 20)).unwrap();
    scope.push(b'\n');
    let response = tcp_exchange(&endpoint, &scope);
    assert_eq!(response["results"], json!([]));
    assert_eq!(response["total_matched"], json!(0));

    // Field masks gate OCR and hidden metadata in service scoring.
    let masked_ocr = serde_json::to_vec(&json!({
        "library_id": "isolated-lib",
        "index_generation": 3,
        "terms": ["quartz"],
        "candidate_ids": [{
            "asset_id": "asset-e",
            "version_id": "ver-5",
            "fields_mask": shiori_core::search::search_service::ALL_FIELDS_MASK
                & !(shiori_core::search::search_service::FIELD_OCR
                    | shiori_core::search::search_service::FIELD_OCR_CONTENT)
        }],
        "limit": 10
    }))
    .unwrap();
    let mut masked_line = masked_ocr;
    masked_line.push(b'\n');
    let response = tcp_exchange(&endpoint, &masked_line);
    assert_eq!(response["results"], json!([]));
    assert_eq!(response["total_matched"], json!(0));
    let title_only = serde_json::to_vec(&json!({
        "library_id": "isolated-lib",
        "index_generation": 3,
        "terms": ["quartz"],
        "candidate_ids": [{
            "asset_id": "asset-a",
            "version_id": "ver-1",
            "fields_mask": shiori_core::search::search_service::ALL_FIELDS_MASK
                & !shiori_core::search::search_service::FIELD_TITLE
        }],
        "limit": 10
    }))
    .unwrap();
    let mut title_line = title_only;
    title_line.push(b'\n');
    let response = tcp_exchange(&endpoint, &title_line);
    assert_eq!(response["total_matched"], json!(0));

    // Library/generation mismatch, malformed JSON and invalid request fields.
    for (body, expected) in [
        (
            serde_json::to_vec(&json!({
                "library_id": "other-lib",
                "index_generation": 3,
                "terms": ["quartz"],
                "candidate_ids": [],
                "limit": 10
            }))
            .unwrap(),
            "snapshot_stale",
        ),
        (
            serde_json::to_vec(&request(2, &["quartz"], &all_candidates, 10)).unwrap(),
            "snapshot_stale",
        ),
        (b"not-json".to_vec(), "invalid_request"),
        (
            serde_json::to_vec(&json!({
                "library_id": "isolated-lib",
                "index_generation": 3,
                "terms": ["quartz"],
                "candidate_ids": [],
                "limit": 10,
                "extra": true
            }))
            .unwrap(),
            "invalid_request",
        ),
        (
            serde_json::to_vec(&request(3, &["quartz"], &all_candidates, 0)).unwrap(),
            "invalid_request",
        ),
        (
            {
                let long_term =
                    "x".repeat(shiori_core::search::search_service::MAX_SERVICE_TERM_CHARS + 1);
                serde_json::to_vec(&request(3, &[long_term.as_str()], &all_candidates, 10)).unwrap()
            },
            "invalid_request",
        ),
    ] {
        let mut line = body;
        line.push(b'\n');
        let response = tcp_exchange(&endpoint, &line);
        assert_eq!(response["ok"], json!(false), "{response:?}");
        assert_eq!(response["error"]["code"], json!(expected), "{response:?}");
    }

    // Oversized request lines are rejected without panicking or echoing data.
    let mut oversized =
        vec![b' '; shiori_core::search::search_service::MAX_SERVICE_REQUEST_BYTES + 32];
    oversized.push(b'\n');
    let response = tcp_exchange(&endpoint, &oversized);
    assert_eq!(response["ok"], json!(false));
    assert_eq!(response["error"]["code"], json!("request_too_large"));

    // The service only reads the snapshot path: removing it returns a stable
    // unavailable error; corrupt content is unavailable; replacement with a
    // new generation is picked up without restarting.
    fs::remove_file(&snapshot_path).expect("remove snapshot");
    let mut line = serde_json::to_vec(&request(3, &["quartz"], &all_candidates, 10)).unwrap();
    line.push(b'\n');
    let response = tcp_exchange(&endpoint, &line);
    assert_eq!(response["ok"], json!(false));
    assert_eq!(response["error"]["code"], json!("snapshot_unavailable"));
    fs::write(&snapshot_path, b"{broken").expect("corrupt snapshot");
    let response = tcp_exchange(&endpoint, &line);
    assert_eq!(response["error"]["code"], json!("snapshot_unavailable"));
    let mut updated = snapshot.clone();
    updated.index_generation = 4;
    updated.documents[0].title = "Quartz Updated Title".to_string();
    fs::write(&snapshot_path, serde_json::to_vec(&updated).unwrap()).expect("replace snapshot");
    let mut line_new = serde_json::to_vec(&request(4, &["quartz"], &all_candidates, 10)).unwrap();
    line_new.push(b'\n');
    let response = tcp_exchange(&endpoint, &line_new);
    assert_eq!(response["ok"], json!(true), "{response:?}");
    assert_eq!(response["index_generation"], json!(4));
    let mut line_old = serde_json::to_vec(&request(3, &["quartz"], &all_candidates, 10)).unwrap();
    line_old.push(b'\n');
    let response = tcp_exchange(&endpoint, &line_old);
    assert_eq!(response["error"]["code"], json!("snapshot_stale"));

    // No extra files are written next to the snapshot.
    let mut entries: Vec<String> = fs::read_dir(&isolated)
        .expect("read isolated dir")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, vec!["snapshot.json"]);
    assert!(!isolated.join("catalog.db").exists());
    assert!(!isolated.join("blobs").exists());

    // Slow request lines hit the per-request deadline, receive a stable
    // timeout error, and release their connection slot for later requests.
    let address: SocketAddr = endpoint.parse().unwrap();
    let mut slow = TcpStream::connect(address).expect("connect slow client");
    slow.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    slow.write_all(b"{").unwrap();
    slow.flush().unwrap();
    let started = Instant::now();
    let mut slow_buf = [0u8; 2048];
    let read = slow.read(&mut slow_buf).unwrap_or(0);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1500),
        "timed out too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "timed out too late: {elapsed:?}"
    );
    assert!(read > 0, "timeout response must be sent when possible");
    let timeout_response: Value =
        serde_json::from_slice(&slow_buf[..read]).expect("timeout response JSON");
    assert_eq!(timeout_response["ok"], json!(false));
    assert_eq!(timeout_response["error"]["code"], json!("timeout"));
    drop(slow);
    let mut line = serde_json::to_vec(&request(4, &["quartz"], &all_candidates, 10)).unwrap();
    line.push(b'\n');
    let after_timeout = tcp_exchange(&endpoint, &line);
    assert_eq!(after_timeout["ok"], json!(true), "{after_timeout:?}");

    // Fill all connection slots with stalled clients, observe server_busy,
    // then confirm slots recover after the deadline.
    let mut stalled = Vec::new();
    for _ in 0..shiori_core::search::search_service::MAX_CONCURRENT_CONNECTIONS {
        let mut stream = TcpStream::connect(address).expect("connect stalled");
        stream.write_all(b"{").unwrap();
        stream.flush().unwrap();
        stalled.push(stream);
    }
    std::thread::sleep(Duration::from_millis(100));
    let mut busy = TcpStream::connect(address).expect("connect busy probe");
    busy.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    busy.write_all(&line).unwrap();
    busy.flush().unwrap();
    let mut busy_reader = BufReader::new(busy);
    let mut busy_line = String::new();
    busy_reader
        .read_line(&mut busy_line)
        .expect("busy response");
    let busy_response: Value = serde_json::from_str(busy_line.trim()).expect("busy JSON");
    assert_eq!(busy_response["error"]["code"], json!("server_busy"));
    let recovery_deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let probe = tcp_exchange(&endpoint, &line);
        if probe["ok"] == json!(true) {
            break;
        }
        assert!(
            Instant::now() < recovery_deadline,
            "connection slots did not recover: {probe:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(stalled);

    service.stop();
    assert!(
        !ready.exists(),
        "ready file must be removed on graceful stop"
    );
    assert!(
        TcpStream::connect(&endpoint).is_err(),
        "service must not accept after shutdown"
    );

    // Startup validation: non-loopback bind, missing snapshot, corrupt snapshot.
    let other_ready = tmp.path().join("invalid.ready");
    let mut non_loopback = SearchProc::spawn(&snapshot_path, &other_ready, "0.0.0.0:0");
    let status = non_loopback.child.wait_timeout_hack(Duration::from_secs(5));
    assert!(status.is_some_and(|status| !status.success()));
    let log = fs::read_to_string(&non_loopback.log).unwrap_or_default();
    assert!(log.contains("loopback"), "{log}");
    assert!(!other_ready.exists());
    let missing = tmp.path().join("missing.json");
    let mut missing_proc =
        SearchProc::spawn(&missing, &tmp.path().join("missing.ready"), "127.0.0.1:0");
    assert!(
        missing_proc
            .child
            .wait_timeout_hack(Duration::from_secs(5))
            .is_some_and(|status| !status.success())
    );
    let corrupt_path = tmp.path().join("corrupt.json");
    fs::write(&corrupt_path, b"not json").unwrap();
    let mut corrupt_proc = SearchProc::spawn(
        &corrupt_path,
        &tmp.path().join("corrupt.ready"),
        "127.0.0.1:0",
    );
    assert!(
        corrupt_proc
            .child
            .wait_timeout_hack(Duration::from_secs(5))
            .is_some_and(|status| !status.success())
    );
}
