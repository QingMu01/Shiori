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
        panic!(
            "shiori-core binary not found at {}; run cargo test --workspace",
            candidate.display()
        );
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

// Minimal deterministic PNG encoder (stored deflate blocks) so the CLI test
// does not pull extra image dependencies into the CLI crate.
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

fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(
        &bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
    );
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    (width, height)
}

fn write_test_samples(root: &Path) {
    let atlas = make_png(256, 128, &vec![200u8; 256 * 128 * 4]);
    let single = make_png(64, 64, &vec![128u8; 64 * 64 * 4]);
    for (dir, bytes) in [("a", &atlas), ("b", &atlas), ("c", &atlas), ("d", &single)] {
        let dir = root.join(dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("upward_burst.png"), bytes).unwrap();
    }
}

fn stop_core(runtime: &Path) {
    let _ = run_shiori(runtime, &["core", "stop", "--json"]);
}

#[test]
fn cli_import_plan_preview_commit_job_e2e() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    write_test_samples(&samples);
    let manifest_path = tmp.path().join("manifest.json");
    let manifest = json!({
        "items": [{
            "source": "a/upward_burst.png",
            "metadata": {"title": "向上爆发", "tags": ["向上爆发"]},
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
    let listed = parse_json(&run_shiori(&runtime, &["import-root", "list", "--json"]));
    assert_eq!(listed["roots"].as_array().unwrap().len(), 1);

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
    assert_eq!(plan["status"], json!("succeeded"));
    let draft_preview = plan["items"][0]["draft"]["draft_previews"][0]["preview_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(draft_preview.starts_with("dpv_"));

    let plan_text = run_shiori(
        &runtime,
        &[
            "import",
            "plan",
            "--root-id",
            &root_id,
            "--manifest",
            manifest_path.to_str().unwrap(),
        ],
    );
    assert!(
        plan_text.status.success(),
        "plan text failed: {}",
        String::from_utf8_lossy(&plan_text.stderr)
    );
    let plan_text = String::from_utf8_lossy(&plan_text.stdout);
    assert!(
        plan_text.contains("Status: succeeded"),
        "plan text: {plan_text}"
    );
    assert!(
        plan_text.contains("frame_sequence sha="),
        "plan text: {plan_text}"
    );
    assert!(
        plan_text.contains("kind=slot_overlay"),
        "plan text: {plan_text}"
    );
    assert!(
        plan_text.contains("kind=filmstrip"),
        "plan text: {plan_text}"
    );
    assert!(
        !plan_text.contains("FrameSequence"),
        "plan text: {plan_text}"
    );
    assert!(!plan_text.contains("SlotOverlay"), "plan text: {plan_text}");
    assert!(!plan_text.contains("Filmstrip"), "plan text: {plan_text}");

    let draft_png_path = tmp.path().join("draft_preview.png");
    let read_out = run_shiori(
        &runtime,
        &[
            "preview",
            "read",
            "--preview-id",
            &draft_preview,
            "--output",
            draft_png_path.to_str().unwrap(),
        ],
    );
    assert!(
        read_out.status.success(),
        "preview read failed: {}",
        String::from_utf8_lossy(&read_out.stderr)
    );
    let read_text = String::from_utf8_lossy(&read_out.stdout);
    assert!(
        read_text.contains("Background: checkerboard"),
        "preview read text: {read_text}"
    );
    assert!(
        read_text.contains("Kind: slot_overlay"),
        "preview read text: {read_text}"
    );
    assert!(
        !read_text.contains("Checkerboard") && !read_text.contains("SlotOverlay"),
        "preview read text: {read_text}"
    );
    let draft_bytes = fs::read(&draft_png_path).unwrap();
    let (dw, dh) = png_dimensions(&draft_bytes);
    assert_eq!((dw, dh), (296, 184));

    let commit = parse_json(&run_shiori(
        &runtime,
        &["import", "commit", "--draft-id", &draft_id, "--json"],
    ));
    let job_id = commit["job_id"].as_str().unwrap().to_string();
    assert_eq!(commit["status"], json!("queued"));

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
    assert_eq!(job["progress"]["completed"], json!(1));
    let asset_id = job["result"]["import_commit"]["items"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();

    let film_path = tmp.path().join("filmstrip.png");
    let film = parse_json(&run_shiori(
        &runtime,
        &[
            "preview",
            "get",
            "--asset-id",
            &asset_id,
            "--kind",
            "filmstrip",
            "--output",
            film_path.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(film["frames"].as_array().unwrap().len(), 7);
    let film_bytes = fs::read(&film_path).unwrap();
    let (fw, fh) = png_dimensions(&film_bytes);
    assert_eq!((fw, fh), (512, 96));

    let film_text = run_shiori(
        &runtime,
        &[
            "preview",
            "get",
            "--asset-id",
            &asset_id,
            "--kind",
            "filmstrip",
        ],
    );
    assert!(
        film_text.status.success(),
        "preview text failed: {}",
        String::from_utf8_lossy(&film_text.stderr)
    );
    let film_text = String::from_utf8_lossy(&film_text.stdout);
    assert!(
        film_text.contains("Kind: filmstrip"),
        "preview text: {film_text}"
    );
    assert!(
        film_text.contains("Background: checkerboard"),
        "preview text: {film_text}"
    );
    assert!(
        !film_text.contains("Checkerboard") && !film_text.contains("Filmstrip"),
        "preview text: {film_text}"
    );

    let status = parse_json(&run_shiori(&runtime, &["core", "status", "--json"]));
    assert_eq!(status["server"]["library_schema_version"], json!(22));

    // Error paths return non-zero exit status.
    let bad_plan = run_shiori(
        &runtime,
        &[
            "import",
            "plan",
            "--root-id",
            "00000000-0000-0000-0000-000000000000",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(!bad_plan.status.success());
    let bad_preview = run_shiori(
        &runtime,
        &["preview", "get", "--asset-id", &asset_id, "--kind", "bogus"],
    );
    assert!(!bad_preview.status.success());

    stop_core(&runtime);
}
