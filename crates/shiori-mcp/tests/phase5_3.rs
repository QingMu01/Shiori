//! Phase 5.3 MCP tests: model inspect/preview/search/facets, model preview
//! selectors and renderer-disabled fallback.

mod common;

use std::fs;
use std::path::Path;

use base64::Engine as _;
use common::{Fixture, McpClient, commit_manifest, issue_session, sha256_hex};
use serde_json::{Value, json};
use shiori_api::{
    AccessCollectionScope, AccessEffect, AccessFieldScope, AccessResourceScope,
    AccessRuleSetParams, CapabilityTier, ErrorCode, FileRole, FileSpec, ImportManifest,
    ImportManifestItem, PrincipalKind, SearchParams,
};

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

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width * height * 4) as usize);
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(rgba).expect("png data");
    }
    output
}

fn texture_png(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let index = ((y * width + x) * 4) as usize;
            let level = 90 + ((x * 7 + y * 11) % 150) as u8;
            rgba[index] = level;
            rgba[index + 1] = level.saturating_add(30);
            rgba[index + 2] = level.saturating_sub(20);
            rgba[index + 3] = 255;
        }
    }
    encode_png(width, height, &rgba)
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
        base64::engine::general_purpose::STANDARD.encode(&buffer)
    );
    serde_json::to_string_pretty(&json!({
        "asset": {"version": "2.0", "generator": "shiori-mcp-test"},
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

fn spine_fixture_json() -> String {
    serde_json::to_string_pretty(&json!({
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
    }))
    .expect("spine json")
}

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

fn live2d_fixture_json() -> String {
    serde_json::to_string_pretty(&json!({
        "Version": 4,
        "Name": "CubismSample",
        "FileReferences": {
            "Moc": "model.moc3",
            "Textures": ["textures/tex0.png", "textures/tex1.png"],
            "Expressions": [
                {"Name": "happy", "File": "expressions/happy.exp3.json"},
                {"Name": "sad", "File": "expressions/sad.exp3.json"}
            ],
            "Motions": {
                "Idle": [{"File": "motions/idle.motion3.json", "Name": "idle"}],
                "Tap": [{"File": "motions/tap.motion3.json", "Name": "tap"}]
            },
            "Physics": "model.physics3.json",
            "Pose": "model.pose3.json",
            "DisplayInfo": "model.cdi3.json"
        }
    }))
    .expect("live2d json")
}

fn moc3_bytes(version: u8, body: &[u8]) -> Vec<u8> {
    let declared = 44 + body.len();
    let digest = sha256_hex(body);
    let digest_bytes: Vec<u8> = (0..32)
        .map(|index| u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).unwrap())
        .collect();
    let mut out = Vec::with_capacity(declared);
    out.extend_from_slice(b"MOC3");
    out.push(version);
    out.push(0);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(declared as u32).to_le_bytes());
    out.extend_from_slice(&digest_bytes);
    out.extend_from_slice(body);
    out
}

fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write file");
}

fn model_item(source: &str, files: Vec<(FileRole, &str, &str)>) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: Some(
            files
                .into_iter()
                .map(|(role, source, name)| FileSpec {
                    role,
                    source: source.to_string(),
                    name: Some(name.to_string()),
                })
                .collect(),
        ),
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

struct ImportedModels {
    gltf_id: String,
    spine_id: String,
    live_id: String,
}

