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
    assert!(
        candidate.is_file(),
        "shiori-core binary not found at {}; run cargo test --workspace",
        candidate.display()
    );
    candidate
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
        let final_block = end == raw.len();
        zlib.push(if final_block { 1 } else { 0 });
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

#[test]
fn cli_preview_and_candidate_support_frame_selector() {
    // Help advertises the new option.
    let help = Command::new(shiori_bin())
        .args(["preview", "get", "--help"])
        .output()
        .expect("preview get --help");
    assert!(help.status.success(), "help failed");
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--frame-selector"), "{help_text}");

    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(samples.join("a")).unwrap();
    let rgba = vec![200u8; 24 * 8 * 4];
    fs::write(samples.join("a/sheet.png"), make_png(24, 8, &rgba)).unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    let manifest = json!({
        "items": [{
            "source": "a/sheet.png",
            "metadata": {"title": "帧选择器"},
            "frame_structure": {
                "mode": "explicit",
                "frames": [
                    {"key": "f00", "rect": {"x": 0, "y": 0, "width": 8, "height": 8}, "empty": true},
                    {"key": "f01", "rect": {"x": 8, "y": 0, "width": 8, "height": 8}, "empty": false}
                ],
                "sequences": [{"name": "default", "frames": ["f00", "f01"], "fps": 12.0, "loop": false}]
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

    let added = parse_json(&run_shiori(
        &runtime,
        &[
            "import-root",
            "add",
            samples.to_str().unwrap(),
            "--label",
            "samples",
            "--json",
        ],
    ));
    let root_id = added["root"]["root_id"].as_str().unwrap().to_string();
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
        &["import", "commit", "--draft-id", &draft_id, "--json"],
    ));
    let job_id = commit["job_id"].as_str().unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(15);
    let job = loop {
        let job = parse_json(&run_shiori(
            &runtime,
            &["job", "get", "--job-id", &job_id, "--json"],
        ));
        if matches!(
            job["status"].as_str(),
            Some("succeeded" | "partial" | "failed" | "cancelled")
        ) {
            break job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(job["status"], json!("succeeded"));
    let asset_id = job["result"]["import_commit"]["items"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Representative selection picks f01 (default sequence first non-empty).
    let preview = parse_json(&run_shiori(
        &runtime,
        &[
            "preview",
            "get",
            "--asset-id",
            &asset_id,
            "--kind",
            "frame",
            "--frame-selector",
            "representative",
            "--json",
        ],
    ));
    assert_eq!(preview["frames"][0]["frame_key"], json!("f01"));
    assert_eq!(preview["frames"][0]["empty"], json!(false));

    // Existing non-single behavior is unchanged without a selector.
    let missing = run_shiori(
        &runtime,
        &["preview", "get", "--asset-id", &asset_id, "--kind", "frame"],
    );
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("frame_key_required"),
        "stderr: {}",
        String::from_utf8_lossy(&missing.stderr)
    );

    // Conflict between explicit frame_key and selector.
    let conflict = run_shiori(
        &runtime,
        &[
            "preview",
            "get",
            "--asset-id",
            &asset_id,
            "--kind",
            "frame",
            "--frame-key",
            "f01",
            "--frame-selector",
            "representative",
        ],
    );
    assert!(!conflict.status.success());
    assert!(
        String::from_utf8_lossy(&conflict.stderr).contains("frame_selector_conflict"),
        "stderr: {}",
        String::from_utf8_lossy(&conflict.stderr)
    );

    // Invalid selector values fail with usage exit code 2.
    let invalid = run_shiori(
        &runtime,
        &[
            "preview",
            "get",
            "--asset-id",
            &asset_id,
            "--kind",
            "frame",
            "--frame-selector",
            "bogus",
        ],
    );
    assert_eq!(invalid.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("invalid frame selector"),
        "stderr: {}",
        String::from_utf8_lossy(&invalid.stderr)
    );

    // Candidate preview forwards the selector and overrides the captured frame.
    let create_items = json!([{"asset_id": asset_id, "frame_key": "f00"}]).to_string();
    let created = parse_json(&run_shiori(
        &runtime,
        &["candidate", "create", "--items", &create_items, "--json"],
    ));
    let set_id = created["candidate_set_id"].as_str().unwrap().to_string();
    let candidate_preview = parse_json(&run_shiori(
        &runtime,
        &[
            "candidate",
            "preview",
            "--candidate-set-id",
            &set_id,
            "--index",
            "0",
            "--kind",
            "frame",
            "--frame-selector",
            "representative",
            "--json",
        ],
    ));
    assert_eq!(candidate_preview["frame_key"], json!("f00"));
    assert_eq!(
        candidate_preview["preview"]["frames"][0]["frame_key"],
        json!("f01")
    );

    let candidate_conflict = run_shiori(
        &runtime,
        &[
            "candidate",
            "preview",
            "--candidate-set-id",
            &set_id,
            "--index",
            "0",
            "--kind",
            "frame",
            "--frame-key",
            "f01",
            "--frame-selector",
            "representative",
        ],
    );
    assert!(!candidate_conflict.status.success());
    assert!(
        String::from_utf8_lossy(&candidate_conflict.stderr).contains("frame_selector_conflict"),
        "stderr: {}",
        String::from_utf8_lossy(&candidate_conflict.stderr)
    );

    stop_core(&runtime);
}
