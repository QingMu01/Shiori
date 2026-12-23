//! Phase 5.3 CLI tests: model formats/inspect/units/preview/search facets,
//! renderer-disabled fallback and source-package export roundtrip.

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
    run_shiori_env(runtime, args, &[])
}

fn run_shiori_env(runtime: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
    for (key, value) in envs {
        command.env(key, value);
    }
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

fn run_json_env(runtime: &Path, args: &[&str], envs: &[(&str, &str)]) -> Value {
    parse_json(&run_shiori_env(runtime, args, envs))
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

fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write sample");
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

fn make_png(width: u32, height: u32) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width * height * 4 + height) as usize);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            let level = 90 + ((x * 7 + y * 11) % 150) as u8;
            raw.push(level);
            raw.push(level.saturating_add(30));
            raw.push(level.saturating_sub(20));
            raw.push(255);
        }
    }
    let len = u16::try_from(raw.len()).expect("stored block fits");
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(png_chunk(b"IHDR", &ihdr));
    out.extend(png_chunk(b"IDAT", &zlib));
    out.extend(png_chunk(b"IEND", &[]));
    out
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn gltf_json_fixture(texture_path: &str) -> String {
    let mut positions = Vec::new();
    for point in [
        [-1.0f32, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
    ] {
        for value in point {
            positions.extend_from_slice(&value.to_le_bytes());
        }
    }
    let mut indices = Vec::new();
    for index in [0u16, 1, 2, 0, 2, 3] {
        indices.extend_from_slice(&index.to_le_bytes());
    }
    let mut buffer = positions.clone();
    let indices_offset = buffer.len();
    buffer.extend_from_slice(&indices);
    let ibm = [
        1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let mut ibm_bytes = Vec::new();
    for value in ibm {
        ibm_bytes.extend_from_slice(&value.to_le_bytes());
    }
    let ibm_offset = buffer.len();
    buffer.extend_from_slice(&ibm_bytes);
    let mut time_bytes = Vec::new();
    for value in [0.0f32, 1.0] {
        time_bytes.extend_from_slice(&value.to_le_bytes());
    }
    let time_offset = buffer.len();
    buffer.extend_from_slice(&time_bytes);
    let mut trans_bytes = Vec::new();
    for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0] {
        trans_bytes.extend_from_slice(&value.to_le_bytes());
    }
    let trans_offset = buffer.len();
    buffer.extend_from_slice(&trans_bytes);
    let buffer_uri = format!(
        "data:application/octet-stream;base64,{}",
        base64_encode(&buffer)
    );
    serde_json::to_string_pretty(&json!({
        "asset": {"version": "2.0", "generator": "shiori-cli-test"},
        "scene": 0,
        "scenes": [{"name": "hero_scene", "nodes": [0, 1]}],
        "nodes": [
            {"name": "hero", "mesh": 0, "skin": 0},
            {"name": "hero_copy", "mesh": 0, "translation": [2.0, 0.0, 0.0]}
        ],
        "meshes": [{
            "name": "hero_quad",
            "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0, "mode": 4}]
        }],
        "materials": [{
            "name": "hero_mat",
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.9, 0.5, 0.2, 1.0],
                "baseColorTexture": {"index": 0}
            }
        }],
        "textures": [{"name": "hero_texture", "source": 0}],
        "images": [{"name": "hero_tex", "uri": texture_path}],
        "buffers": [{"uri": buffer_uri, "byteLength": buffer.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": positions.len()},
            {"buffer": 0, "byteOffset": indices_offset, "byteLength": indices.len()},
            {"buffer": 0, "byteOffset": ibm_offset, "byteLength": ibm_bytes.len()},
            {"buffer": 0, "byteOffset": time_offset, "byteLength": time_bytes.len()},
            {"buffer": 0, "byteOffset": trans_offset, "byteLength": trans_bytes.len()}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"},
            {"bufferView": 2, "componentType": 5126, "count": 1, "type": "MAT4"},
            {"bufferView": 3, "componentType": 5126, "count": 2, "type": "SCALAR"},
            {"bufferView": 4, "componentType": 5126, "count": 2, "type": "VEC3"}
        ],
        "skins": [{"name": "hero_rig", "joints": [0], "inverseBindMatrices": 2}],
        "animations": [{
            "name": "idle",
            "channels": [{"sampler": 0, "target": {"node": 0, "path": "translation"}}],
            "samplers": [{"input": 3, "output": 4, "interpolation": "LINEAR"}]
        }]
    }))
    .expect("gltf json")
}