fn write_model_fixtures(fixture: &Fixture) {
    let root = &fixture.samples.root;
    write_file(
        root,
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png").as_bytes(),
    );
    write_file(root, "models/hero_tex.png", &texture_png(16, 16));
    write_file(root, "spine/hero.json", spine_fixture_json().as_bytes());
    write_file(root, "spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    write_file(root, "spine/page1.png", &texture_png(64, 32));
    write_file(root, "spine/page2.png", &texture_png(64, 32));
    write_file(
        root,
        "live2d/model.model3.json",
        live2d_fixture_json().as_bytes(),
    );
    write_file(
        root,
        "live2d/model.moc3",
        &moc3_bytes(4, b"fake live2d body"),
    );
    write_file(root, "live2d/textures/tex0.png", &texture_png(16, 16));
    write_file(root, "live2d/textures/tex1.png", &texture_png(16, 16));
    write_file(root, "live2d/expressions/happy.exp3.json", b"{}");
    write_file(root, "live2d/expressions/sad.exp3.json", b"{}");
    write_file(root, "live2d/motions/idle.motion3.json", b"{}");
    write_file(root, "live2d/motions/tap.motion3.json", b"{}");
    write_file(root, "live2d/model.physics3.json", b"{}");
    write_file(root, "live2d/model.pose3.json", b"{}");
    write_file(root, "live2d/model.cdi3.json", b"{}");
}

fn import_models(fixture: &mut Fixture) -> ImportedModels {
    write_model_fixtures(fixture);
    let root_id = fixture.root_id.clone();
    let (_, items) = commit_manifest(
        &mut fixture.admin,
        &root_id,
        ImportManifest {
            items: vec![
                model_item(
                    "models/hero.gltf",
                    vec![(FileRole::Texture, "models/hero_tex.png", "hero_tex.png")],
                ),
                model_item(
                    "spine/hero.json",
                    vec![
                        (FileRole::AtlasMetadata, "spine/hero.atlas", "hero.atlas"),
                        (FileRole::Texture, "spine/page1.png", "page1.png"),
                        (FileRole::Texture, "spine/page2.png", "page2.png"),
                    ],
                ),
                model_item(
                    "live2d/model.model3.json",
                    vec![
                        (FileRole::Model, "live2d/model.moc3", "model.moc3"),
                        (FileRole::Texture, "live2d/textures/tex0.png", "tex0.png"),
                        (FileRole::Texture, "live2d/textures/tex1.png", "tex1.png"),
                        (
                            FileRole::Expression,
                            "live2d/expressions/happy.exp3.json",
                            "happy.exp3.json",
                        ),
                        (
                            FileRole::Expression,
                            "live2d/expressions/sad.exp3.json",
                            "sad.exp3.json",
                        ),
                        (
                            FileRole::Motion,
                            "live2d/motions/idle.motion3.json",
                            "idle.motion3.json",
                        ),
                        (
                            FileRole::Motion,
                            "live2d/motions/tap.motion3.json",
                            "tap.motion3.json",
                        ),
                        (
                            FileRole::Attachment,
                            "live2d/model.physics3.json",
                            "model.physics3.json",
                        ),
                        (
                            FileRole::Attachment,
                            "live2d/model.pose3.json",
                            "model.pose3.json",
                        ),
                        (
                            FileRole::Attachment,
                            "live2d/model.cdi3.json",
                            "model.cdi3.json",
                        ),
                    ],
                ),
            ],
        },
    );
    assert_eq!(items.len(), 3, "model imports: {items:?}");
    ImportedModels {
        gltf_id: items[0].asset_id.clone().expect("gltf asset"),
        spine_id: items[1].asset_id.clone().expect("spine asset"),
        live_id: items[2].asset_id.clone().expect("live2d asset"),
    }
}

fn wait_search_hit(admin: &mut shiori_api::ApiClient, query: &str, asset_id: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let result = admin
            .assets_search(&SearchParams {
                query: Some(query.to_string()),
                limit: Some(50),
                ..Default::default()
            })
            .expect("search while waiting");
        if result.items.iter().any(|item| item.asset_id == asset_id) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "search index did not index {query} for {asset_id}: {result:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
}

fn decode_png(image_block: &Value) -> Vec<u8> {
    assert_eq!(image_block["type"], json!("image"));
    assert_eq!(image_block["mimeType"], json!("image/png"));
    base64::engine::general_purpose::STANDARD
        .decode(image_block["data"].as_str().expect("base64 data"))
        .expect("decode png")
}

#[test]
fn phase5_3_tool_surface_model_schemas_and_validation() {
    let mut fixture = Fixture::setup();
    let ro = issue_session(&mut fixture.admin, "phase5-3-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(
        &mut fixture.admin,
        "phase5-3-mw",
        CapabilityTier::MetadataWrite,
    );
    let fw = issue_session(
        &mut fixture.admin,
        "phase5-3-fw",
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
    let kinds = previews["inputSchema"]["properties"]["kind"]["enum"]
        .as_array()
        .expect("preview kinds");
    assert!(kinds.contains(&json!("model")));
    let model_selector = &previews["inputSchema"]["properties"]["model"];
    assert!(model_selector["properties"]["views"].is_object());
    assert!(model_selector["properties"]["view"].is_object());
    assert!(model_selector["properties"]["skin"].is_object());
    assert!(model_selector["properties"]["animation"].is_object());
    assert!(model_selector["properties"]["expression"].is_object());
    assert!(model_selector["properties"]["sample_ms"].is_object());
    assert!(model_selector["properties"]["time_ms"].is_object());
    assert!(model_selector["properties"]["background"].is_object());
    assert_eq!(model_selector["properties"]["width"]["maximum"], json!(512));

    let search = tool("search_assets");
    let filters = &search["inputSchema"]["properties"]["filters"]["properties"];
    for field in [
        "model_family",
        "model_action",
        "model_skin",
        "model_expression",
        "model_material",
        "model_motion_group",
    ] {
        assert!(filters[field].is_object(), "missing filter {field}");
    }
    let facets = tool("list_facets");
    let facet_fields = facets["inputSchema"]["properties"]["fields"]["items"]["enum"]
        .as_array()
        .expect("facet fields");
    for field in [
        "model_family",
        "model_action",
        "model_skin",
        "model_expression",
        "model_material",
        "model_motion_group",
    ] {
        assert!(
            facet_fields.contains(&json!(field)),
            "missing facet {field}"
        );
    }
    let inspect = tool("inspect_content");
    assert!(inspect["inputSchema"]["properties"]["selector"]["properties"]["views"].is_object());
    assert!(inspect["inputSchema"]["properties"]["kind"].is_object());

    let caps = tool_ok(&ro_client.tools_call("get_capabilities", json!({})));
    assert_eq!(
        caps["structuredContent"]["visible_tools"]
            .as_array()
            .expect("visible tools")
            .len(),
        13
    );

    // Model mode is exclusive with timed and candidate modes.
    let timed_model = ro_client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "model",
            "timed": {
                "start_ms": 0,
                "end_ms": 500,
                "sample_rate_hz": { "num": 24, "den": 1 }
            }
        }),
    );
    let error = assert_error(&timed_model, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("timed"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));

    let frame_model = ro_client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "frame",
            "model": { "views": ["front"] }
        }),
    );
    let error = assert_error(&frame_model, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("kind"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));

    let candidate_model = ro_client.tools_call(
        "get_previews",
        json!({
            "candidate_set_id": "set",
            "candidate_index": 0,
            "kind": "model"
        }),
    );
    let error = assert_error(&candidate_model, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("candidate_set_id"));

    let conflicting_views = ro_client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "model",
            "model": { "view": "front", "views": ["right"] }
        }),
    );
    let error = assert_error(&conflicting_views, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("model.view"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));

    let conflicting_time = ro_client.tools_call(
        "inspect_content",
        json!({
            "action": "preview",
            "asset_id": fixture.a.asset_id,
            "kind": "model",
            "selector": { "sample_ms": 0, "time_ms": 10 }
        }),
    );
    let error = assert_error(&conflicting_time, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("selector.time_ms"));

    let bad_filter =
        ro_client.tools_call("search_assets", json!({ "filters": { "model_family": 3 } }));
    let error = assert_error(&bad_filter, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("filters.model_family"));
    assert_eq!(error["details"]["reason"], json!("invalid_type"));

    let bad_facet = ro_client.tools_call("list_facets", json!({ "fields": ["model_unknown"] }));
    let error = assert_error(&bad_facet, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("fields[0]"));

    let _ = ro_client.close_and_wait();
    let _ = mw_client.close_and_wait();
    let _ = fw_client.close_and_wait();
    fixture.stop();
}

