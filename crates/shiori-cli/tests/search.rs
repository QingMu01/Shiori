use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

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
        panic!("shiori-core binary not found at {}", candidate.display());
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

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            if crc & 1 == 1 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in bytes {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(kind: &[u8; 4], data: &[u8], output: &mut Vec<u8>) {
    output.extend_from_slice(&(data.len() as u32).to_be_bytes());
    output.extend_from_slice(kind);
    output.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    output.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn make_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width * height * 4) as usize);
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
        let chunk = &raw[offset..end];
        zlib.push(if end == raw.len() { 1 } else { 0 });
        let len = chunk.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
        offset = end;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(b"IHDR", &ihdr, &mut png);
    png_chunk(b"IDAT", &zlib, &mut png);
    png_chunk(b"IEND", &[], &mut png);
    png
}

fn stop_core(runtime: &Path) {
    let _ = run_shiori(runtime, &["core", "stop", "--json"]);
}

fn wait_job(runtime: &Path, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let job = parse_json(&run_shiori(
            runtime,
            &["job", "get", "--job-id", job_id, "--json"],
        ));
        if matches!(
            job["status"].as_str(),
            Some("succeeded" | "partial" | "failed" | "cancelled")
        ) {
            return job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn cli_search_json_filters_file_result_level_and_text_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(samples.join("a")).unwrap();
    let atlas = make_png(256, 128, &vec![200u8; 256 * 128 * 4]);
    fs::write(samples.join("a/upward_burst.png"), atlas).unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    let manifest = json!({
        "items": [{
            "source": "a/upward_burst.png",
            "metadata": {"title": "向上爆发", "summary": "灰白能量向上展开", "tags": ["向上爆发", "灰白"]},
            "frame_structure": {
                "mode": "grid",
                "grid": {"columns": 4, "rows": 2, "origin": [0, 0], "cell": [64, 64], "gap": [0, 0], "order": "row_major"},
                "empty_keys": ["f07"],
                "sequences": [{"name": "default", "frames": ["f00","f01","f02","f03","f04","f05","f06"], "fps": 12.0, "loop": false}]
            }
        }]
    });
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

    let started = parse_json(&run_shiori(
        &runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(started["started"], json!(true));

    let root_id = parse_json(&run_shiori(
        &runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    ))["root"]["root_id"]
        .as_str()
        .unwrap()
        .to_string();
    let plan = parse_json(&run_shiori(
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
    ));
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = parse_json(&run_shiori(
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
    let job_id = commit["job_id"].as_str().unwrap().to_string();
    let job = if commit
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| matches!(status, "succeeded" | "partial" | "failed" | "cancelled"))
    {
        commit
    } else {
        wait_job(&runtime, &job_id)
    };
    assert_eq!(job["status"], json!("succeeded"), "{job}");

    // JSON search with parsed query and explicit filter override.
    let result = parse_json(&run_shiori(
        &runtime,
        &[
            "search",
            "向上爆发",
            "--filters",
            r#"{"tags":["向上爆发"],"transparent":true}"#,
            "--json",
        ],
    ));
    assert_eq!(result["items"].as_array().unwrap().len(), 1);
    assert_eq!(result["items"][0]["title"], json!("向上爆发"));
    assert_eq!(
        result["interpretation"]["explicit_filters"]["tags"][0],
        json!("向上爆发")
    );
    assert_eq!(
        result["interpretation"]["effective_filters"]["transparent"],
        json!(true)
    );
    assert!(result["retrieval"]["modes_used"].is_array());

    // Filters supplied from a file and explicit override of a parsed constraint.
    let filters_path = tmp.path().join("filters.json");
    fs::write(
        &filters_path,
        serde_json::to_vec(&json!({"transparent": false, "missing_fields": ["title"]})).unwrap(),
    )
    .unwrap();
    let empty = parse_json(&run_shiori(
        &runtime,
        &[
            "search",
            "透明 向上爆发",
            "--filters-file",
            filters_path.to_str().unwrap(),
            "--json",
        ],
    ));
    assert!(empty["items"].as_array().unwrap().is_empty());
    assert_eq!(
        empty["interpretation"]["parsed_constraints"]["transparent"],
        json!(true)
    );
    assert_eq!(
        empty["interpretation"]["effective_filters"]["transparent"],
        json!(false)
    );
    assert!(!empty["suggestions"].as_array().unwrap().is_empty());

    // Frame-level result cards.
    let frame = parse_json(&run_shiori(
        &runtime,
        &[
            "search",
            "--filters",
            r#"{"tags":["向上爆发"]}"#,
            "--result-level",
            "frame",
            "--limit",
            "2",
            "--json",
        ],
    ));
    assert_eq!(frame["items"].as_array().unwrap().len(), 2);
    assert_eq!(frame["items"][0]["result_level"], json!("frame"));
    assert!(frame["items"][0]["frame_key"].as_str().is_some());
    assert_eq!(frame["items"][0]["frame_index"], json!(0));
    assert_eq!(frame["items"][0]["frame_label"], json!(1));
    assert_eq!(frame["has_more"], json!(true));
    assert!(frame["next_cursor"].as_str().is_some());

    // Human-readable output includes key card fields and notes.
    let text = run_shiori(
        &runtime,
        &[
            "search",
            "向上爆发",
            "--filters",
            r#"{"tags":["向上爆发"]}"#,
        ],
    );
    assert!(
        text.status.success(),
        "text search failed: {}",
        String::from_utf8_lossy(&text.stderr)
    );
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("Results:"), "stdout: {stdout}");
    assert!(stdout.contains("向上爆发"), "stdout: {stdout}");
    assert!(stdout.contains("reasons:"), "stdout: {stdout}");
    assert!(stdout.contains("modes=[lexical]"), "stdout: {stdout}");
    assert!(stdout.contains("lexical:title"), "stdout: {stdout}");
    assert!(!stdout.contains("Lexical"), "stdout: {stdout}");

    // Invalid result_level is rejected.
    let invalid = run_shiori(
        &runtime,
        &["search", "向上爆发", "--result-level", "sequence"],
    );
    assert!(!invalid.status.success());
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("result-level"),
        "stderr: {}",
        String::from_utf8_lossy(&invalid.stderr)
    );
    stop_core(&runtime);
}