const SPINE_FIXTURE: &str = r#"{
  "skeleton": {"hash": "spinehash123", "spine": "4.2.00"},
  "bones": [
    {"name": "root"},
    {"name": "hip", "parent": "root", "x": 0, "y": 0}
  ],
  "slots": [
    {"name": "body", "bone": "hip", "attachment": "body"},
    {"name": "cape", "bone": "hip", "attachment": "cape"}
  ],
  "skins": [
    {
      "name": "default",
      "attachments": {
        "body": {"body": {"type": "region", "path": "body", "x": 0, "y": 0}},
        "cape": {"cape": {"type": "region", "path": "cape"}}
      }
    },
    {
      "name": "alt",
      "attachments": {
        "body": {"body": {"type": "region", "path": "body_alt"}}
      }
    }
  ],
  "animations": {
    "idle": {"bones": {"hip": {"rotate": [{"time": 0, "angle": 0}]}}},
    "walk": {
      "bones": {"hip": {"translate": [{"time": 0, "x": 0, "y": 0}]}},
      "slots": {"body": {"attachment": [{"time": 0, "name": "body"}]}}
    }
  }
}"#;

const SPINE_ATLAS_FIXTURE: &str = "page1.png
size: 64, 32
format: RGBA8888
filter: Nearest, Nearest
repeat: none
body
  rotate: false
  xy: 0, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0
cape
  rotate: false
  xy: 32, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0

page2.png
size: 64, 32
format: RGBA8888
filter: Nearest, Nearest
repeat: none
cape
  rotate: false
  xy: 0, 0
  size: 16, 16
  orig: 16, 16
  offset: 0, 0
body_alt
  rotate: false
  xy: 16, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0
";

const OBJ_FIXTURE: &str = "mtllib crate.mtl
o crate
v -1 -1 0
v 1 -1 0
v 1 1 0
v -1 1 0
vt 0 0
vt 1 0
vt 1 1
vt 0 1
usemtl wood
f 1/1 2/2 3/3 4/4
";

const MTL_FIXTURE: &str = "newmtl wood
Kd 0.6 0.4 0.2
map_Kd crate_tex.png
";