#[test]
fn phase5_3_model_inspect_preview_search_facets_and_acl() {
    let mut fixture = Fixture::setup();
    let models = import_models(&mut fixture);
    wait_search_hit(&mut fixture.admin, "walk", &models.spine_id);
    wait_search_hit(&mut fixture.admin, "happy", &models.live_id);
    wait_search_hit(&mut fixture.admin, "hero_mat", &models.gltf_id);

    let ro = issue_session(
        &mut fixture.admin,
        "phase5-3-models",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.runtime, &ro.token);
    client.initialize_and_notify();

    // Formats expose the model class, formats and renderer capabilities.
    let formats = tool_ok(&client.tools_call("inspect_content", json!({ "action": "formats" })));
    let formats_text = tool_text(&formats);
    assert!(formats_text.contains("class_id=model"), "{formats_text}");
    assert!(
        formats_text.contains("shiori-model-raster@1"),
        "{formats_text}"
    );
    assert!(
        formats_text.contains("shiori-texture-thumb@1 subtype=3d available=true"),
        "{formats_text}"
    );
    let format_rows = formats["structuredContent"]["formats"]
        .as_array()
        .expect("formats");
    for format_id in [
        "gltf_json",
        "glb",
        "obj",
        "spine_skeleton",
        "live2d_model3",
        "spine_skel",
        "moc3",
        "fbx",
        "blend",
    ] {
        let format = format_rows
            .iter()
            .find(|format| format["format_id"] == json!(format_id))
            .unwrap_or_else(|| panic!("format {format_id}"));
        assert_eq!(format["asset_class"], json!("model"));
        let renderers = format["renderers"].as_array().expect("renderers");
        assert!(
            renderers
                .iter()
                .any(|renderer| renderer["id"] == json!("shiori-texture-thumb")),
            "{format_id} renderers: {renderers:?}"
        );
    }

    // Inspect exposes the structural model summary in text and structured output.
    let inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "inspect",
            "asset_id": models.gltf_id,
            "include_units": true,
            "units_limit": 200
        }),
    ));
    let inspect_text = tool_text(&inspect);
    assert!(
        inspect_text.contains("model: family=3d format_id=gltf_json"),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains(
            "model_render_state: available=true state=ready renderer=shiori-model-raster@1"
        ),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains("model_materials: hero_mat"),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains("model_actions: idle"),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains("model_skins: hero_rig"),
        "{inspect_text}"
    );
    assert!(inspect_text.contains("model_textures: 1"), "{inspect_text}");
    assert!(inspect_text.contains("model_dependency:"), "{inspect_text}");
    let summary = &inspect["structuredContent"]["model"];
    assert_eq!(summary["family"], json!("3d"));
    assert_eq!(summary["format_id"], json!("gltf_json"));
    assert_eq!(summary["readable"], json!(true));
    assert_eq!(summary["renderable"], json!(true));
    assert_eq!(summary["render_state"]["state"], json!("ready"));
    assert_eq!(summary["actions"], json!(["idle"]));
    assert_eq!(summary["skins"], json!(["hero_rig"]));
    assert_eq!(summary["materials"], json!(["hero_mat"]));
    assert_eq!(summary["textures"].as_array().expect("textures").len(), 1);
    assert_eq!(
        inspect["structuredContent"]["units_summary"]["kinds"]["model_material"],
        json!(1)
    );

    // Model units are filterable by kind.
    let node_units = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "units",
            "asset_id": models.gltf_id,
            "kind": "model_node"
        }),
    ));
    let node_items = node_units["structuredContent"]["items"]
        .as_array()
        .expect("units");
    assert_eq!(node_items.len(), 2, "{node_items:?}");
    assert_eq!(node_items[0]["kind"], json!("model_node"));
    assert_eq!(node_items[0]["locator"]["path"], json!("/nodes/0"));

    // content.preview kind=model returns summary + preview references without inline images.
    let content_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "preview",
            "asset_id": models.gltf_id,
            "kind": "model",
            "selector": { "views": ["front"], "width": 64, "height": 64 }
        }),
    ));
    let content_preview_text = tool_text(&content_preview);
    assert!(
        content_preview_text.contains("model: family=3d"),
        "{content_preview_text}"
    );
    assert!(
        content_preview_text.contains("model_previews: 1"),
        "{content_preview_text}"
    );
    assert!(
        content_preview_text.contains("renderer=shiori-model-raster@1"),
        "{content_preview_text}"
    );
    assert_eq!(
        content_preview["content"]
            .as_array()
            .expect("content")
            .len(),
        1,
        "content preview must not embed images"
    );
    let model_preview = &content_preview["structuredContent"]["model"];
    assert_eq!(model_preview["family"], json!("3d"));
    assert_eq!(model_preview["render_state"]["state"], json!("ready"));
    let refs = model_preview["previews"].as_array().expect("previews");
    assert_eq!(refs.len(), 1, "{refs:?}");
    assert_eq!(refs[0]["renderer"]["id"], json!("shiori-model-raster"));
    assert_eq!(refs[0]["selector"]["views"], json!(["front"]));
    assert!(refs[0].get("fallback").is_none() || refs[0]["fallback"].is_null());

    // get_previews model mode returns manifest text, PNG image block and resource link.
    let gltf_preview = tool_ok(&client.tools_call(
        "get_previews",
        json!({
            "asset_id": models.gltf_id,
            "kind": "model",
            "model": { "views": ["front"], "background": "dark", "width": 64, "height": 64 }
        }),
    ));
    let blocks = gltf_preview["content"].as_array().expect("content blocks");
    assert_eq!(blocks.len(), 3, "{blocks:?}");
    assert_eq!(blocks[0]["type"], json!("text"));
    assert_eq!(blocks[1]["type"], json!("image"));
    assert_eq!(blocks[2]["type"], json!("resource_link"));
    let preview_text = blocks[0]["text"].as_str().expect("text");
    assert!(
        preview_text.contains("processor: shiori-model-raster version=1"),
        "{preview_text}"
    );
    assert!(
        preview_text.contains(
            "model: family=3d renderer=shiori-model-raster@1 primary_renderer=- fallback=-"
        ),
        "{preview_text}"
    );
    assert!(
        preview_text.contains("model_views: front"),
        "{preview_text}"
    );
    assert!(
        preview_text.contains("\"views\":[\"front\"]"),
        "{preview_text}"
    );
    let png_bytes = decode_png(&blocks[1]);
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(png_bytes.len() > 32);
    let structured = &gltf_preview["structuredContent"];
    assert_eq!(
        structured["preview"]["processor"]["id"],
        json!("shiori-model-raster")
    );
    assert_eq!(structured["preview"]["background"], json!("dark"));
    assert_eq!(structured["preview"]["model"]["family"], json!("3d"));
    assert_eq!(
        structured["preview"]["model"]["selector"]["views"],
        json!(["front"])
    );
    assert_eq!(
        structured["preview"]["model"]["selector"]["background"],
        json!("dark")
    );
    assert_eq!(
        structured["preview"]["frames"][0]["frame_key"],
        json!("front")
    );
    assert_eq!(structured["mime"], json!("image/png"));
    assert_eq!(structured["image_sha256"].as_str().expect("sha").len(), 64);

    // Spine selector aliases (view/time_ms) and animation/skin normalization.
    let spine_preview = tool_ok(&client.tools_call(
        "get_previews",
        json!({
            "asset_id": models.spine_id,
            "kind": "model",
            "model": {
                "skin": "alt",
                "animation": "walk",
                "time_ms": 250,
                "width": 64,
                "height": 64
            }
        }),
    ));
    let spine_text = tool_text(&spine_preview);
    assert!(
        spine_text.contains("model: family=spine renderer=shiori-spine-collage@1"),
        "{spine_text}"
    );
    assert!(spine_text.contains("model_skin: alt"), "{spine_text}");
    assert!(spine_text.contains("model_animation: walk"), "{spine_text}");
    assert!(spine_text.contains("model_sample_ms: 250"), "{spine_text}");
    let spine_structured = &spine_preview["structuredContent"];
    assert_eq!(spine_structured["preview"]["model"]["skin"], json!("alt"));
    assert_eq!(
        spine_structured["preview"]["model"]["animation"],
        json!("walk")
    );
    assert_eq!(
        spine_structured["preview"]["model"]["sample_ms"],
        json!(250)
    );
    assert_eq!(
        spine_structured["preview"]["frames"]
            .as_array()
            .expect("frames")
            .len(),
        1
    );

    // Stable selector and asset class errors are propagated from Core.
    let unknown_skin = client.tools_call(
        "get_previews",
        json!({
            "asset_id": models.spine_id,
            "kind": "model",
            "model": { "skin": "missing" }
        }),
    );
    let error = assert_error(&unknown_skin, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("selector.skin"));
    assert_eq!(error["details"]["reason"], json!("unknown_selector_value"));

    let non_model = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "model" }),
    );
    let error = assert_error(&non_model, ErrorCode::UnsupportedType);
    assert_eq!(error["details"]["reason"], json!("unsupported_asset_class"));
    assert!(error["details"]["asset_class"].is_string(), "{error}");
    assert!(
        matches!(
            error["details"]["preview_method"].as_str(),
            Some("previews.get" | "content.preview")
        ),
        "{error}"
    );

    // Search returns model content locations and supports model filters.
    let by_walk = tool_ok(&client.tools_call("search_assets", json!({ "query": "walk" })));
    let walk_text = tool_text(&by_walk);
    assert!(walk_text.contains("asset_class: model"), "{walk_text}");
    assert!(
        walk_text.contains("content_location[0]") && walk_text.contains("kind=spine_animation"),
        "{walk_text}"
    );
    let walk_items = by_walk["structuredContent"]["items"]
        .as_array()
        .expect("items");
    assert_eq!(walk_items.len(), 1);
    assert_eq!(walk_items[0]["asset_id"], json!(models.spine_id));
    assert!(
        walk_items[0]["content_locations"]
            .as_array()
            .expect("locations")
            .iter()
            .any(|location| location["kind"] == json!("spine_animation")
                && location["locator"]["path"] == json!("/animations/1"))
    );

    let by_happy = tool_ok(&client.tools_call("search_assets", json!({ "query": "happy" })));
    let happy_items = by_happy["structuredContent"]["items"]
        .as_array()
        .expect("items");
    assert_eq!(happy_items.len(), 1);
    assert_eq!(happy_items[0]["asset_id"], json!(models.live_id));
    assert!(
        tool_text(&by_happy).contains("kind=live2d_expression"),
        "{}",
        tool_text(&by_happy)
    );

    let by_material = tool_ok(&client.tools_call("search_assets", json!({ "query": "hero_mat" })));
    let material_items = by_material["structuredContent"]["items"]
        .as_array()
        .expect("items");
    assert_eq!(material_items.len(), 1);
    assert_eq!(material_items[0]["asset_id"], json!(models.gltf_id));
    assert!(
        tool_text(&by_material).contains("kind=model_material"),
        "{}",
        tool_text(&by_material)
    );

    let mut filtered = |filters: Value| {
        let response = client.tools_call("search_assets", json!({ "filters": filters }));
        tool_ok(&response)
    };
    let expect_one = |result: &Value, expected: &str| {
        let items = result["structuredContent"]["items"]
            .as_array()
            .expect("items");
        assert_eq!(items.len(), 1, "{result}");
        assert_eq!(items[0]["asset_id"], json!(expected));
    };
    expect_one(
        &filtered(json!({ "model_family": "spine" })),
        &models.spine_id,
    );
    expect_one(
        &filtered(json!({ "model_family": "live2d" })),
        &models.live_id,
    );
    expect_one(&filtered(json!({ "model_family": "3d" })), &models.gltf_id);
    expect_one(
        &filtered(json!({ "model_action": "walk" })),
        &models.spine_id,
    );
    expect_one(
        &filtered(json!({ "model_skin": "hero_rig" })),
        &models.gltf_id,
    );
    expect_one(&filtered(json!({ "model_skin": "alt" })), &models.spine_id);
    expect_one(
        &filtered(json!({ "model_expression": "happy" })),
        &models.live_id,
    );
    expect_one(
        &filtered(json!({ "model_material": "hero_mat" })),
        &models.gltf_id,
    );
    expect_one(
        &filtered(json!({ "model_motion_group": "Tap" })),
        &models.live_id,
    );
    let none = filtered(json!({ "model_action": "missing" }));
    assert!(
        none["structuredContent"]["items"]
            .as_array()
            .expect("items")
            .is_empty()
    );

    // Explicit model facets; default facet list remains the 12 existing fields.
    let facets = tool_ok(&client.tools_call(
        "list_facets",
        json!({
            "fields": [
                "model_family",
                "model_action",
                "model_skin",
                "model_expression",
                "model_material",
                "model_motion_group"
            ]
        }),
    ));
    let facet_fields = facets["structuredContent"]["fields"]
        .as_array()
        .expect("fields");
    let facet = |name: &str| {
        facet_fields
            .iter()
            .find(|field| field["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing facet {name}"))
    };
    let count = |name: &str, value: &str| -> u64 {
        facet(name)["values"]
            .as_array()
            .expect("values")
            .iter()
            .find(|item| item["value"] == json!(value))
            .and_then(|item| item["count"].as_u64())
            .unwrap_or(0)
    };
    assert_eq!(count("model_family", "3d"), 1);
    assert_eq!(count("model_family", "spine"), 1);
    assert_eq!(count("model_family", "live2d"), 1);
    assert_eq!(facet("model_family")["unknown_count"], json!(4));
    assert_eq!(count("model_action", "idle"), 3);
    assert_eq!(count("model_action", "walk"), 1);
    assert_eq!(count("model_skin", "hero_rig"), 1);
    assert_eq!(count("model_skin", "alt"), 1);
    assert_eq!(count("model_expression", "happy"), 1);
    assert_eq!(count("model_material", "hero_mat"), 1);
    assert_eq!(count("model_motion_group", "Tap"), 1);
    let facets_text = tool_text(&facets);
    assert!(facets_text.contains("model_family"), "{facets_text}");

    let defaults = tool_ok(&client.tools_call("list_facets", json!({})));
    let default_fields = defaults["structuredContent"]["fields"]
        .as_array()
        .expect("default fields");
    assert_eq!(default_fields.len(), 12, "{default_fields:?}");
    assert!(
        default_fields
            .iter()
            .all(|field| !field["name"].as_str().unwrap_or("").starts_with("model_"))
    );

    // An allow-list access rule hides model assets from an unrelated principal.
    let rule = fixture
        .admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "model-reader".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![fixture.a.asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("set access rule");
    assert_eq!(rule.rule.principal_id, "model-reader");
    let reader = issue_session(&mut fixture.admin, "model-reader", CapabilityTier::ReadOnly);
    let mut reader_client = McpClient::start(&fixture.runtime, &reader.token);
    reader_client.initialize_and_notify();

    let hidden_search =
        tool_ok(&reader_client.tools_call("search_assets", json!({ "query": "hero_mat" })));
    assert!(
        hidden_search["structuredContent"]["items"]
            .as_array()
            .expect("items")
            .is_empty()
    );
    let visible_search = tool_ok(&reader_client.tools_call(
        "search_assets",
        json!({ "filters": { "asset_class": "frame_sequence" } }),
    ));
    let visible_items = visible_search["structuredContent"]["items"]
        .as_array()
        .expect("items");
    assert_eq!(visible_items.len(), 1);
    assert_eq!(visible_items[0]["asset_id"], json!(fixture.a.asset_id));

    let hidden_facets =
        tool_ok(&reader_client.tools_call("list_facets", json!({ "fields": ["model_family"] })));
    let hidden_facet = &hidden_facets["structuredContent"]["fields"][0];
    assert!(
        hidden_facet["values"]
            .as_array()
            .expect("values")
            .is_empty()
    );
    assert_eq!(hidden_facet["unknown_count"], json!(1));

    let hidden_inspect = reader_client.tools_call(
        "inspect_content",
        json!({ "action": "inspect", "asset_id": models.gltf_id }),
    );
    let error = assert_error(&hidden_inspect, ErrorCode::NotFound);
    assert_eq!(error["details"], json!({}));

    let hidden_preview = reader_client.tools_call(
        "get_previews",
        json!({ "asset_id": models.gltf_id, "kind": "model" }),
    );
    let error = assert_error(&hidden_preview, ErrorCode::NotFound);
    assert_eq!(error["details"], json!({}));

    let hidden_content_preview = reader_client.tools_call(
        "inspect_content",
        json!({
            "action": "preview",
            "asset_id": models.gltf_id,
            "kind": "model"
        }),
    );
    let error = assert_error(&hidden_content_preview, ErrorCode::NotFound);
    assert_eq!(error["details"], json!({}));

    let _ = reader_client.close_and_wait();
    let _ = client.close_and_wait();
    fixture.stop();
}

