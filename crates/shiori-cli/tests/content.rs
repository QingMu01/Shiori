use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn run_json(runtime: &Path, args: &[&str]) -> Value {
    parse_json(&run_shiori(runtime, args))
}

fn run_text(runtime: &Path, args: &[&str]) -> String {
    let output = run_shiori(runtime, args);
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stop_core(runtime: &Path) {
    let _ = run_shiori(runtime, &["core", "stop", "--json"]);
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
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

fn empty_rgba(width: u32, height: u32) -> Vec<u8> {
    vec![0u8; (width as usize) * (height as usize) * 4]
}

fn fill_rect(rgba: &mut [u8], width: u32, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
    for row in y..y + h {
        for column in x..x + w {
            let index = ((row as usize) * (width as usize) + column as usize) * 4;
            rgba[index..index + 4].copy_from_slice(&color);
        }
    }
}

fn synthetic_grid_png() -> Vec<u8> {
    let mut rgba = empty_rgba(72, 72);
    for row in 0..2u32 {
        for column in 0..2u32 {
            let x = 4 + column * 36;
            let y = 4 + row * 36;
            let color = [240 - column as u8 * 40, 10 + row as u8 * 60, 90, 255];
            fill_rect(&mut rgba, 72, x, y, 28, 28, color);
            fill_rect(&mut rgba, 72, x + 2 + column * 3, y + 2, 6, 6, [0, 0, 0, 0]);
            if row == 1 {
                fill_rect(&mut rgba, 72, x + 16, y + 16, 10, 10, [0, 0, 0, 0]);
            }
        }
    }
    make_png(72, 72, &rgba)
}

fn grid_frame_structure(fps: f64) -> Value {
    json!({
        "mode": "grid",
        "grid": {
            "columns": 2,
            "rows": 2,
            "origin": [4, 4],
            "cell": [28, 28],
            "gap": [8, 8],
            "order": "row_major"
        },
        "sequences": [{
            "name": "default",
            "frames": ["f00", "f01", "f02", "f03"],
            "fps": fps,
            "loop": false
        }]
    })
}

fn start_core(runtime: &Path, library: &Path) {
    let started = run_json(
        runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(started["started"], json!(true));
}

fn issue_session(runtime: &Path) -> String {
    let issued = run_json(
        runtime,
        &[
            "session",
            "issue",
            "--subject",
            "uploader",
            "--adapter",
            "cli",
            "--tier",
            "full_content_write",
            "--json",
        ],
    );
    issued["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string()
}

#[test]
fn cli_upload_session_import_plan_commit_and_cancel() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(&samples).unwrap();
    let png = make_png(64, 64, &vec![140u8; 64 * 64 * 4]);
    fs::write(samples.join("idle.png"), &png).unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [{
                "source": "idle.png",
                "placement": {"path": "/incoming/hero/idle"},
                "metadata": {"title": "Upload asset"},
                "frame_structure": {"mode": "single"}
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    start_core(&runtime, &library);
    let session_id = issue_session(&runtime);

    let created = run_json(
        &runtime,
        &[
            "upload",
            "create",
            "--session-id",
            &session_id,
            "--target-placement",
            "/incoming/hero",
            "--ttl-seconds",
            "3600",
            "--idempotency-key",
            "upload-create-1",
            "--json",
        ],
    );
    assert_eq!(created["status"], json!("open"));
    assert_eq!(created["target_placement"]["path"], json!("/incoming/hero"));
    assert_eq!(created["files"], json!([]));
    let upload_id = created["upload_id"].as_str().unwrap().to_string();
    let replay = run_json(
        &runtime,
        &[
            "upload",
            "create",
            "--session-id",
            &session_id,
            "--target-placement",
            "/incoming/hero",
            "--ttl-seconds",
            "3600",
            "--idempotency-key",
            "upload-create-1",
            "--json",
        ],
    );
    assert_eq!(replay["upload_id"], json!(upload_id));

    let put = run_json(
        &runtime,
        &[
            "upload",
            "put",
            "--upload-id",
            &upload_id,
            "--path",
            "idle.png",
            "--file",
            samples.join("idle.png").to_str().unwrap(),
            "--idempotency-key",
            "upload-put-1",
            "--json",
        ],
    );
    assert_eq!(put["upload_id"], json!(upload_id));
    assert_eq!(put["path"], json!("idle.png"));
    assert_eq!(put["size_bytes"], json!(png.len()));
    assert_eq!(put["received_offset"], json!(png.len()));

    let listed = run_json(
        &runtime,
        &["upload", "list", "--session-id", &session_id, "--json"],
    );
    let sessions = listed["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["upload_id"], json!(upload_id));
    assert_eq!(sessions[0]["status"], json!("open"));
    assert_eq!(sessions[0]["files"].as_array().unwrap().len(), 1);
    assert_eq!(sessions[0]["files"][0]["path"], json!("idle.png"));
    assert!(sessions[0]["expires_at"].as_str().is_some());

    let list_text = run_text(&runtime, &["upload", "list", "--session-id", &session_id]);
    assert!(list_text.contains(&format!("upload_id={upload_id}")));
    assert!(list_text.contains("status=open"), "list text: {list_text}");
    assert!(
        list_text.contains("target_placement=/incoming/hero"),
        "list text: {list_text}"
    );
    assert!(list_text.contains("expires_at="), "list text: {list_text}");
    assert!(
        list_text.contains("path=idle.png"),
        "list text: {list_text}"
    );

    let sealed = run_json(
        &runtime,
        &[
            "upload",
            "seal",
            "--upload-id",
            &upload_id,
            "--idempotency-key",
            "upload-seal-1",
            "--json",
        ],
    );
    assert_eq!(sealed["status"], json!("sealed"));
    assert!(sealed["sealed_at"].as_str().is_some());
    assert_eq!(sealed["files"][0]["path"], json!("idle.png"));
    assert_eq!(sealed["files"][0]["sha256"].as_str().unwrap().len(), 64);
    let seal_text = run_text(&runtime, &["upload", "seal", "--upload-id", &upload_id]);
    assert!(
        seal_text.contains("status=sealed"),
        "seal text: {seal_text}"
    );
    assert!(seal_text.contains("files=1"), "seal text: {seal_text}");
    assert!(
        seal_text.contains("path=idle.png"),
        "seal text: {seal_text}"
    );

    let plan = run_json(
        &runtime,
        &[
            "import",
            "plan",
            "--upload-id",
            &upload_id,
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--preview-background",
            "dark",
            "--preview-columns",
            "2",
            "--json",
        ],
    );
    assert_eq!(plan["status"], json!("succeeded"));
    let draft = &plan["items"][0]["draft"];
    assert_eq!(draft["placement"]["path"], json!("/incoming/hero/idle"));
    assert_eq!(draft["asset_class"], json!("static_image"));
    assert_eq!(draft["draft_previews"][0]["background"], json!("dark"));
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();

    let commit = run_json(
        &runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(commit["status"], json!("succeeded"));
    let item = &commit["result"]["import_commit"]["items"][0];
    let asset_id = item["asset_id"].as_str().unwrap().to_string();
    let version_id = item["version_id"].as_str().unwrap().to_string();

    let fetched = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &asset_id, "--json"],
    );
    assert_eq!(fetched["items"][0]["ok"], json!(true));
    assert_eq!(
        fetched["items"][0]["asset"]["placement"]["path"],
        json!("/incoming/hero/idle")
    );
    assert_eq!(
        fetched["items"][0]["asset"]["lifecycle"]["status"],
        json!("active")
    );
    assert_eq!(
        fetched["items"][0]["asset"]["current_version_id"],
        json!(version_id)
    );
    let get_text = run_text(
        &runtime,
        &[
            "asset",
            "get",
            "--asset-id",
            &asset_id,
            "--version-id",
            &version_id,
            "--include-suggestions",
        ],
    );
    assert!(
        get_text.contains("Lifecycle: active"),
        "get text: {get_text}"
    );
    assert!(
        get_text.contains("Placement: /incoming/hero/idle"),
        "get text: {get_text}"
    );
    assert!(get_text.contains("Version: "), "get text: {get_text}");
    assert!(
        get_text.contains("Frame: mode=single"),
        "get text: {get_text}"
    );

    // A second upload session can be cancelled; staging is removed and the
    // cancelled record remains listable.
    let second = run_json(
        &runtime,
        &[
            "upload",
            "create",
            "--session-id",
            &session_id,
            "--idempotency-key",
            "upload-create-2",
            "--json",
        ],
    );
    let second_id = second["upload_id"].as_str().unwrap().to_string();
    run_json(
        &runtime,
        &[
            "upload",
            "put",
            "--upload-id",
            &second_id,
            "--path",
            "cancelled.png",
            "--file",
            samples.join("idle.png").to_str().unwrap(),
            "--json",
        ],
    );
    let cancel_text = run_text(
        &runtime,
        &[
            "upload",
            "cancel",
            "--upload-id",
            &second_id,
            "--idempotency-key",
            "upload-cancel-1",
        ],
    );
    assert!(
        cancel_text.contains("status=cancelled"),
        "cancel text: {cancel_text}"
    );
    let cancelled = run_json(
        &runtime,
        &[
            "upload",
            "list",
            "--session-id",
            &session_id,
            "--status",
            "cancelled",
            "--json",
        ],
    );
    assert!(
        cancelled["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["upload_id"] == json!(second_id)
                && entry["status"] == json!("cancelled"))
    );
    assert!(
        !library
            .join("tmp")
            .join("uploads")
            .join(&second_id)
            .exists()
    );

    stop_core(&runtime);
}

#[test]
fn cli_asset_detect_replace_frame_structure_restore_version_move_lifecycle_retention() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(samples.join("synthetic")).unwrap();
    let grid_png = synthetic_grid_png();
    fs::write(samples.join("synthetic/grid.png"), &grid_png).unwrap();
    let mut replacement_rgba = empty_rgba(72, 72);
    for row in 0..2u32 {
        for column in 0..2u32 {
            fill_rect(
                &mut replacement_rgba,
                72,
                4 + column * 36,
                4 + row * 36,
                28,
                28,
                [40 + row as u8 * 50, 180 - column as u8 * 30, 140, 255],
            );
        }
    }
    fs::write(
        samples.join("replacement.png"),
        make_png(72, 72, &replacement_rgba),
    )
    .unwrap();
    fs::write(
        samples.join("static.png"),
        make_png(32, 32, &vec![200u8; 32 * 32 * 4]),
    )
    .unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [
                {
                    "source": "synthetic/grid.png",
                    "placement": {"path": "/characters/hero"},
                    "metadata": {"title": "Grid hero"},
                    "frame_structure": grid_frame_structure(12.0)
                },
                {
                    "source": "static.png",
                    "placement": {"path": "/characters/other"},
                    "metadata": {"title": "Static other"},
                    "frame_structure": {"mode": "single"}
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    start_core(&runtime, &library);
    let root = run_json(
        &runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();

    let plan_text = run_text(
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
        plan_text.contains("Status: succeeded"),
        "plan text: {plan_text}"
    );
    assert!(
        plan_text.contains("placement=/characters/hero"),
        "plan text: {plan_text}"
    );
    assert!(
        plan_text.contains("frame mode=grid slot_count=4"),
        "plan text: {plan_text}"
    );
    assert!(
        plan_text.contains("kind=slot_overlay"),
        "plan text: {plan_text}"
    );

    let plan = run_json(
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
    );
    assert_eq!(plan["status"], json!("succeeded"));
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = run_json(
        &runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(commit["status"], json!("succeeded"));
    let items = commit["result"]["import_commit"]["items"]
        .as_array()
        .unwrap();
    let asset_id = items[0]["asset_id"].as_str().unwrap().to_string();
    let v1 = items[0]["version_id"].as_str().unwrap().to_string();
    let asset_b = items[1]["asset_id"].as_str().unwrap().to_string();

    // detect: JSON and human output expose candidate details.
    let detect = run_json(
        &runtime,
        &[
            "asset",
            "detect",
            "--root-id",
            &root_id,
            "--source",
            "synthetic/grid.png",
            "--json",
        ],
    );
    assert_eq!(detect["source"], json!("synthetic/grid.png"));
    assert_eq!(detect["source_width"], json!(72));
    assert_eq!(detect["source_height"], json!(72));
    let candidates = detect["candidates"].as_array().unwrap();
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate["source_kind"] == json!("detected")
                && candidate["frame_structure"]["mode"] == json!("grid"))
    );
    assert_eq!(candidates.last().unwrap()["source_kind"], json!("single"));
    let detect_text = run_text(
        &runtime,
        &[
            "asset",
            "detect",
            "--root-id",
            &root_id,
            "--source",
            "synthetic/grid.png",
        ],
    );
    assert!(
        detect_text.contains("source_kind=detected"),
        "detect text: {detect_text}"
    );
    assert!(
        detect_text.contains("source_kind=single"),
        "detect text: {detect_text}"
    );
    assert!(
        detect_text.contains("frame_structure={"),
        "detect text: {detect_text}"
    );
    assert!(
        detect_text.contains("summary: mode="),
        "detect text: {detect_text}"
    );
    assert!(
        detect_text.contains("timing_assumed"),
        "detect text: {detect_text}"
    );

    // replace_content: dry run reports a plan without writing; formal reuse
    // creates a new version with the same frame structure.
    let replace_dry_text = run_text(
        &runtime,
        &[
            "asset",
            "replace-content",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v1,
            "--root-id",
            &root_id,
            "--source",
            "replacement.png",
            "--frame-structure",
            r#"{"mode":"single"}"#,
            "--dry-run",
        ],
    );
    assert!(
        replace_dry_text.contains("Applied: false"),
        "replace dry text: {replace_dry_text}"
    );
    assert!(
        replace_dry_text.contains("Plan: class=static_image"),
        "replace dry text: {replace_dry_text}"
    );
    let replace = run_json(
        &runtime,
        &[
            "asset",
            "replace-content",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v1,
            "--root-id",
            &root_id,
            "--source",
            "replacement.png",
            "--reuse-frame-structure",
            "--idempotency-key",
            "replace-1",
            "--json",
        ],
    );
    assert_eq!(replace["dry_run"], json!(false));
    assert_eq!(replace["applied"], json!(true));
    assert_eq!(replace["previous_version_id"], json!(v1));
    let v2 = replace["current_version_id"].as_str().unwrap().to_string();
    assert_ne!(v2, v1);
    assert_eq!(replace["new_version_id"], json!(v2));
    assert_eq!(replace["version"]["origin"], json!("replace_content"));
    assert_eq!(replace["version"]["version_number"], json!(2));
    assert_eq!(replace["version"]["frame_map"]["mode"], json!("grid"));
    assert!(replace.get("plan").is_none());

    // set_frame_structure: dry run then formal FPS change, plus stale conflict.
    let fps24_path = tmp.path().join("fps24.json");
    fs::write(
        &fps24_path,
        serde_json::to_vec(&grid_frame_structure(24.0)).unwrap(),
    )
    .unwrap();
    let set_dry = run_json(
        &runtime,
        &[
            "asset",
            "set-frame-structure",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v2,
            "--frame-structure",
            fps24_path.to_str().unwrap(),
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(set_dry["status"], json!("would_update"));
    assert_eq!(set_dry["changed"], json!(true));
    assert_eq!(set_dry["applied"], json!(false));
    assert_eq!(set_dry["previous_version_id"], json!(v2));
    assert_eq!(set_dry["current_version_id"], json!(v2));
    assert_eq!(set_dry["plan"]["sequences"][0]["fps"], json!(24.0));
    assert!(set_dry.get("version").is_none());
    assert_eq!(set_dry["diff"]["changed"], json!(true));
    assert_eq!(
        set_dry["diff"]["sequences_changed"][0]["name"],
        json!("default")
    );
    assert_eq!(
        set_dry["diff"]["sequences_changed"][0]["fields"],
        json!(["fps"])
    );

    let fps24_inline = serde_json::to_string(&grid_frame_structure(24.0)).unwrap();
    let set_formal = run_json(
        &runtime,
        &[
            "asset",
            "set-frame-structure",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v2,
            "--frame-structure",
            &fps24_inline,
            "--idempotency-key",
            "set-fps-24",
            "--json",
        ],
    );
    assert_eq!(set_formal["status"], json!("updated"));
    assert_eq!(set_formal["applied"], json!(true));
    assert_eq!(set_formal["changed"], json!(true));
    assert_eq!(set_formal["previous_version_id"], json!(v2));
    let v3 = set_formal["current_version_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(set_formal["new_version_id"], json!(v3));
    assert_eq!(set_formal["version"]["origin"], json!("structure_update"));
    assert_eq!(set_formal["version"]["version_number"], json!(3));
    assert_eq!(set_formal["version"]["sequences"][0]["fps"], json!(24.0));
    assert!(set_formal.get("plan").is_none());

    let fps12_inline = serde_json::to_string(&grid_frame_structure(12.0)).unwrap();
    let stale = run_shiori(
        &runtime,
        &[
            "asset",
            "set-frame-structure",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v2,
            "--frame-structure",
            &fps12_inline,
            "--dry-run",
            "--json",
        ],
    );
    assert!(!stale.status.success());
    let stale_stderr = String::from_utf8_lossy(&stale.stderr);
    assert!(
        stale_stderr.contains("stale_version"),
        "stale stderr: {stale_stderr}"
    );

    // restore_version: dry run plan then formal restore of v1 as v4.
    let restore_dry = run_json(
        &runtime,
        &[
            "asset",
            "restore-version",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v3,
            "--version-id",
            &v1,
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(restore_dry["status"], json!("would_restore"));
    assert_eq!(restore_dry["changed"], json!(true));
    assert_eq!(restore_dry["applied"], json!(false));
    assert_eq!(restore_dry["restored_from_version_id"], json!(v1));
    assert_eq!(restore_dry["current_version_id"], json!(v3));
    assert_eq!(restore_dry["plan"]["sequences"][0]["fps"], json!(12.0));
    assert!(restore_dry.get("version").is_none());

    let restore = run_json(
        &runtime,
        &[
            "asset",
            "restore-version",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v3,
            "--version-id",
            &v1,
            "--idempotency-key",
            "restore-v1",
            "--json",
        ],
    );
    assert_eq!(restore["status"], json!("restored"));
    assert_eq!(restore["applied"], json!(true));
    assert_eq!(restore["changed"], json!(true));
    assert_eq!(restore["previous_version_id"], json!(v3));
    let v4 = restore["current_version_id"].as_str().unwrap().to_string();
    assert_ne!(v4, v1);
    assert_ne!(v4, v3);
    assert_eq!(restore["new_version_id"], json!(v4));
    assert_eq!(restore["restored_from_version_id"], json!(v1));
    assert_eq!(restore["version"]["origin"], json!("restore"));
    assert_eq!(restore["version"]["version_number"], json!(4));
    assert_eq!(restore["version"]["sequences"][0]["fps"], json!(12.0));
    assert!(restore.get("plan").is_none());

    // move: dry run, formal move and placement conflict.
    let move_dry_text = run_text(
        &runtime,
        &[
            "asset",
            "move",
            "--asset-id",
            &asset_id,
            "--placement",
            "/characters/hero/moved",
            "--expected-version",
            &v4,
            "--expected-placement",
            "/characters/hero",
            "--dry-run",
        ],
    );
    assert!(
        move_dry_text.contains("status=would_move"),
        "move dry text: {move_dry_text}"
    );
    assert!(
        move_dry_text.contains("placement=/characters/hero/moved"),
        "move dry text: {move_dry_text}"
    );
    let unchanged = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &asset_id, "--json"],
    );
    assert_eq!(
        unchanged["items"][0]["asset"]["placement"]["path"],
        json!("/characters/hero")
    );
    let moved = run_json(
        &runtime,
        &[
            "asset",
            "move",
            "--asset-id",
            &asset_id,
            "--placement",
            "/characters/hero/moved",
            "--expected-version",
            &v4,
            "--expected-placement",
            "/characters/hero",
            "--idempotency-key",
            "move-1",
            "--json",
        ],
    );
    assert_eq!(moved["status"], json!("succeeded"));
    assert_eq!(moved["items"][0]["status"], json!("moved"));
    assert_eq!(moved["items"][0]["applied"], json!(true));
    assert_eq!(moved["items"][0]["changed"], json!(true));
    assert_eq!(
        moved["items"][0]["placement"]["path"],
        json!("/characters/hero/moved")
    );
    let conflict = run_json(
        &runtime,
        &[
            "asset",
            "move",
            "--asset-id",
            &asset_b,
            "--placement",
            "/characters/hero/moved",
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(conflict["status"], json!("failed"));
    assert_eq!(conflict["items"][0]["ok"], json!(false));
    assert_eq!(conflict["items"][0]["status"], json!("failed"));
    assert_eq!(conflict["items"][0]["error"]["code"], json!("conflict"));
    assert_eq!(
        conflict["items"][0]["error"]["details"]["reason"],
        json!("placement_conflict")
    );
    assert_eq!(
        conflict["items"][0]["error"]["details"]["current_asset_id"],
        json!(asset_id)
    );

    // trash (including delete alias), then restore.
    let alias = run_json(
        &runtime,
        &[
            "asset",
            "delete",
            "--asset-id",
            &asset_b,
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(alias["items"][0]["status"], json!("would_trash"));
    let trash_dry = run_json(
        &runtime,
        &[
            "asset",
            "trash",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v4,
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(trash_dry["dry_run"], json!(true));
    assert_eq!(trash_dry["items"][0]["status"], json!("would_trash"));
    assert_eq!(trash_dry["items"][0]["applied"], json!(false));
    assert_eq!(trash_dry["items"][0]["changed"], json!(true));
    assert_eq!(
        trash_dry["items"][0]["lifecycle"]["status"],
        json!("active")
    );
    assert!(trash_dry["items"][0]["purge_after"].as_str().is_some());
    let trash_text = run_text(
        &runtime,
        &[
            "asset",
            "trash",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v4,
            "--idempotency-key",
            "trash-1",
        ],
    );
    assert!(
        trash_text.contains("status=trashed"),
        "trash text: {trash_text}"
    );
    assert!(
        trash_text.contains("lifecycle=trashed"),
        "trash text: {trash_text}"
    );
    assert!(
        trash_text.contains("purge_after="),
        "trash text: {trash_text}"
    );
    let trashed = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &asset_id, "--json"],
    );
    assert_eq!(
        trashed["items"][0]["asset"]["lifecycle"]["status"],
        json!("trashed")
    );
    assert!(
        trashed["items"][0]["asset"]["lifecycle"]["purge_after"]
            .as_str()
            .is_some()
    );

    let restore_dry = run_json(
        &runtime,
        &[
            "asset",
            "restore",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v4,
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(restore_dry["items"][0]["status"], json!("would_restore"));
    assert_eq!(restore_dry["items"][0]["applied"], json!(false));
    assert_eq!(
        restore_dry["items"][0]["lifecycle"]["status"],
        json!("trashed")
    );
    let restore_text = run_text(
        &runtime,
        &[
            "asset",
            "restore",
            "--asset-id",
            &asset_id,
            "--expected-version",
            &v4,
            "--idempotency-key",
            "restore-trash-1",
        ],
    );
    assert!(
        restore_text.contains("status=restored"),
        "restore text: {restore_text}"
    );
    assert!(
        restore_text.contains("lifecycle=active"),
        "restore text: {restore_text}"
    );
    assert!(
        restore_text.contains("placement=/characters/hero/moved"),
        "restore text: {restore_text}"
    );
    let restored = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &asset_id, "--json"],
    );
    assert_eq!(
        restored["items"][0]["asset"]["lifecycle"]["status"],
        json!("active")
    );
    assert_eq!(
        restored["items"][0]["asset"]["placement"]["path"],
        json!("/characters/hero/moved")
    );

    // retention get/set and purge dry run/formal.
    let policy = run_json(&runtime, &["retention", "get", "--json"]);
    assert_eq!(policy["trash_retention_seconds"], json!(604800));
    assert!(policy.get("updated_at").is_none());
    let policy_text = run_text(&runtime, &["retention", "get"]);
    assert!(
        policy_text.contains("trash_retention_seconds=604800"),
        "retention text: {policy_text}"
    );
    let updated_policy = run_json(
        &runtime,
        &[
            "retention",
            "set",
            "--trash-retention-seconds",
            "3600",
            "--idempotency-key",
            "retention-set-1",
            "--json",
        ],
    );
    assert_eq!(updated_policy["trash_retention_seconds"], json!(3600));
    assert!(updated_policy["updated_at"].as_str().is_some());
    let set_policy_text = run_text(
        &runtime,
        &["retention", "set", "--trash-retention-seconds", "3600"],
    );
    assert!(
        set_policy_text.contains("trash_retention_seconds=3600"),
        "retention set text: {set_policy_text}"
    );

    let purge_dry = run_json(
        &runtime,
        &[
            "retention",
            "purge",
            "--asset-id",
            &asset_b,
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(purge_dry["dry_run"], json!(true));
    assert_eq!(purge_dry["status"], json!("succeeded"));
    assert_eq!(purge_dry["items"][0]["status"], json!("would_purge"));
    assert_eq!(purge_dry["items"][0]["applied"], json!(false));
    assert_eq!(purge_dry["items"][0]["changed"], json!(true));
    assert_eq!(
        purge_dry["items"][0]["lifecycle"]["status"],
        json!("active")
    );
    let purge_text = run_text(
        &runtime,
        &[
            "retention",
            "purge",
            "--asset-id",
            &asset_b,
            "--idempotency-key",
            "purge-1",
        ],
    );
    assert!(
        purge_text.contains("status=purged"),
        "purge text: {purge_text}"
    );
    assert!(
        purge_text.contains("lifecycle=purged"),
        "purge text: {purge_text}"
    );
    let purged_get = run_shiori(
        &runtime,
        &["asset", "get", "--asset-id", &asset_b, "--json"],
    );
    assert!(!purged_get.status.success());
    let purged_get_json: Value =
        serde_json::from_slice(&purged_get.stdout).expect("purged asset get JSON");
    assert_eq!(purged_get_json["items"][0]["ok"], json!(false));
    assert_eq!(
        purged_get_json["items"][0]["error"]["code"],
        json!("not_found")
    );
    let purge_again = run_json(
        &runtime,
        &[
            "retention",
            "purge",
            "--asset-id",
            &asset_b,
            "--dry-run",
            "--json",
        ],
    );
    assert_eq!(purge_again["items"][0]["ok"], json!(false));
    assert_eq!(
        purge_again["items"][0]["error"]["details"]["reason"],
        json!("asset_purged")
    );

    stop_core(&runtime);
}

#[test]
fn cli_upload_put_chunks_large_file_idempotently() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let payload_path = tmp.path().join("payload.bin");
    let payload: Vec<u8> = (0..2_100_001usize)
        .map(|index| (index % 251) as u8)
        .collect();
    fs::write(&payload_path, &payload).unwrap();

    start_core(&runtime, &library);
    let session_id = issue_session(&runtime);
    let created = run_json(
        &runtime,
        &[
            "upload",
            "create",
            "--session-id",
            &session_id,
            "--target-placement",
            "/bulk",
            "--json",
        ],
    );
    let upload_id = created["upload_id"].as_str().unwrap().to_string();
    let put_args = [
        "upload",
        "put",
        "--upload-id",
        &upload_id,
        "--path",
        "payload.bin",
        "--file",
        payload_path.to_str().unwrap(),
        "--idempotency-key",
        "chunked-upload",
        "--json",
    ];
    let put = run_json(&runtime, &put_args);
    assert_eq!(put["upload_id"], json!(upload_id));
    assert_eq!(put["path"], json!("payload.bin"));
    assert_eq!(put["size_bytes"], json!(payload.len()));
    assert_eq!(put["received_offset"], json!(payload.len()));
    // Replaying the whole chunked request with the same idempotency key keeps
    // the same result and does not append duplicate chunks.
    let replay = run_json(&runtime, &put_args);
    assert_eq!(replay, put);
    let listed = run_json(
        &runtime,
        &["upload", "list", "--session-id", &session_id, "--json"],
    );
    assert_eq!(
        listed["sessions"][0]["files"][0]["size_bytes"],
        json!(payload.len())
    );
    let sealed = run_json(
        &runtime,
        &["upload", "seal", "--upload-id", &upload_id, "--json"],
    );
    assert_eq!(sealed["status"], json!("sealed"));
    assert_eq!(sealed["files"][0]["size_bytes"], json!(payload.len()));
    assert_eq!(sealed["files"][0]["sha256"].as_str().unwrap().len(), 64);

    stop_core(&runtime);
}

#[test]
fn cli_mixed_direct_import_preserves_precheck_failures_and_replay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    fs::create_dir_all(&samples).unwrap();
    let png = make_png(64, 64, &vec![140u8; 64 * 64 * 4]);
    fs::write(samples.join("idle.png"), &png).unwrap();
    fs::write(samples.join("notes.txt"), b"fixture").unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [
                { "source": "notes.txt", "frame_structure": {"mode": "single"} },
                { "source": "idle.png", "frame_structure": {"mode": "single"} }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    start_core(&runtime, &library);
    let session_id = issue_session(&runtime);
    let created = run_json(
        &runtime,
        &[
            "upload",
            "create",
            "--session-id",
            &session_id,
            "--target-placement",
            "/cli/mixed",
            "--json",
        ],
    );
    let upload_id = created["upload_id"].as_str().unwrap().to_string();
    for path in ["idle.png", "notes.txt"] {
        run_json(
            &runtime,
            &[
                "upload",
                "put",
                "--upload-id",
                &upload_id,
                "--path",
                path,
                "--file",
                samples.join(path).to_str().unwrap(),
                "--json",
            ],
        );
    }
    let sealed = run_json(
        &runtime,
        &["upload", "seal", "--upload-id", &upload_id, "--json"],
    );
    assert_eq!(sealed["status"], json!("sealed"));

    let plan = run_json(
        &runtime,
        &[
            "import",
            "plan",
            "--upload-id",
            &upload_id,
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(plan["status"], json!("partial"));
    assert_eq!(plan["success_count"], json!(1));
    assert_eq!(plan["failure_count"], json!(1));
    assert_eq!(plan["items"][0]["index"], json!(0));
    assert_eq!(plan["items"][0]["error"]["code"], json!("invalid_request"));
    assert_eq!(
        plan["items"][0]["error"]["details"]["reason"],
        json!("frame_structure_not_applicable")
    );
    assert_eq!(plan["items"][1]["index"], json!(1));
    assert_eq!(plan["items"][1]["ok"], json!(true));
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();

    let commit_args = [
        "import",
        "commit",
        "--draft-id",
        &draft_id,
        "--wait",
        "--idempotency-key",
        "cli-mixed-commit",
        "--json",
    ];
    let job = run_json(&runtime, &commit_args);
    assert_eq!(job["status"], json!("partial"), "job: {job}");
    assert_eq!(job["progress"]["completed"], json!(2));
    assert_eq!(job["progress"]["total"], json!(2));
    let result = &job["result"]["import_commit"];
    assert_eq!(result["draft_id"], json!(draft_id));
    assert_eq!(result["success_count"], json!(1));
    assert_eq!(result["failure_count"], json!(1));
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["index"], json!(0));
    assert_eq!(items[0]["source"], json!("notes.txt"));
    assert_eq!(items[0]["ok"], json!(false));
    assert_eq!(items[0]["error"]["code"], json!("invalid_request"));
    assert_eq!(items[1]["index"], json!(1));
    assert_eq!(items[1]["source"], json!("idle.png"));
    assert_eq!(items[1]["ok"], json!(true));
    let asset_id = items[1]["asset_id"].as_str().unwrap().to_string();
    let fetched = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &asset_id, "--json"],
    );
    assert_eq!(
        fetched["items"][0]["asset"]["placement"]["path"],
        json!("/cli/mixed")
    );

    let replayed = run_json(&runtime, &commit_args);
    assert_eq!(replayed["job_id"], job["job_id"]);
    assert_eq!(replayed["status"], json!("partial"));
    assert_eq!(
        replayed["result"]["import_commit"]["items"],
        result["items"]
    );
    stop_core(&runtime);
}