fn write_model_samples(samples: &Path) {
    write_file(
        samples,
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png").as_bytes(),
    );
    write_file(samples, "models/hero_tex.png", &make_png(16, 16));
    write_file(samples, "spine/hero.json", SPINE_FIXTURE.as_bytes());
    write_file(samples, "spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    write_file(samples, "spine/page1.png", &make_png(64, 32));
    write_file(samples, "spine/page2.png", &make_png(64, 32));
    write_file(samples, "models/crate.obj", OBJ_FIXTURE.as_bytes());
    write_file(samples, "models/crate.mtl", MTL_FIXTURE.as_bytes());
    write_file(samples, "models/crate_tex.png", &make_png(16, 16));
    write_file(
        samples,
        "models/plain.obj",
        b"o plain\nv -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3\n",
    );
}

fn write_model_manifest(path: &Path) {
    fs::write(
        path,
        serde_json::to_vec(&json!({
            "items": [
                {
                    "source": "models/hero.gltf",
                    "files": [{ "role": "texture", "source": "models/hero_tex.png", "name": "hero_tex.png" }],
                    "metadata": { "title": "Hero glTF" }
                },
                {
                    "source": "spine/hero.json",
                    "files": [
                        { "role": "atlas_metadata", "source": "spine/hero.atlas", "name": "hero.atlas" },
                        { "role": "texture", "source": "spine/page1.png", "name": "page1.png" },
                        { "role": "texture", "source": "spine/page2.png", "name": "page2.png" }
                    ],
                    "metadata": { "title": "Hero Spine" }
                },
                {
                    "source": "models/crate.obj",
                    "files": [
                        { "role": "material", "source": "models/crate.mtl", "name": "crate.mtl" },
                        { "role": "texture", "source": "models/crate_tex.png", "name": "crate_tex.png" }
                    ],
                    "metadata": { "title": "Crate OBJ" }
                }
            ]
        }))
        .expect("manifest json"),
    )
    .expect("write manifest");
}

fn import_models(
    runtime: &Path,
    tmp: &Path,
    library: &Path,
    envs: &[(&str, &str)],
) -> (String, Vec<Value>) {
    let samples = tmp.join("samples");
    let manifest_path = tmp.join("manifest.json");
    write_model_samples(&samples);
    write_model_manifest(&manifest_path);
    let started = run_json_env(
        runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
        envs,
    );
    assert_eq!(started["started"], json!(true), "{started}");
    let root = run_json(
        runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let plan = run_json(
        runtime,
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
    assert_eq!(plan["success_count"], json!(3), "plan: {plan}");
    assert_eq!(plan["failure_count"], json!(0), "plan: {plan}");
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = run_json(
        runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(commit["status"], json!("succeeded"), "commit: {commit}");
    let items = commit["result"]["import_commit"]["items"]
        .as_array()
        .expect("items")
        .clone();
    (root_id, items)
}

fn wait_search_hit(runtime: &Path, query: &str, asset_id: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let result = run_json(runtime, &["search", query, "--json"]);
        if result["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["asset_id"] == json!(asset_id))
        {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "search index did not index {query} for {asset_id}: {result}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "png signature");
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    (width, height)
}

#[test]
fn cli_model_formats_inspect_units_preview_search_and_export_roundtrip() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let (_root_id, items) = import_models(&runtime, tmp.path(), &library, &[]);
    let gltf = items[0]["asset_id"].as_str().unwrap().to_string();
    let gltf_version = items[0]["version_id"].as_str().unwrap().to_string();
    let spine = items[1]["asset_id"].as_str().unwrap().to_string();
    let spine_version = items[1]["version_id"].as_str().unwrap().to_string();
    let obj = items[2]["asset_id"].as_str().unwrap().to_string();
    wait_search_hit(&runtime, "walk", &spine);
    wait_search_hit(&runtime, "hero_mat", &gltf);
    wait_search_hit(&runtime, "wood", &obj);

    // Formats list model formats and renderer availability.
    let formats = run_json(&runtime, &["content", "formats", "--json"]);
    let model_class = formats["asset_classes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|class| class["class_id"] == json!("model"))
        .expect("model class");
    assert_eq!(model_class["supported"], json!(true));
    let gltf_format = formats["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|format| format["format_id"] == json!("gltf_json"))
        .expect("gltf format");
    let raster = gltf_format["renderers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|renderer| renderer["id"] == json!("shiori-model-raster"))
        .expect("raster renderer");
    assert_eq!(raster["available"], json!(true));
    let formats_text = run_text(&runtime, &["content", "formats"]);
    assert!(
        formats_text.contains("format_id=gltf_json")
            && formats_text.contains("renderers=[shiori-model-raster@1 subtype=3d available=true"),
        "{formats_text}"
    );

    // Inspect and units expose the model summary and locatable model units.
    let inspect = run_json(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &gltf,
            "--include-units",
            "--json",
        ],
    );
    assert_eq!(inspect["capability"]["asset_class"], json!("model"));
    assert_eq!(
        inspect["capability"]["preview_via"],
        json!("previews.model")
    );
    let model = &inspect["model"];
    assert_eq!(model["family"], json!("3d"));
    assert_eq!(model["format_id"], json!("gltf_json"));
    assert_eq!(model["readable"], json!(true));
    assert_eq!(model["renderable"], json!(true));
    assert_eq!(model["render_state"]["state"], json!("ready"));
    assert_eq!(model["actions"], json!(["idle"]));
    assert_eq!(model["skins"], json!(["hero_rig"]));
    assert_eq!(model["materials"], json!(["hero_mat"]));
    assert_eq!(model["textures"].as_array().unwrap().len(), 1);
    assert!(!model["dependencies"].as_array().unwrap().is_empty());
    assert_eq!(
        inspect["units_summary"]["kinds"]["model_material"],
        json!(1)
    );
    let inspect_text = run_text(&runtime, &["content", "inspect", "--asset-id", &gltf]);
    assert!(inspect_text.contains("Model:"), "{inspect_text}");
    assert!(
        inspect_text
            .contains("render_state: available=true state=ready renderer=shiori-model-raster@1"),
        "{inspect_text}"
    );
    assert!(inspect_text.contains("actions: idle"), "{inspect_text}");
    assert!(inspect_text.contains("skins: hero_rig"), "{inspect_text}");
    assert!(
        inspect_text.contains("materials: hero_mat"),
        "{inspect_text}"
    );
    assert!(inspect_text.contains("textures: 1"), "{inspect_text}");
    assert!(inspect_text.contains("dependency:"), "{inspect_text}");

    let units = run_json(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &gltf,
            "--kind",
            "model_node",
            "--json",
        ],
    );
    let unit_items = units["items"].as_array().unwrap();
    assert_eq!(unit_items.len(), 2, "{units}");
    assert_eq!(unit_items[0]["kind"], json!("model_node"));
    assert_eq!(unit_items[0]["locator"]["path"], json!("/nodes/0"));
    let units_text = run_text(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &gltf,
            "--kind",
            "model_node",
        ],
    );
    assert!(units_text.contains("kind=model_node"), "{units_text}");

    // content preview kind=model with JSON selector and flat selector flags.
    let preview = run_json(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &gltf,
            "--kind",
            "model",
            "--selector",
            "{\"views\":[\"front\"],\"width\":64,\"height\":64}",
            "--json",
        ],
    );
    assert_eq!(preview["kind"], json!("model"));
    let model_preview = &preview["model"];
    assert_eq!(model_preview["family"], json!("3d"));
    assert_eq!(model_preview["render_state"]["state"], json!("ready"));
    let previews = model_preview["previews"].as_array().unwrap();
    assert_eq!(previews.len(), 1, "{previews:?}");
    assert_eq!(previews[0]["renderer"]["id"], json!("shiori-model-raster"));
    assert_eq!(previews[0]["selector"]["views"], json!(["front"]));
    assert!(
        preview
            .get("blocks")
            .and_then(Value::as_array)
            .is_none_or(|blocks| blocks.is_empty()),
        "{preview}"
    );
    let preview_text = run_text(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &gltf,
            "--kind",
            "model",
            "--view",
            "front",
            "--width",
            "64",
            "--height",
            "64",
        ],
    );
    assert!(preview_text.contains("Model:"), "{preview_text}");
    assert!(preview_text.contains("previews: 1"), "{preview_text}");
    assert!(
        preview_text.contains("renderer=shiori-model-raster@1"),
        "{preview_text}"
    );

    // preview model writes PNG output and returns the manifest; aliases map to Core selector.
    let model_out = tmp.path().join("gltf-model.png");
    let preview_model = run_json(
        &runtime,
        &[
            "preview",
            "model",
            "--asset-id",
            &gltf,
            "--version-id",
            &gltf_version,
            "--view",
            "front",
            "--background",
            "dark",
            "--width",
            "64",
            "--height",
            "64",
            "--output",
            model_out.to_str().unwrap(),
            "--json",
        ],
    );
    let manifest = &preview_model["preview"];
    assert_eq!(manifest["processor"]["id"], json!("shiori-model-raster"));
    assert_eq!(manifest["model"]["family"], json!("3d"));
    assert_eq!(manifest["model"]["selector"]["views"], json!(["front"]));
    assert_eq!(manifest["model"]["selector"]["background"], json!("dark"));
    assert_eq!(manifest["frames"][0]["frame_key"], json!("front"));
    assert!(preview_model.get("inline").is_none() || preview_model["inline"].is_null());
    let png = fs::read(&model_out).expect("model preview png");
    assert_eq!(
        png_dimensions(&png),
        (
            manifest["width"].as_u64().unwrap() as u32,
            manifest["height"].as_u64().unwrap() as u32
        )
    );
    let preview_model_text = run_text(
        &runtime,
        &[
            "preview",
            "model",
            "--asset-id",
            &spine,
            "--skin",
            "alt",
            "--animation",
            "walk",
            "--time-ms",
            "250",
            "--width",
            "64",
            "--height",
            "64",
        ],
    );
    assert!(
        preview_model_text.contains("Model: family=spine renderer=shiori-spine-collage@1"),
        "{preview_model_text}"
    );
    assert!(
        preview_model_text.contains("skin: alt"),
        "{preview_model_text}"
    );
    assert!(
        preview_model_text.contains("animation: walk"),
        "{preview_model_text}"
    );
    assert!(
        preview_model_text.contains("sample_ms: 250"),
        "{preview_model_text}"
    );

    // Search model content locations and facet filters.
    let walk_search = run_json(&runtime, &["search", "walk", "--json"]);
    let walk_items = walk_search["items"].as_array().unwrap();
    assert_eq!(walk_items.len(), 1);
    assert_eq!(walk_items[0]["asset_id"], json!(spine));
    assert!(
        walk_items[0]["content_locations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|location| location["kind"] == json!("spine_animation"))
    );
    let walk_text = run_text(&runtime, &["search", "walk"]);
    assert!(walk_text.contains("asset_class: model"), "{walk_text}");
    assert!(walk_text.contains("kind=spine_animation"), "{walk_text}");

    let search_with = |filters: Value| {
        run_json(
            &runtime,
            &["search", "--filters", &filters.to_string(), "--json"],
        )
    };
    let expect_one = |result: &Value, expected: &str| {
        let items = result["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{result}");
        assert_eq!(items[0]["asset_id"], json!(expected));
    };
    expect_one(&search_with(json!({ "model_family": "spine" })), &spine);
    expect_one(
        &search_with(json!({ "model_family": "3d", "model_skin": "hero_rig" })),
        &gltf,
    );
    expect_one(&search_with(json!({ "model_action": "walk" })), &spine);
    expect_one(&search_with(json!({ "model_skin": "alt" })), &spine);
    expect_one(&search_with(json!({ "model_material": "hero_mat" })), &gltf);
    expect_one(&search_with(json!({ "model_material": "wood" })), &obj);
    let filtered_text = run_text(
        &runtime,
        &["search", "--filters", "{\"model_action\":\"walk\"}"],
    );
    assert!(
        filtered_text.contains("\"model_action\":\"walk\""),
        "{filtered_text}"
    );

    // Export the Spine source package, inspect the manifest, then re-import the
    // exported source tree and verify hashes and deterministic model preview bytes.
    let original_preview = tmp.path().join("original-spine.png");
    let original = run_json(
        &runtime,
        &[
            "preview",
            "model",
            "--asset-id",
            &spine,
            "--version-id",
            &spine_version,
            "--skin",
            "alt",
            "--width",
            "64",
            "--height",
            "64",
            "--output",
            original_preview.to_str().unwrap(),
            "--json",
        ],
    );
    let original_preview_id = original["preview"]["preview_id"]
        .as_str()
        .unwrap()
        .to_string();
    let original_bytes = fs::read(&original_preview).unwrap();

    let export_target = tempfile::tempdir().expect("export target");
    let export_items = json!([{ "asset_id": spine, "version_id": spine_version }]).to_string();
    let export_job = run_json(
        &runtime,
        &[
            "export",
            "create",
            "--items",
            &export_items,
            "--target-dir",
            export_target.path().to_str().unwrap(),
            "--spec",
            "{\"mode\":\"source_files\"}",
            "--wait",
            "--json",
        ],
    );
    assert_eq!(export_job["status"], json!("succeeded"), "{export_job}");
    let export_result = &export_job["result"]["export_assets"];
    assert_eq!(export_result["success_count"], json!(1));
    assert_eq!(export_result["items"][0]["output_count"], json!(4));
    let delivery_id = export_result["delivery_id"].as_str().unwrap().to_string();
    let target_path = PathBuf::from(export_result["target_path"].as_str().unwrap());
    let delivery = run_json(
        &runtime,
        &[
            "export",
            "get",
            "--delivery-id",
            &delivery_id,
            "--include-manifest",
            "--json",
        ],
    );
    let manifest_json: Value =
        serde_json::from_str(delivery["manifest_json"].as_str().unwrap()).expect("manifest");
    assert_eq!(
        manifest_json["items"][0]["processor"]["id"],
        json!("shiori-export-package")
    );
    assert_eq!(
        manifest_json["items"][0]["source_format"]["format_id"],
        json!("spine_skeleton")
    );
    let exported_sources = manifest_json["items"][0]["source_files"]
        .as_array()
        .unwrap();
    assert_eq!(exported_sources.len(), 4);
    let original_asset = run_json(&runtime, &["asset", "get", "--asset-id", &spine, "--json"]);
    let original_refs = original_asset["items"][0]["asset"]["version"]["file_refs"]
        .as_array()
        .unwrap();
    for (index, file_ref) in exported_sources.iter().enumerate() {
        assert_eq!(file_ref["blob_sha256"], original_refs[index]["blob_sha256"]);
        assert_eq!(file_ref["role"], original_refs[index]["role"]);
        assert_eq!(
            file_ref["relative_path"],
            original_refs[index]["relative_path"]
        );
    }
    let exported_root = target_path.join("items/0000/source");
    for file in [
        "spine/hero.json",
        "spine/hero.atlas",
        "spine/page1.png",
        "spine/page2.png",
    ] {
        assert!(
            exported_root.join(file).is_file(),
            "missing exported source {file}"
        );
    }
    let exported_json = fs::read(exported_root.join("spine/hero.json")).unwrap();
    assert_eq!(exported_json, SPINE_FIXTURE.as_bytes());

    // Re-import the exported package from a new import root.
    let root = run_json(
        &runtime,
        &[
            "import-root",
            "add",
            exported_root.to_str().unwrap(),
            "--json",
        ],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let reimport_manifest = tmp.path().join("reimport-manifest.json");
    fs::write(
        &reimport_manifest,
        serde_json::to_vec(&json!({
            "items": [{
                "source": "spine/hero.json",
                "files": [
                    { "role": "atlas_metadata", "source": "spine/hero.atlas", "name": "hero.atlas" },
                    { "role": "texture", "source": "spine/page1.png", "name": "page1.png" },
                    { "role": "texture", "source": "spine/page2.png", "name": "page2.png" }
                ],
                "metadata": { "title": "Reimported Spine" }
            }]
        }))
        .expect("reimport manifest json"),
    )
    .unwrap();
    let plan = run_json(
        &runtime,
        &[
            "import",
            "plan",
            "--root-id",
            &root_id,
            "--manifest",
            reimport_manifest.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(plan["success_count"], json!(1), "{plan}");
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
    assert_eq!(commit["status"], json!("succeeded"), "{commit}");
    let reimported = &commit["result"]["import_commit"]["items"][0];
    let reimported_id = reimported["asset_id"].as_str().unwrap().to_string();
    let reimported_version = reimported["version_id"].as_str().unwrap().to_string();
    let reimported_asset = run_json(
        &runtime,
        &["asset", "get", "--asset-id", &reimported_id, "--json"],
    );
    let reimported_refs = reimported_asset["items"][0]["asset"]["version"]["file_refs"]
        .as_array()
        .unwrap();
    assert_eq!(reimported_refs.len(), original_refs.len());
    for (index, file_ref) in original_refs.iter().enumerate() {
        assert_eq!(
            reimported_refs[index]["blob_sha256"],
            file_ref["blob_sha256"]
        );
        assert_eq!(reimported_refs[index]["role"], file_ref["role"]);
    }
    let spine_inspect = run_json(
        &runtime,
        &["content", "inspect", "--asset-id", &spine, "--json"],
    );
    let reimport_inspect = run_json(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &reimported_id,
            "--version-id",
            &reimported_version,
            "--json",
        ],
    );
    assert_eq!(
        reimport_inspect["profile"]["statistics"],
        spine_inspect["profile"]["statistics"]
    );
    assert_eq!(
        reimport_inspect["model"]["skins"],
        json!(["default", "alt"])
    );
    let reimport_preview = tmp.path().join("reimport-spine.png");
    let reimported_manifest = run_json(
        &runtime,
        &[
            "preview",
            "model",
            "--asset-id",
            &reimported_id,
            "--version-id",
            &reimported_version,
            "--skin",
            "alt",
            "--width",
            "64",
            "--height",
            "64",
            "--output",
            reimport_preview.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(
        reimported_manifest["preview"]["model"]["selector"],
        original["preview"]["model"]["selector"]
    );
    assert_eq!(
        reimported_manifest["preview"]["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| frame["pixel_sha256"].clone())
            .collect::<Vec<_>>(),
        original["preview"]["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| frame["pixel_sha256"].clone())
            .collect::<Vec<_>>()
    );
    let reimport_bytes = fs::read(&reimport_preview).unwrap();
    assert_eq!(reimport_bytes, original_bytes);
    assert_ne!(
        reimported_manifest["preview"]["preview_id"],
        json!(original_preview_id)
    );

    stop_core(&runtime);
}

#[test]
fn cli_model_renderer_disabled_fallback_and_capability_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let envs = [("SHIORI_DISABLE_MODEL_RENDERER", "1")];
    let (root_id, items) = import_models(&runtime, tmp.path(), &library, &envs);
    let gltf = items[0]["asset_id"].as_str().unwrap().to_string();
    let plain_path = tmp.path().join("samples/models/plain.obj");
    let manifest_path = tmp.path().join("plain-manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [{ "source": "models/plain.obj", "metadata": { "title": "Plain OBJ" } }]
        }))
        .unwrap(),
    )
    .unwrap();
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
    assert_eq!(plan["success_count"], json!(1), "{plan}");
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
    assert_eq!(commit["status"], json!("succeeded"), "{commit}");
    let plain = commit["result"]["import_commit"]["items"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(plain_path.is_file());

    let formats = run_json(&runtime, &["content", "formats", "--json"]);
    let gltf_format = formats["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|format| format["format_id"] == json!("gltf_json"))
        .expect("gltf format");
    let raster = gltf_format["renderers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|renderer| renderer["id"] == json!("shiori-model-raster"))
        .expect("raster renderer");
    assert_eq!(raster["available"], json!(false));
    assert_eq!(raster["fallback"], json!("shiori-texture-thumb"));
    let formats_text = run_text(&runtime, &["content", "formats"]);
    assert!(
        formats_text.contains(
            "shiori-model-raster@1 subtype=3d available=false fallback=shiori-texture-thumb"
        ),
        "{formats_text}"
    );

    let inspect = run_json(
        &runtime,
        &["content", "inspect", "--asset-id", &gltf, "--json"],
    );
    assert_eq!(inspect["capability"]["preview_state"], json!("partial"));
    assert_eq!(inspect["model"]["readable"], json!(true));
    assert_eq!(inspect["model"]["renderable"], json!(false));
    assert_eq!(inspect["model"]["render_state"]["state"], json!("partial"));
    assert_eq!(
        inspect["model"]["render_state"]["reason"],
        json!("renderer_disabled")
    );
    assert_eq!(
        inspect["model"]["render_state"]["fallback"],
        json!("shiori-texture-thumb")
    );
    let inspect_text = run_text(&runtime, &["content", "inspect", "--asset-id", &gltf]);
    assert!(
        inspect_text.contains("preview_state=partial"),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains(
            "render_state: available=false state=partial renderer=shiori-model-raster@1 reason=renderer_disabled fallback=shiori-texture-thumb"
        ),
        "{inspect_text}"
    );

    let fallback_path = tmp.path().join("fallback.png");
    let fallback = run_json(
        &runtime,
        &[
            "preview",
            "model",
            "--asset-id",
            &gltf,
            "--width",
            "64",
            "--height",
            "64",
            "--output",
            fallback_path.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(
        fallback["preview"]["processor"]["id"],
        json!("shiori-texture-thumb")
    );
    assert_eq!(
        fallback["preview"]["model"]["fallback"],
        json!("texture_thumb")
    );
    assert_eq!(
        fallback["preview"]["model"]["primary_renderer"]["id"],
        json!("shiori-model-raster")
    );
    let fallback_png = fs::read(&fallback_path).unwrap();
    assert_eq!(
        png_dimensions(&fallback_png),
        (
            fallback["preview"]["width"].as_u64().unwrap() as u32,
            fallback["preview"]["height"].as_u64().unwrap() as u32
        )
    );
    let fallback_text = run_text(
        &runtime,
        &[
            "preview",
            "model",
            "--asset-id",
            &gltf,
            "--width",
            "64",
            "--height",
            "64",
        ],
    );
    assert!(
        fallback_text.contains(
            "Model: family=3d renderer=shiori-texture-thumb@1 primary_renderer=shiori-model-raster@1 fallback=texture_thumb"
        ),
        "{fallback_text}"
    );
    assert!(
        fallback_text.contains("model_renderer_fallback"),
        "{fallback_text}"
    );

    let content_preview = run_json(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &gltf,
            "--kind",
            "model",
            "--json",
        ],
    );
    let preview_model = &content_preview["model"];
    assert_eq!(preview_model["readable"], json!(true));
    assert_eq!(preview_model["renderable"], json!(false));
    assert_eq!(preview_model["render_state"]["state"], json!("partial"));
    assert_eq!(preview_model["previews"].as_array().unwrap().len(), 1);
    assert_eq!(
        preview_model["previews"][0]["fallback"],
        json!("texture_thumb")
    );
    let content_preview_text = run_text(
        &runtime,
        &["content", "preview", "--asset-id", &gltf, "--kind", "model"],
    );
    assert!(
        content_preview_text.contains("previews: 1"),
        "{content_preview_text}"
    );

    // Textured disabled models fall back; untextured models report a capability error.
    let plain_inspect = run_json(
        &runtime,
        &["content", "inspect", "--asset-id", &plain, "--json"],
    );
    assert_eq!(plain_inspect["model"]["readable"], json!(true));
    assert_eq!(plain_inspect["model"]["renderable"], json!(false));
    assert_eq!(
        plain_inspect["model"]["render_state"]["state"],
        json!("unsupported")
    );
    assert_eq!(
        plain_inspect["capability"]["preview_state"],
        json!("unsupported")
    );
    let plain_preview = run_shiori(
        &runtime,
        &["preview", "model", "--asset-id", &plain, "--json"],
    );
    assert_eq!(plain_preview.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&plain_preview.stderr);
    assert!(stderr.contains("unsupported_type"), "stderr: {stderr}");
    assert!(stderr.contains("renderer_unavailable"), "stderr: {stderr}");
    let plain_content = run_json(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &plain,
            "--kind",
            "model",
            "--json",
        ],
    );
    assert_eq!(plain_content["model"]["readable"], json!(true));
    assert_eq!(plain_content["model"]["renderable"], json!(false));
    assert_eq!(
        plain_content["model"]["render_state"]["state"],
        json!("unsupported")
    );
    assert!(
        plain_content["model"]
            .get("previews")
            .and_then(Value::as_array)
            .is_none_or(|previews| previews.is_empty())
    );

    stop_core(&runtime);
}