#[test]
fn phase5_3_model_renderer_disabled_fallback_and_capability_error() {
    let mut fixture = Fixture::setup_with_env(&[("SHIORI_DISABLE_MODEL_RENDERER", "1")]);
    write_model_fixtures(&fixture);
    write_file(
        &fixture.samples.root,
        "models/plain.obj",
        b"o plain\nv -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3\n",
    );
    let root_id = fixture.root_id.clone();
    let (_, items) = commit_manifest(
        &mut fixture.admin,
        &root_id,
        ImportManifest {
            items: vec![
                model_item(
                    "models/hero.gltf",
                    vec![(FileRole::Texture, "models/hero_tex.png", "hero_tex.png")],
                ),
                model_item("models/plain.obj", Vec::new()),
            ],
        },
    );
    assert_eq!(items.len(), 2, "imports: {items:?}");
    let gltf_id = items[0].asset_id.clone().expect("gltf id");
    let plain_id = items[1].asset_id.clone().expect("plain id");

    let ro = issue_session(
        &mut fixture.admin,
        "phase5-3-disabled",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.runtime, &ro.token);
    client.initialize_and_notify();

    let formats = tool_ok(&client.tools_call("inspect_content", json!({ "action": "formats" })));
    let gltf_format = formats["structuredContent"]["formats"]
        .as_array()
        .expect("formats")
        .iter()
        .find(|format| format["format_id"] == json!("gltf_json"))
        .expect("gltf format");
    let renderers = gltf_format["renderers"].as_array().expect("renderers");
    let raster = renderers
        .iter()
        .find(|renderer| renderer["id"] == json!("shiori-model-raster"))
        .expect("raster renderer");
    assert_eq!(raster["available"], json!(false));
    assert_eq!(raster["fallback"], json!("shiori-texture-thumb"));
    let thumb = renderers
        .iter()
        .find(|renderer| renderer["id"] == json!("shiori-texture-thumb"))
        .expect("thumb renderer");
    assert_eq!(thumb["available"], json!(true));
    let formats_text = tool_text(&formats);
    assert!(
        formats_text.contains(
            "shiori-model-raster@1 subtype=3d available=false fallback=shiori-texture-thumb"
        ),
        "{formats_text}"
    );

    let inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "inspect", "asset_id": gltf_id }),
    ));
    let inspect_text = tool_text(&inspect);
    assert!(
        inspect_text.contains("preview_state=partial"),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains(
            "model_render_state: available=false state=partial renderer=shiori-model-raster@1 reason=renderer_disabled fallback=shiori-texture-thumb"
        ),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains("model_renderer_disabled"),
        "{inspect_text}"
    );
    let summary = &inspect["structuredContent"]["model"];
    assert_eq!(summary["readable"], json!(true));
    assert_eq!(summary["renderable"], json!(false));
    assert_eq!(summary["render_state"]["available"], json!(false));
    assert_eq!(summary["render_state"]["state"], json!("partial"));
    assert_eq!(
        summary["render_state"]["reason"],
        json!("renderer_disabled")
    );
    assert_eq!(
        summary["render_state"]["fallback"],
        json!("shiori-texture-thumb")
    );

    let fallback = tool_ok(&client.tools_call(
        "get_previews",
        json!({
            "asset_id": gltf_id,
            "kind": "model",
            "model": { "width": 64, "height": 64 }
        }),
    ));
    let fallback_text = tool_text(&fallback);
    assert!(
        fallback_text.contains(
            "model: family=3d renderer=shiori-texture-thumb@1 primary_renderer=shiori-model-raster@1 fallback=texture_thumb"
        ),
        "{fallback_text}"
    );
    assert!(
        fallback_text.contains("model_warnings:")
            && fallback_text.contains("model_renderer_fallback"),
        "{fallback_text}"
    );
    let blocks = fallback["content"].as_array().expect("content blocks");
    assert_eq!(blocks[1]["type"], json!("image"));
    let png_bytes = decode_png(&blocks[1]);
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let structured = &fallback["structuredContent"];
    assert_eq!(
        structured["preview"]["processor"]["id"],
        json!("shiori-texture-thumb")
    );
    assert_eq!(
        structured["preview"]["model"]["fallback"],
        json!("texture_thumb")
    );
    assert_eq!(
        structured["preview"]["model"]["primary_renderer"]["id"],
        json!("shiori-model-raster")
    );
    assert_eq!(structured["preview"]["model"]["family"], json!("3d"));
    assert!(
        structured["preview"]["frames"]
            .as_array()
            .expect("frames")
            .iter()
            .any(|frame| frame["frame_key"]
                .as_str()
                .is_some_and(|key| key.starts_with("texture-")))
    );

    let content_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": gltf_id, "kind": "model" }),
    ));
    let preview_model = &content_preview["structuredContent"]["model"];
    assert_eq!(preview_model["readable"], json!(true));
    assert_eq!(preview_model["renderable"], json!(false));
    assert_eq!(preview_model["render_state"]["state"], json!("partial"));
    assert_eq!(
        preview_model["previews"]
            .as_array()
            .expect("previews")
            .len(),
        1
    );
    assert_eq!(
        preview_model["previews"][0]["fallback"],
        json!("texture_thumb")
    );
    let content_preview_text = tool_text(&content_preview);
    assert!(
        content_preview_text.contains("fallback=texture_thumb"),
        "{content_preview_text}"
    );

    // A model without any texture has no fallback: preview is a capability error,
    // while inspect/content.preview remain readable with an explicit state.
    let plain_inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "inspect", "asset_id": plain_id }),
    ));
    let plain_model = &plain_inspect["structuredContent"]["model"];
    assert_eq!(plain_model["readable"], json!(true));
    assert_eq!(plain_model["renderable"], json!(false));
    assert_eq!(plain_model["render_state"]["state"], json!("unsupported"));
    assert!(
        plain_inspect["structuredContent"]["capability"]["preview_state"] == json!("unsupported")
    );

    let plain_preview = client.tools_call(
        "get_previews",
        json!({ "asset_id": plain_id, "kind": "model" }),
    );
    let error = assert_error(&plain_preview, ErrorCode::UnsupportedType);
    assert_eq!(error["details"]["reason"], json!("renderer_unavailable"));

    let plain_content = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": plain_id, "kind": "model" }),
    ));
    let plain_model_preview = &plain_content["structuredContent"]["model"];
    assert_eq!(plain_model_preview["readable"], json!(true));
    assert_eq!(plain_model_preview["renderable"], json!(false));
    assert_eq!(
        plain_model_preview["render_state"]["state"],
        json!("unsupported")
    );
    let plain_previews = plain_model_preview
        .get("previews")
        .and_then(Value::as_array);
    assert!(
        plain_previews.is_none_or(|previews| previews.is_empty()),
        "{plain_model_preview}"
    );

    let _ = client.close_and_wait();
    fixture.stop();
}
