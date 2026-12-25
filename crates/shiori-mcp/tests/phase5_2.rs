//! Phase 5.2 MCP tests: timed previews, audition, timed export specs,
//! timed search/similar reference output and tool-missing degradation.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use base64::Engine as _;
use common::{Fixture, McpClient, commit_manifest, issue_session, wait_job};
use serde_json::{Value, json};
use shiori_api::{
    CapabilityTier, ErrorCode, FileRole, FileSpec, ImportManifest, ImportManifestItem, JobStatus,
    MediaIndexSubmitParams,
};

const WIDTH: u32 = 16;
const HEIGHT: u32 = 16;
const FRAMES: usize = 96;
const FPS: u32 = 24;
const AUDIO_MS: u64 = 4_000;

fn tool_ok(response: &Value) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected JSON-RPC success, got: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(false),
        "tool returned error: {result}"
    );
    result.clone()
}

fn tool_error(response: &Value) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected tool error result, got JSON-RPC error: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(true),
        "expected tool error: {result}"
    );
    result["structuredContent"]["error"].clone()
}

fn assert_error(response: &Value, code: ErrorCode) -> Value {
    let error = tool_error(response);
    assert_eq!(
        error["code"],
        json!(code.as_str()),
        "unexpected error: {error}"
    );
    error
}

fn tool_text(response: &Value) -> String {
    let result = if response.get("result").is_some() {
        &response["result"]
    } else {
        response
    };
    result["content"]
        .as_array()
        .expect("content blocks")
        .iter()
        .filter(|block| block["type"] == json!("text"))
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_names(client: &mut McpClient) -> Vec<String> {
    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name").to_string())
        .collect()
}

fn which(name: &str) -> bool {
    let file_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(&file_name).is_file()))
        .unwrap_or(false)
}

fn ffmpeg_tools_available() -> bool {
    which("ffmpeg") && which("ffprobe")
}

fn require_ffmpeg_or_skip(context: &str) -> bool {
    if ffmpeg_tools_available() {
        return true;
    }
    if std::env::var("SHIORI_REQUIRE_FFMPEG_TESTS").ok().as_deref() == Some("1") {
        panic!("SHIORI_REQUIRE_FFMPEG_TESTS=1 but ffmpeg/ffprobe are unavailable: {context}");
    }
    eprintln!("SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable context={context}");
    false
}

fn write_wav(path: &Path, sample_rate: u32, duration_ms: u64, bursts: &[(u64, u64, f64)]) {
    let total = (u64::from(sample_rate) * duration_ms / 1000) as usize;
    let mut samples = Vec::with_capacity(total);
    for index in 0..total {
        let ms = index as f64 * 1000.0 / f64::from(sample_rate);
        let mut value = 0.0f64;
        for (start_ms, end_ms, freq) in bursts {
            if ms >= *start_ms as f64 && ms < *end_ms as f64 {
                let t = index as f64 / f64::from(sample_rate);
                value = (2.0 * std::f64::consts::PI * freq * t).sin() * 0.38;
            }
        }
        samples.push((value * 32767.0) as i16);
    }
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn frame_color(index: u32) -> [u8; 4] {
    [
        ((index * 2) % 256) as u8,
        ((index * 3) % 256) as u8,
        ((index * 5) % 256) as u8,
        255,
    ]
}

fn generate_av_clip(video_path: &Path, audio_bursts: &[(u64, u64, f64)]) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = video_path.with_extension("raw");
    let wav_path = video_path.with_extension("wav");
    let mut raw = Vec::with_capacity(FRAMES * (WIDTH * HEIGHT * 4) as usize);
    for index in 0..FRAMES {
        let pixel = frame_color(index as u32);
        for _ in 0..(WIDTH * HEIGHT) {
            raw.extend_from_slice(&pixel);
        }
    }
    fs::write(&raw_path, &raw).unwrap();
    write_wav(&wav_path, 16_000, AUDIO_MS, audio_bursts);
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
        ])
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
        .arg("-i")
        .arg(&raw_path)
        .arg("-i")
        .arg(&wav_path)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "ffv1",
            "-pix_fmt",
            "rgba",
            "-c:a",
            "pcm_s16le",
            "-t",
        ])
        .arg(format!("{:.3}", AUDIO_MS as f64 / 1000.0))
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode AV clip");
    let _ = fs::remove_file(&raw_path);
    let _ = fs::remove_file(&wav_path);
}

fn sidecar_srt(first: &str, second: &str) -> String {
    format!(
        "1\n00:00:00,500 --> 00:00:01,200\n{first}\n\n2\n00:00:02,500 --> 00:00:03,100\n{second}\n"
    )
}

fn clip_item() -> ImportManifestItem {
    ImportManifestItem {
        source: "media/clip.mkv".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Subtitle,
            source: "media/clip.srt".to_string(),
            name: None,
        }]),
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

fn wait_media_index(fixture: &mut Fixture, asset_id: &str, version_id: &str) -> Value {
    let submit = fixture
        .admin
        .admin_media_index_submit(
            &MediaIndexSubmitParams {
                asset_id: asset_id.to_string(),
                version_id: Some(version_id.to_string()),
                force: None,
            },
            None,
        )
        .expect("submit media index");
    let job = wait_job(&mut fixture.admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    serde_json::to_value(&job).expect("job json")
}

fn write_clip_fixture(fixture: &Fixture, with_real_media: bool) {
    if with_real_media {
        generate_av_clip(
            &fixture.samples.root.join("media/clip.mkv"),
            &[(0, 800, 440.0), (1600, 2400, 660.0)],
        );
    } else {
        let path = fixture.samples.root.join("media/clip.mkv");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("media dir");
        }
        fs::write(path, b"not a real matroska container").expect("write corrupt clip");
    }
    let srt_path = fixture.samples.root.join("media/clip.srt");
    if let Some(parent) = srt_path.parent() {
        fs::create_dir_all(parent).expect("media dir");
    }
    fs::write(
        srt_path,
        sidecar_srt("lantern in the mist", "another lantern"),
    )
    .expect("write srt");
}

fn import_clip(fixture: &mut Fixture) -> (String, String) {
    let root_id = fixture.root_id.clone();
    let (_, items) = commit_manifest(
        &mut fixture.admin,
        &root_id,
        ImportManifest {
            items: vec![clip_item()],
        },
    );
    let item = items.first().expect("import item");
    (
        item.asset_id.clone().expect("asset id"),
        item.version_id.clone().expect("version id"),
    )
}

#[test]
fn phase5_2_tool_surface_schemas_and_validation() {
    let mut fixture = Fixture::setup();
    let ro = issue_session(&mut fixture.admin, "phase5-2-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(
        &mut fixture.admin,
        "phase5-2-mw",
        CapabilityTier::MetadataWrite,
    );
    let fw = issue_session(
        &mut fixture.admin,
        "phase5-2-fw",
        CapabilityTier::FullContentWrite,
    );
    let mut ro_client = McpClient::start(&fixture.runtime, &ro.token);
    let mut mw_client = McpClient::start(&fixture.runtime, &mw.token);
    let mut fw_client = McpClient::start(&fixture.runtime, &fw.token);
    ro_client.initialize_and_notify();
    mw_client.initialize_and_notify();
    fw_client.initialize_and_notify();

    let ro_names = tool_names(&mut ro_client);
    let mw_names = tool_names(&mut mw_client);
    let fw_names = tool_names(&mut fw_client);
    assert_eq!(ro_names.len(), 13, "{ro_names:?}");
    assert_eq!(mw_names.len(), 15, "{mw_names:?}");
    assert_eq!(fw_names.len(), 21, "{fw_names:?}");
    let mut all = fw_names.clone();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 21);

    let listed = fw_client.request("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools");
    let tool = |name: &str| {
        tools
            .iter()
            .find(|tool| tool["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing tool {name}"))
            .clone()
    };
    let previews = tool("get_previews");
    assert!(
        previews["inputSchema"]["properties"]["timed"]["properties"]["sample_rate_hz"].is_object()
    );
    let export = tool("export_assets");
    let modes = export["inputSchema"]["properties"]["spec"]["properties"]["mode"]["enum"]
        .as_array()
        .expect("modes");
    assert!(modes.contains(&json!("timed_frames")));
    assert!(export["inputSchema"]["properties"]["spec"]["properties"]["timed"].is_object());
    let similar = tool("find_similar");
    assert!(
        similar["inputSchema"]["properties"]["reference"]["properties"]["track_id"].is_object()
    );
    assert!(similar["inputSchema"]["properties"]["reference"]["properties"]["time_ms"].is_object());
    let inspect = tool("inspect_content");
    let actions = inspect["inputSchema"]["properties"]["action"]["enum"]
        .as_array()
        .expect("actions");
    assert!(actions.contains(&json!("audition")));
    assert!(inspect["inputSchema"]["properties"]["start_ms"].is_object());

    // Adapter schema validation before Core.
    let missing_timed_rate = ro_client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "filmstrip",
            "timed": { "start_ms": 0, "end_ms": 500 }
        }),
    );
    let error = assert_error(&missing_timed_rate, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("timed.sample_rate_hz"));
    assert_eq!(error["details"]["reason"], json!("missing_field"));

    let timed_kind = ro_client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "frame",
            "timed": {
                "start_ms": 0,
                "end_ms": 500,
                "sample_rate_hz": { "num": 24, "den": 1 }
            }
        }),
    );
    let error = assert_error(&timed_kind, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("kind"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));

    let candidate_timed = ro_client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "candidate_set_id": "set",
            "candidate_index": 0,
            "kind": "filmstrip",
            "timed": {
                "start_ms": 0,
                "end_ms": 500,
                "sample_rate_hz": { "num": 24, "den": 1 }
            }
        }),
    );
    let error = assert_error(&candidate_timed, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("candidate_set_id"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));

    let candidate_reference = ro_client.tools_call(
        "find_similar",
        json!({
            "reference": {
                "candidate_set_id": "set",
                "index": 0,
                "track_id": "v0"
            }
        }),
    );
    let error = assert_error(&candidate_reference, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("reference"));
    assert_eq!(error["details"]["reason"], json!("invalid_reference"));

    let missing_start = ro_client.tools_call(
        "inspect_content",
        json!({ "action": "audition", "asset_id": fixture.a.asset_id }),
    );
    let error = assert_error(&missing_start, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("start_ms"));
    assert_eq!(error["details"]["reason"], json!("missing_field"));

    let caps = tool_ok(&ro_client.tools_call("get_capabilities", json!({})));
    assert_eq!(
        caps["structuredContent"]["visible_tools"]
            .as_array()
            .expect("visible tools")
            .len(),
        13
    );

    let _ = ro_client.close_and_wait();
    let _ = mw_client.close_and_wait();
    let _ = fw_client.close_and_wait();
    fixture.stop();
}

#[test]
fn phase5_2_tool_missing_metadata_search_audition_and_timed_validation() {
    let mut fixture = Fixture::setup_with_env(&[("PATH", "/nonexistent-shiori-tools")]);
    write_clip_fixture(&fixture, false);
    let (asset_id, version_id) = import_clip(&mut fixture);
    let media_job = wait_media_index(&mut fixture, &asset_id, &version_id);
    let media_job_id = media_job["job_id"].as_str().expect("job id").to_string();

    let ro = issue_session(
        &mut fixture.admin,
        "phase5-2-missing",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.runtime, &ro.token);
    client.initialize_and_notify();

    let formats = tool_ok(&client.tools_call("inspect_content", json!({ "action": "formats" })));
    let formats_text = tool_text(&formats);
    assert!(formats_text.contains("timed_media"), "{formats_text}");
    assert!(formats_text.contains("ffmpeg"), "{formats_text}");
    let formats_json = &formats["structuredContent"]["formats"];
    let timed_format = formats_json
        .as_array()
        .expect("formats")
        .iter()
        .find(|format| format["format_id"] == json!("mkv"))
        .expect("mkv format");
    let tools = timed_format["tools"].as_array().expect("tools");
    assert!(
        tools
            .iter()
            .any(|tool| tool["id"] == json!("ffmpeg") && tool["available"] == json!(false)),
        "{tools:?}"
    );

    let inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "inspect", "asset_id": asset_id, "version_id": version_id }),
    ));
    let inspect_text = tool_text(&inspect);
    assert!(inspect_text.contains("timed_index:"), "{inspect_text}");
    assert_eq!(
        inspect["structuredContent"]["profile"]["parse_state"],
        json!("tool_missing")
    );
    assert!(inspect["structuredContent"]["timed_index"].is_object());

    let units = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "units",
            "asset_id": asset_id,
            "version_id": version_id,
            "kind": "subtitle_cue"
        }),
    ));
    let items = units["structuredContent"]["items"]
        .as_array()
        .expect("units");
    assert_eq!(items.len(), 2, "{items:?}");
    assert!(items.iter().all(|unit| unit["track_id"] == json!("sub0")));
    assert!(items.iter().any(|unit| unit["start_ms"] == json!(500)));
    let units_text = tool_text(&units);
    assert!(units_text.contains("track_id=sub0"), "{units_text}");
    assert!(units_text.contains("start_ms=500"), "{units_text}");

    let preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "preview",
            "asset_id": asset_id,
            "version_id": version_id,
            "time_ms": 700
        }),
    ));
    let preview_text = tool_text(&preview);
    assert!(
        preview_text.contains("Timed:") || preview_text.contains("timed:"),
        "{preview_text}"
    );
    assert!(
        preview_text.contains("audition_via=content.audition"),
        "{preview_text}"
    );
    assert!(preview["structuredContent"]["timed"].is_object());
    assert!(
        preview["structuredContent"]["blocks"]
            .as_array()
            .expect("blocks")
            .iter()
            .any(|block| block["text"]
                .as_str()
                .is_some_and(|text| text.contains("lantern")))
    );

    let tool_missing = client.tools_call(
        "inspect_content",
        json!({
            "action": "audition",
            "asset_id": asset_id,
            "start_ms": 0,
            "end_ms": 500
        }),
    );
    let error = assert_error(&tool_missing, ErrorCode::UnsupportedType);
    assert_eq!(error["details"]["reason"], json!("tool_missing"));

    let not_timed = client.tools_call(
        "inspect_content",
        json!({
            "action": "audition",
            "asset_id": fixture.a.asset_id,
            "start_ms": 0,
            "end_ms": 500
        }),
    );
    let error = assert_error(&not_timed, ErrorCode::UnsupportedType);
    assert_eq!(error["details"]["reason"], json!("unsupported_asset_class"));

    let timed_preview_error = client.tools_call(
        "get_previews",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "kind": "filmstrip",
            "timed": {
                "start_ms": 0,
                "end_ms": 500,
                "sample_rate_hz": { "num": 24, "den": 1 }
            }
        }),
    );
    let error = assert_error(&timed_preview_error, ErrorCode::UnsupportedType);
    assert_eq!(error["details"]["reason"], json!("tool_missing"));

    let job = tool_ok(&client.tools_call("get_job", json!({ "job_id": media_job_id })));
    let job_text = tool_text(&job);
    assert!(job_text.contains("result: media_index"), "{job_text}");
    assert!(job_text.contains("tool_missing=true"), "{job_text}");
    assert_eq!(
        job["structuredContent"]["result"]["media_index"]["tool_missing"],
        json!(true)
    );

    let search = tool_ok(&client.tools_call("search_assets", json!({ "query": "lantern" })));
    let search_text = tool_text(&search);
    assert!(search_text.contains("timed_match:"), "{search_text}");
    assert!(search_text.contains("track_id=sub0"), "{search_text}");
    assert!(search_text.contains("start_ms="), "{search_text}");
    let card = search["structuredContent"]["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|card| card["version_id"] == json!(version_id))
        .expect("video card");
    let timed_matches = card["timed_matches"].as_array().expect("timed matches");
    assert!(timed_matches.len() >= 2, "{card}");
    assert!(
        timed_matches
            .iter()
            .all(|timed| timed["hit_basis"] == json!("subtitle")
                && timed["track_id"] == json!("sub0"))
    );
    let locations = card["content_locations"].as_array().expect("locations");
    assert!(
        locations
            .iter()
            .all(|location| location["track_id"] == json!("sub0") && location["start_ms"].is_u64()),
        "{locations:?}"
    );

    // Timed export spec validation passes through Core.
    let target = tempfile::tempdir().expect("target");
    let missing_timed = client.tools_call(
        "export_assets",
        json!({
            "target_dir": target.path().to_string_lossy(),
            "spec": { "mode": "timed_frames" },
            "items": [{ "asset_id": asset_id, "version_id": version_id }]
        }),
    );
    let error = assert_error(&missing_timed, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("spec.timed"));
    let selection_conflict = client.tools_call(
        "export_assets",
        json!({
            "target_dir": target.path().to_string_lossy(),
            "spec": {
                "mode": "timed_frames",
                "selection": { "scope": "all" },
                "timed": {
                    "start_ms": 0,
                    "end_ms": 500,
                    "sample_rate_hz": { "num": 24, "den": 1 }
                }
            },
            "items": [{ "asset_id": asset_id, "version_id": version_id }]
        }),
    );
    let error = assert_error(&selection_conflict, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("spec.selection"));
    assert_eq!(error["details"]["reason"], json!("not_allowed_for_mode"));

    // Non-timed references reject timed fields before provider lookup.
    let not_timed_reference = client.tools_call(
        "find_similar",
        json!({ "reference": { "asset_id": fixture.a.asset_id, "track_id": "v0" } }),
    );
    let error = assert_error(&not_timed_reference, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("reference.track_id"));
    assert_eq!(error["details"]["reason"], json!("unsupported_asset_class"));
    let time_reference = client.tools_call(
        "find_similar",
        json!({ "reference": { "asset_id": fixture.a.asset_id, "time_ms": 100 } }),
    );
    let error = assert_error(&time_reference, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("reference.time_ms"));
    assert_eq!(error["details"]["reason"], json!("unsupported_asset_class"));

    let _ = client.close_and_wait();
    fixture.stop();
}

#[test]
fn phase5_2_timed_preview_export_audition_and_find_similar() {
    if !require_ffmpeg_or_skip("phase5_2 MCP timed media test") {
        return;
    }
    let mut fixture = Fixture::setup();
    write_clip_fixture(&fixture, true);
    let (asset_id, version_id) = import_clip(&mut fixture);
    let media_job = wait_media_index(&mut fixture, &asset_id, &version_id);
    assert_eq!(
        media_job["result"]["media_index"]["status"],
        json!("done"),
        "{media_job}"
    );

    let ro = issue_session(
        &mut fixture.admin,
        "phase5-2-timed",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.runtime, &ro.token);
    client.initialize_and_notify();

    let inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "inspect",
            "asset_id": asset_id,
            "version_id": version_id,
            "include_units": true
        }),
    ));
    let inspect_text = tool_text(&inspect);
    assert_eq!(
        inspect["structuredContent"]["tracks"]
            .as_array()
            .expect("tracks")
            .len(),
        2
    );
    assert_eq!(
        inspect["structuredContent"]["timed_index"]["status"],
        json!("done")
    );
    assert!(inspect_text.contains("track_id=v0"), "{inspect_text}");
    assert!(inspect_text.contains("track_id=a0"), "{inspect_text}");
    assert!(inspect_text.contains("timed_index:"), "{inspect_text}");

    let units = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "units",
            "asset_id": asset_id,
            "version_id": version_id,
            "kind": "subtitle_cue"
        }),
    ));
    let cue_items = units["structuredContent"]["items"]
        .as_array()
        .expect("units");
    assert_eq!(cue_items.len(), 2, "{cue_items:?}");
    assert!(cue_items.iter().any(|unit| unit["start_ms"] == json!(500)));
    assert!(cue_items.iter().any(|unit| unit["start_ms"] == json!(2500)));
    assert!(tool_text(&units).contains("track_id=sub0"));

    let preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "preview",
            "asset_id": asset_id,
            "version_id": version_id,
            "time_ms": 700
        }),
    ));
    let preview_text = tool_text(&preview);
    assert!(
        preview_text.contains("timed: duration_ms="),
        "{preview_text}"
    );
    assert!(
        preview_text.contains("lantern in the mist"),
        "{preview_text}"
    );

    // Audition returns metadata and base64 data in structuredContent only.
    let audition = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "audition",
            "asset_id": asset_id,
            "version_id": version_id,
            "start_ms": 0,
            "end_ms": 1500
        }),
    ));
    let audition_text = tool_text(&audition);
    let audition_json = &audition["structuredContent"];
    assert_eq!(audition_json["track_id"], json!("a0"));
    assert_eq!(audition_json["format"], json!("wav"));
    assert_eq!(audition_json["mime"], json!("audio/wav"));
    assert_eq!(audition_json["start_ms"], json!(0));
    assert_eq!(audition_json["end_ms"], json!(1500));
    assert_eq!(audition_json["duration_ms"], json!(1500));
    assert!(audition_json["byte_length"].as_u64().unwrap() > 44);
    let data_base64 = audition_json["data_base64"]
        .as_str()
        .expect("inline audition data")
        .to_string();
    assert!(
        !audition_text.contains(&data_base64),
        "base64 leaked into text"
    );
    assert!(audition_text.contains("structuredContent.data_base64"));
    assert!(audition_text.contains("cache_key: "), "{audition_text}");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&data_base64)
        .expect("decode audition");
    assert_eq!(&decoded[..4], b"RIFF");
    assert_eq!(&decoded[8..12], b"WAVE");
    assert_eq!(
        decoded.len() as u64,
        audition_json["byte_length"].as_u64().unwrap()
    );
    assert_eq!(
        common::sha256_hex(&decoded),
        audition_json["sha256"].as_str().unwrap()
    );
    let cache_key = audition_json["cache_key"].as_str().unwrap().to_string();

    let metadata_only = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "audition",
            "asset_id": asset_id,
            "version_id": version_id,
            "start_ms": 0,
            "end_ms": 1500,
            "inline": false
        }),
    ));
    assert!(metadata_only["structuredContent"]["data_base64"].is_null());
    assert_eq!(
        metadata_only["structuredContent"]["cache_key"],
        json!(cache_key)
    );
    assert!(tool_text(&metadata_only).contains("inline=false"));

    // Timed preview: 12 targets over [3200, 3700) ms at 24 Hz.
    let timed_preview = tool_ok(&client.tools_call(
        "get_previews",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "kind": "filmstrip",
            "timed": {
                "start_ms": 3200,
                "end_ms": 3700,
                "sample_rate_hz": { "num": 24, "den": 1 },
                "playback_fps": { "num": 24, "den": 1 }
            }
        }),
    ));
    let preview_json = &timed_preview["structuredContent"]["preview"];
    assert_eq!(
        preview_json["processor"]["id"],
        json!("shiori-timed-preview")
    );
    assert_eq!(preview_json["timed"]["track_id"], json!("v0"));
    assert_eq!(preview_json["timed"]["plan"]["target_count"], json!(12));
    let preview_frames = preview_json["frames"].as_array().expect("frames");
    assert_eq!(preview_frames.len(), 12);
    assert_eq!(preview_frames[0]["frame_key"], json!("s00"));
    assert_eq!(preview_frames[0]["target_time_ms"], json!(3200.0));
    assert!(preview_frames[0]["source_pts_ticks"].is_i64());
    assert!(preview_frames[0]["source_frame_key"].is_string());
    let preview_text = tool_text(&timed_preview);
    assert!(preview_text.contains("track_id=v0"), "{preview_text}");
    assert!(preview_text.contains("target_time_ms="), "{preview_text}");
    assert!(preview_text.contains("source_pts_ticks="), "{preview_text}");
    assert!(preview_text.contains("source_frame_key="), "{preview_text}");
    assert!(
        timed_preview["content"]
            .as_array()
            .expect("content")
            .iter()
            .any(|block| block["type"] == json!("image") && block["mimeType"] == json!("image/png"))
    );
    assert!(
        timed_preview["content"]
            .as_array()
            .expect("content")
            .iter()
            .any(|block| block["type"] == json!("resource_link"))
    );

    let contact = tool_ok(&client.tools_call(
        "get_previews",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "kind": "contact_sheet",
            "columns": 4,
            "timed": {
                "start_ms": 3200,
                "end_ms": 3700,
                "sample_rate_hz": { "num": 24, "den": 1 }
            }
        }),
    ));
    assert_eq!(
        contact["structuredContent"]["preview"]["kind"],
        json!("contact_sheet")
    );
    assert_eq!(
        contact["structuredContent"]["preview"]["timed"]["columns"],
        json!(4)
    );
    assert_eq!(
        contact["structuredContent"]["preview"]["frames"]
            .as_array()
            .expect("frames")
            .len(),
        12
    );

    // Timed export submission and terminal job summary.
    let target = tempfile::tempdir().expect("export target");
    let export = tool_ok(&client.tools_call(
        "export_assets",
        json!({
            "target_dir": target.path().to_string_lossy(),
            "spec": {
                "mode": "timed_frames",
                "timed": {
                    "start_ms": 3200,
                    "end_ms": 3700,
                    "sample_rate_hz": { "num": 24, "den": 1 }
                }
            },
            "items": [{ "asset_id": asset_id, "version_id": version_id }]
        }),
    ));
    let export_json = &export["structuredContent"];
    assert_eq!(export_json["processor"]["id"], json!("shiori-export-timed"));
    assert_eq!(export_json["items"][0]["output_count"], json!(12));
    let export_text = tool_text(&export);
    assert!(
        export_text.contains("mode=timed_frames timed_frames=12"),
        "{export_text}"
    );
    let target_path = export_json["target_path"]
        .as_str()
        .expect("target path")
        .to_string();
    let job_id = export_json["job_id"].as_str().expect("job id").to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let export_job = loop {
        let response = tool_ok(&client.tools_call("get_job", json!({ "job_id": job_id })));
        let job = response["structuredContent"].clone();
        if matches!(
            job["status"].as_str(),
            Some("succeeded" | "partial" | "failed" | "cancelled")
        ) {
            let text = tool_text(&response);
            assert!(text.contains("result: export_assets"), "{text}");
            assert_eq!(job["result"]["export_assets"]["success_count"], json!(1));
            assert_eq!(
                job["result"]["export_assets"]["items"][0]["output_count"],
                json!(12)
            );
            break job;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "export job did not finish: {job}"
        );
        std::thread::sleep(std::time::Duration::from_millis(30));
    };
    assert_eq!(export_job["status"], json!("succeeded"));
    for index in 0..12 {
        let path = Path::new(&target_path)
            .join("items/0000/timed")
            .join(format!("frame-{index:04}.png"));
        assert!(
            path.is_file(),
            "missing timed export frame {}",
            path.display()
        );
    }
    assert!(Path::new(&target_path).join("manifest.json").is_file());

    // Timed similarity reference errors are mapped before provider lookup.
    let out_of_range = client.tools_call(
        "find_similar",
        json!({
            "reference": { "asset_id": asset_id, "version_id": version_id, "time_ms": 999_999 }
        }),
    );
    let error = assert_error(&out_of_range, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("reference.time_ms"));
    assert_eq!(error["details"]["reason"], json!("out_of_range"));
    let audio_track = client.tools_call(
        "find_similar",
        json!({
            "reference": { "asset_id": asset_id, "version_id": version_id, "track_id": "a0" }
        }),
    );
    let error = assert_error(&audio_track, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("reference.track_id"));
    assert_eq!(error["details"]["reason"], json!("track_not_video"));
    let missing_track = client.tools_call(
        "find_similar",
        json!({
            "reference": { "asset_id": asset_id, "version_id": version_id, "track_id": "v9" }
        }),
    );
    let error = assert_error(&missing_track, ErrorCode::NotFound);
    assert_eq!(error["details"]["reason"], json!("track_not_found"));

    let _ = client.close_and_wait();
    fixture.stop();
}
