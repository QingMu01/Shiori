//! Phase 5.3 integration tests: 3D, Spine and Live2D model packages,
//! deterministic previews, model search facets, schema v21 and backups.

mod phase5_3_support;

use std::fs;
use std::path::Path;

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;

use phase5_3_support::*;

fn decode_png_dimensions(bytes: &[u8]) -> (u32, u32) {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info().expect("png info");
    (reader.info().width, reader.info().height)
}

fn assert_png(bytes: &[u8]) -> (u32, u32) {
    let dims = decode_png_dimensions(bytes);
    assert!(dims.0 > 0 && dims.1 > 0, "non-empty png");
    dims
}

fn content_units_for(
    admin: &mut ApiClient,
    asset_id: &str,
    kind: Option<&str>,
) -> Vec<ContentUnitView> {
    admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.to_string(),
            version_id: None,
            kind: kind.map(str::to_string),
            limit: Some(200),
            cursor: None,
        })
        .expect("content units")
        .items
}

#[test]
fn gltf_glb_obj_import_preview_units_and_cache() {
    let mut ws = Workspace::start();
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", true, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    ws.write("models/scene.glb", &glb_fixture());
    ws.write("models/crate.obj", OBJ_FIXTURE.as_bytes());
    ws.write("models/crate.mtl", MTL_FIXTURE.as_bytes());
    ws.write("models/crate_tex.png", &texture_png(16, 16));

    let ids = import_items(
        &mut ws,
        vec![
            item_with_files(
                "models/hero.gltf",
                vec![("texture", "models/hero_tex.png", "hero_tex.png")],
            ),
            item("models/scene.glb"),
            item_with_files(
                "models/crate.obj",
                vec![
                    ("material", "models/crate.mtl", "crate.mtl"),
                    ("texture", "models/crate_tex.png", "crate_tex.png"),
                ],
            ),
        ],
    );
    let (gltf_id, gltf_version) = ids[0].clone();
    let (glb_id, _) = ids[1].clone();
    let (obj_id, _) = ids[2].clone();

    let gltf_asset = ws.get_asset(&gltf_id);
    assert_eq!(gltf_asset.asset_class, AssetClass::Model);
    assert_eq!(gltf_asset.current_version_id, gltf_version);
    assert_eq!(gltf_asset.version.frame_map.mode, FrameStructureMode::None);
    assert_eq!(gltf_asset.version.file_refs.len(), 2);
    assert_eq!(gltf_asset.version.file_refs[0].role, FileRole::Primary);
    assert_eq!(gltf_asset.version.file_refs[1].role, FileRole::Texture);
    assert_eq!(
        gltf_asset.version.file_refs[1].relative_path.as_deref(),
        Some("models/hero_tex.png")
    );

    let info = ws.admin.server_info().expect("server info");
    assert!(info.supported_asset_classes.contains(&AssetClass::Model));

    let formats = ws.admin.content_formats().expect("formats");
    let model_class = formats
        .asset_classes
        .iter()
        .find(|class| class.class_id == "model")
        .expect("model class");
    assert!(model_class.supported);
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
        assert!(model_class.formats.contains(&format_id.to_string()));
        let format = formats
            .formats
            .iter()
            .find(|format| format.format_id == format_id)
            .unwrap_or_else(|| panic!("format {format_id}"));
        assert_eq!(format.asset_class, AssetClass::Model);
        assert!(!format.renderers.is_empty(), "{format_id} renderers");
        assert!(
            format
                .renderers
                .iter()
                .any(|renderer| renderer.id == "shiori-texture-thumb")
        );
    }
    let gltf_format = formats
        .formats
        .iter()
        .find(|format| format.format_id == "gltf_json")
        .unwrap();
    assert!(gltf_format.capabilities.parse);
    assert!(gltf_format.capabilities.preview);
    assert_eq!(gltf_format.supported_versions, vec!["2.0".to_string()]);
    assert_eq!(gltf_format.parser.id, "shiori-gltf");

    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect gltf");
    assert_eq!(inspect.capability.asset_class, AssetClass::Model);
    assert_eq!(inspect.capability.format_id, "gltf_json");
    assert_eq!(
        inspect.capability.preview_via.as_deref(),
        Some("previews.model")
    );
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(inspect.profile.preview_state, ContentPreviewState::Ready);
    assert_eq!(inspect.profile.statistics["family"], json!("3d"));
    assert_eq!(inspect.profile.statistics["vertex_count"], json!(4));
    assert_eq!(inspect.profile.statistics["triangle_count"], json!(4));
    assert_eq!(inspect.profile.statistics["node_count"], json!(2));
    assert_eq!(inspect.profile.statistics["material_count"], json!(1));
    assert_eq!(inspect.profile.statistics["texture_count"], json!(1));
    assert_eq!(inspect.profile.statistics["skin_count"], json!(1));
    assert_eq!(inspect.profile.statistics["animation_count"], json!(1));
    assert_eq!(
        inspect.profile.statistics["bounds"]["min"],
        json!([-1.0, -1.0, 0.0])
    );
    assert_eq!(
        inspect.profile.statistics["bounds"]["max"],
        json!([3.0, 1.0, 0.0])
    );
    let model = inspect.model.expect("model summary");
    assert_eq!(model.family, "3d");
    assert!(model.readable);
    assert!(model.renderable);
    assert_eq!(model.render_state.state, "ready");
    assert_eq!(
        model.render_state.renderer.as_ref().unwrap().id,
        "shiori-model-raster"
    );
    assert_eq!(model.materials, vec!["hero_mat".to_string()]);
    assert_eq!(model.actions, vec!["idle".to_string()]);
    assert_eq!(model.skins, vec!["hero_rig".to_string()]);
    assert_eq!(model.textures.len(), 1);
    assert_eq!(
        model.textures[0].relative_path.as_deref(),
        Some("models/hero_tex.png")
    );

    let kinds: std::collections::BTreeMap<String, u32> = inspect.units_summary.kinds.clone();
    for kind in [
        "model_node",
        "model_mesh",
        "model_material",
        "model_texture",
        "model_skin",
        "model_animation",
    ] {
        assert!(
            kinds.get(kind).copied().unwrap_or(0) > 0,
            "missing kind {kind}"
        );
    }
    let node_units = content_units_for(&mut ws.admin, &gltf_id, Some("model_node"));
    assert_eq!(node_units.len(), 2);
    assert_eq!(
        node_units[0].text_preview.as_deref(),
        Some("model_node hero")
    );
    assert_eq!(node_units[0].locator["path"], json!("/nodes/0"));

    // Default multi-view raster preview and deterministic cache/read rebuild.
    let preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            selector: None,
            inline: Some(true),
        })
        .expect("model preview");
    assert_eq!(preview.preview.processor.id, "shiori-model-raster");
    assert_eq!(preview.preview.frames.len(), 4);
    let model_meta = preview.preview.model.expect("model meta");
    assert_eq!(model_meta.family, "3d");
    assert_eq!(
        model_meta.views,
        vec!["front", "right", "back", "top"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    );
    let inline = preview.inline.expect("inline");
    let inline_bytes = base64::engine::general_purpose::STANDARD
        .decode(inline.data_base64.as_bytes())
        .expect("inline base64");
    let dims = assert_png(&inline_bytes);
    assert_eq!(dims, (preview.preview.width, preview.preview.height));
    assert!(preview.preview.preview_id.starts_with("pv_"));
    let cache_path = ws
        .library
        .join("derived/previews")
        .join(format!("{}.png", preview.preview.preview_id));
    assert!(cache_path.is_file(), "preview cache file missing");
    let read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("previews.read");
    assert_eq!(read.mime, "image/png");
    assert_eq!(read.image_sha256, inline.image_sha256);

    // Repeat rendering yields the same hash and preview id.
    let again = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            selector: None,
            inline: Some(false),
        })
        .expect("repeat preview");
    assert_eq!(again.preview.preview_id, preview.preview.preview_id);
    assert_eq!(
        again.preview.frames[0].pixel_sha256,
        preview.preview.frames[0].pixel_sha256
    );
    assert!(again.inline.is_none());

    // Delete cache and let previews.read rebuild it deterministically.
    fs::remove_file(&cache_path).expect("remove cache");
    let rebuilt = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("rebuild read");
    assert_eq!(rebuilt.image_sha256, inline.image_sha256);
    assert!(cache_path.is_file());

    // Single-view selector and validation.
    let single = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                views: Some(vec!["front".to_string()]),
                width: Some(64),
                height: Some(64),
                columns: Some(1),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("single view");
    assert_eq!(single.preview.kind, PreviewKind::Frame);
    assert_eq!(single.preview.frames.len(), 1);
    assert_eq!(single.preview.frames[0].frame_key, "front");
    assert_ne!(single.preview.preview_id, preview.preview.preview_id);
    let invalid_selector = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
        asset_id: gltf_id.clone(),
        version_id: None,
        selector: Some(ModelPreviewSelector {
            views: Some(vec!["diagonal".to_string()]),
            ..Default::default()
        }),
        inline: Some(false),
    }));
    assert_eq!(invalid_selector.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_selector.details["field"], json!("selector.views"));

    // previews.get points model packages at previews.model.
    let get_error = expect_api_error(ws.admin.previews_get(&PreviewsGetParams {
        asset_id: gltf_id.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(get_error.code, ErrorCode::UnsupportedType);
    assert_eq!(get_error.details["preview_method"], json!("previews.model"));

    // content.preview returns model summary + preview reference (no inline image).
    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            kind: Some(ContentPreviewKind::Model),
            selector: Some(ModelPreviewSelector {
                views: Some(vec!["front".to_string(), "right".to_string()]),
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            ..Default::default()
        })
        .expect("content preview model");
    assert_eq!(content_preview.kind, ContentPreviewKind::Model);
    let model_preview = content_preview.model.expect("model preview");
    assert!(model_preview.summary.readable);
    assert!(model_preview.summary.renderable);
    assert_eq!(model_preview.summary.actions, vec!["idle".to_string()]);
    assert_eq!(model_preview.previews.len(), 1);
    let preview_ref = &model_preview.previews[0];
    assert_eq!(preview_ref.renderer.id, "shiori-model-raster");
    assert!(preview_ref.selector.get("views").is_some());
    let content_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_ref.preview_id.clone(),
            max_size: None,
        })
        .expect("read content preview");
    assert!(content_read.byte_length > 0);

    // GLB embedded texture and OBJ package inspect/preview.
    let glb_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: glb_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect glb");
    assert_eq!(glb_inspect.capability.format_id, "glb");
    assert_eq!(glb_inspect.profile.statistics["triangle_count"], json!(4));
    assert_eq!(glb_inspect.profile.statistics["texture_count"], json!(1));
    let glb_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: glb_id.clone(),
            version_id: None,
            selector: None,
            inline: Some(false),
        })
        .expect("glb preview");
    assert_eq!(glb_preview.preview.processor.id, "shiori-model-raster");
    assert_eq!(glb_preview.preview.frames.len(), 4);

    let obj_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: obj_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect obj");
    assert_eq!(obj_inspect.capability.format_id, "obj");
    assert_eq!(obj_inspect.profile.statistics["vertex_count"], json!(4));
    assert_eq!(obj_inspect.profile.statistics["triangle_count"], json!(2));
    assert_eq!(obj_inspect.profile.statistics["material_count"], json!(1));
    assert_eq!(obj_inspect.profile.statistics["texture_count"], json!(1));
    let obj_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: obj_id.clone(),
            version_id: None,
            selector: None,
            inline: Some(false),
        })
        .expect("obj preview");
    assert_eq!(obj_preview.preview.processor.id, "shiori-model-raster");
    assert!(!obj_preview.preview.frames.is_empty());
}

#[test]
fn spine_and_live2d_import_units_previews_and_selectors() {
    let mut ws = Workspace::start();
    ws.write("spine/hero.json", spine_fixture_json().as_bytes());
    ws.write("spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    ws.write("spine/page1.png", &texture_png(64, 32));
    ws.write("spine/page2.png", &texture_png(64, 32));

    let (spine_id, _) = import_one(
        &mut ws,
        item_with_files(
            "spine/hero.json",
            vec![
                ("atlas_metadata", "spine/hero.atlas", "hero.atlas"),
                ("texture", "spine/page1.png", "page1.png"),
                ("texture", "spine/page2.png", "page2.png"),
            ],
        ),
    );
    let spine_asset = ws.get_asset(&spine_id);
    assert_eq!(spine_asset.asset_class, AssetClass::Model);
    assert_eq!(spine_asset.version.file_refs.len(), 4);
    assert_eq!(spine_asset.version.file_refs[0].role, FileRole::Primary);
    assert_eq!(
        spine_asset.version.file_refs[1].role,
        FileRole::AtlasMetadata
    );
    assert_eq!(spine_asset.version.file_refs[2].role, FileRole::Texture);
    assert_eq!(spine_asset.version.file_refs[2].ordinal, 0);
    assert_eq!(spine_asset.version.file_refs[3].ordinal, 1);

    let spine_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: spine_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect spine");
    assert_eq!(spine_inspect.capability.format_id, "spine_skeleton");
    assert_eq!(
        spine_inspect.capability.format_version.as_deref(),
        Some("4.2.00")
    );
    assert_eq!(spine_inspect.capability.asset_class, AssetClass::Model);
    assert_eq!(spine_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(spine_inspect.profile.statistics["family"], json!("spine"));
    assert_eq!(spine_inspect.profile.statistics["bone_count"], json!(2));
    assert_eq!(spine_inspect.profile.statistics["slot_count"], json!(2));
    assert_eq!(spine_inspect.profile.statistics["skin_count"], json!(2));
    assert_eq!(
        spine_inspect.profile.statistics["attachment_count"],
        json!(3)
    );
    assert_eq!(spine_inspect.profile.statistics["region_count"], json!(4));
    assert_eq!(
        spine_inspect.profile.statistics["animation_count"],
        json!(2)
    );
    assert_eq!(
        spine_inspect.profile.statistics["action_names"],
        json!(["idle", "walk"])
    );
    assert_eq!(
        spine_inspect.profile.statistics["skin_names"],
        json!(["default", "alt"])
    );
    assert!(
        spine_inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "duplicate_region_name"),
        "{:?}",
        spine_inspect.profile.warnings
    );
    let model = spine_inspect.model.expect("spine model summary");
    assert_eq!(model.skins, vec!["default", "alt"]);
    assert_eq!(model.actions, vec!["idle", "walk"]);
    assert!(model.renderable);
    let kinds = &spine_inspect.units_summary.kinds;
    for kind in [
        "spine_bone",
        "spine_slot",
        "spine_skin",
        "spine_attachment",
        "spine_animation",
    ] {
        assert!(kinds.get(kind).copied().unwrap_or(0) > 0, "missing {kind}");
    }
    let spine_units = content_units_for(&mut ws.admin, &spine_id, Some("spine_attachment"));
    assert_eq!(spine_units.len(), 3);
    let alt_unit = spine_units
        .iter()
        .find(|unit| unit.locator["skin_index"] == json!(1))
        .expect("alt attachment unit");
    assert_eq!(alt_unit.locator["slot_index"], json!(0));
    assert_eq!(alt_unit.locator["attachment_index"], json!(0));
    let attachment_text = ws
        .admin
        .content_read_unit(&ContentReadUnitParams {
            asset_id: spine_id.clone(),
            version_id: None,
            unit_id: alt_unit.unit_id.clone(),
            offset: None,
            max_chars: None,
        })
        .expect("read attachment unit");
    assert!(attachment_text.text.contains("alt"));
    assert!(attachment_text.text.contains("body_alt"));

    let spine_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: spine_id.clone(),
            version_id: None,
            selector: None,
            inline: Some(false),
        })
        .expect("spine preview");
    assert_eq!(spine_preview.preview.processor.id, "shiori-spine-collage");
    assert_eq!(spine_preview.preview.frames.len(), 2);
    let spine_meta = spine_preview.preview.model.expect("spine meta");
    assert_eq!(spine_meta.family, "spine");
    assert_eq!(spine_meta.skin.as_deref(), Some("default"));
    assert!(spine_meta.animation.is_none());
    assert!(spine_preview.preview.frames[0].pixel_sha256.len() == 64);

    let alt_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: spine_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                skin: Some("alt".to_string()),
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("alt skin preview");
    assert_eq!(alt_preview.preview.frames.len(), 1);
    assert_ne!(
        alt_preview.preview.preview_id,
        spine_preview.preview.preview_id
    );
    let alt_meta = alt_preview.preview.model.expect("alt meta");
    assert_eq!(alt_meta.skin.as_deref(), Some("alt"));

    let walk_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: spine_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                skin: Some("default".to_string()),
                animation: Some("walk".to_string()),
                sample_ms: Some(250),
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("walk preview");
    let walk_meta = walk_preview.preview.model.expect("walk meta");
    assert_eq!(walk_meta.animation.as_deref(), Some("walk"));
    assert_eq!(walk_meta.sample_ms, Some(250));
    assert_ne!(
        walk_preview.preview.preview_id,
        spine_preview.preview.preview_id
    );
    let unknown_skin = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
        asset_id: spine_id.clone(),
        version_id: None,
        selector: Some(ModelPreviewSelector {
            skin: Some("missing".to_string()),
            ..Default::default()
        }),
        inline: Some(false),
    }));
    assert_eq!(unknown_skin.code, ErrorCode::InvalidRequest);
    assert_eq!(unknown_skin.details["field"], json!("selector.skin"));
    let invalid_expression_selector =
        expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
            asset_id: spine_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                expression: Some("happy".to_string()),
                ..Default::default()
            }),
            inline: Some(false),
        }));
    assert_eq!(
        invalid_expression_selector.details["reason"],
        json!("selector_not_supported")
    );

    // Live2D fixture with fake moc3 header and full optional references.
    ws.write("live2d/model.model3.json", live2d_fixture_json().as_bytes());
    ws.write("live2d/model.moc3", &moc3_bytes(4, b"fake live2d body"));
    ws.write("live2d/textures/tex0.png", &texture_png(16, 16));
    ws.write("live2d/textures/tex1.png", &texture_png(16, 16));
    ws.write(
        "live2d/expressions/happy.exp3.json",
        b"{\"Name\":\"happy\"}",
    );
    ws.write("live2d/expressions/sad.exp3.json", b"{\"Name\":\"sad\"}");
    ws.write("live2d/motions/idle.motion3.json", b"{}");
    ws.write("live2d/motions/tap.motion3.json", b"{}");
    ws.write("live2d/model.physics3.json", b"{}");
    ws.write("live2d/model.pose3.json", b"{}");
    ws.write("live2d/model.cdi3.json", b"{}");
    let (live2d_id, _) = import_one(
        &mut ws,
        item_with_files(
            "live2d/model.model3.json",
            vec![
                ("model", "live2d/model.moc3", "model.moc3"),
                ("texture", "live2d/textures/tex0.png", "tex0.png"),
                ("texture", "live2d/textures/tex1.png", "tex1.png"),
                (
                    "expression",
                    "live2d/expressions/happy.exp3.json",
                    "happy.exp3.json",
                ),
                (
                    "expression",
                    "live2d/expressions/sad.exp3.json",
                    "sad.exp3.json",
                ),
                (
                    "motion",
                    "live2d/motions/idle.motion3.json",
                    "idle.motion3.json",
                ),
                (
                    "motion",
                    "live2d/motions/tap.motion3.json",
                    "tap.motion3.json",
                ),
                (
                    "attachment",
                    "live2d/model.physics3.json",
                    "model.physics3.json",
                ),
                ("attachment", "live2d/model.pose3.json", "model.pose3.json"),
                ("attachment", "live2d/model.cdi3.json", "model.cdi3.json"),
            ],
        ),
    );
    let live_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: live2d_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect live2d");
    assert_eq!(live_inspect.capability.format_id, "live2d_model3");
    assert_eq!(live_inspect.capability.format_version.as_deref(), Some("4"));
    assert_eq!(live_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(live_inspect.profile.statistics["family"], json!("live2d"));
    assert_eq!(live_inspect.profile.statistics["moc_version"], json!(4));
    assert_eq!(live_inspect.profile.statistics["texture_count"], json!(2));
    assert_eq!(
        live_inspect.profile.statistics["expression_count"],
        json!(2)
    );
    assert_eq!(
        live_inspect.profile.statistics["motion_group_count"],
        json!(2)
    );
    assert_eq!(live_inspect.profile.statistics["motion_count"], json!(2));
    assert_eq!(
        live_inspect.profile.statistics["expression_names"],
        json!(["happy", "sad"])
    );
    assert_eq!(
        live_inspect.profile.statistics["motion_group_names"],
        json!(["Idle", "Tap"])
    );
    assert_eq!(
        live_inspect.profile.statistics["action_names"],
        json!(["idle", "tap"])
    );
    let live_model = live_inspect.model.expect("live2d model summary");
    assert_eq!(live_model.family, "live2d");
    assert_eq!(live_model.actions, vec!["idle", "tap"]);
    assert_eq!(live_model.expressions, vec!["happy", "sad"]);
    assert_eq!(live_model.motion_groups, vec!["Idle", "Tap"]);
    assert_eq!(live_model.textures.len(), 2);
    assert_eq!(live_model.textures[0].file_role, FileRole::Texture);
    let live_kinds = &live_inspect.units_summary.kinds;
    for kind in ["live2d_texture", "live2d_motion", "live2d_expression"] {
        assert!(
            live_kinds.get(kind).copied().unwrap_or(0) > 0,
            "missing {kind}"
        );
    }
    let expr_units = content_units_for(&mut ws.admin, &live2d_id, Some("live2d_expression"));
    assert_eq!(expr_units.len(), 2);
    assert_eq!(
        expr_units[0].text_preview.as_deref(),
        Some("live2d_expression happy")
    );

    let live_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: live2d_id.clone(),
            version_id: None,
            selector: None,
            inline: Some(false),
        })
        .expect("live2d preview");
    assert_eq!(live_preview.preview.processor.id, "shiori-live2d-sheet");
    assert_eq!(live_preview.preview.frames.len(), 2);
    let live_meta = live_preview.preview.model.expect("live2d meta");
    assert_eq!(live_meta.family, "live2d");
    assert!(
        live_meta
            .labels
            .iter()
            .any(|label| label == "motion_group:Idle")
    );
    assert!(
        live_meta
            .labels
            .iter()
            .any(|label| label == "expression:happy")
    );
    let live_selected = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: live2d_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                animation: Some("Idle".to_string()),
                expression: Some("happy".to_string()),
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("live2d selected");
    let selected_meta = live_selected.preview.model.expect("selected meta");
    assert_eq!(selected_meta.animation.as_deref(), Some("Idle"));
    assert_eq!(selected_meta.expression.as_deref(), Some("happy"));
    assert_ne!(
        live_selected.preview.preview_id,
        live_preview.preview.preview_id
    );
    let missing_expr = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
        asset_id: live2d_id.clone(),
        version_id: None,
        selector: Some(ModelPreviewSelector {
            expression: Some("angry".to_string()),
            ..Default::default()
        }),
        inline: Some(false),
    }));
    assert_eq!(missing_expr.code, ErrorCode::InvalidRequest);
    assert_eq!(missing_expr.details["field"], json!("selector.expression"));
}

fn model_search_fixtures(ws: &mut Workspace) -> (String, String, String, String) {
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", true, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    ws.write("spine/hero.json", spine_fixture_json().as_bytes());
    ws.write("spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    ws.write("spine/page1.png", &texture_png(64, 32));
    ws.write("spine/page2.png", &texture_png(64, 32));
    ws.write("live2d/model.model3.json", live2d_fixture_json().as_bytes());
    ws.write("live2d/model.moc3", &moc3_bytes(4, b"fake live2d body"));
    ws.write("live2d/textures/tex0.png", &texture_png(16, 16));
    ws.write("live2d/textures/tex1.png", &texture_png(16, 16));
    ws.write("live2d/expressions/happy.exp3.json", b"{}");
    ws.write("live2d/expressions/sad.exp3.json", b"{}");
    ws.write("live2d/motions/idle.motion3.json", b"{}");
    ws.write("live2d/motions/tap.motion3.json", b"{}");
    ws.write("live2d/model.physics3.json", b"{}");
    ws.write("live2d/model.pose3.json", b"{}");
    ws.write("live2d/model.cdi3.json", b"{}");
    ws.write(
        "docs/note.md",
        b"# Model notes\n\nalpha model document keyword\n",
    );
    let ids = import_items(
        ws,
        vec![
            item_with_files(
                "models/hero.gltf",
                vec![("texture", "models/hero_tex.png", "hero_tex.png")],
            ),
            item_with_files(
                "spine/hero.json",
                vec![
                    ("atlas_metadata", "spine/hero.atlas", "hero.atlas"),
                    ("texture", "spine/page1.png", "page1.png"),
                    ("texture", "spine/page2.png", "page2.png"),
                ],
            ),
            item_with_files(
                "live2d/model.model3.json",
                vec![
                    ("model", "live2d/model.moc3", "model.moc3"),
                    ("texture", "live2d/textures/tex0.png", "tex0.png"),
                    ("texture", "live2d/textures/tex1.png", "tex1.png"),
                    (
                        "expression",
                        "live2d/expressions/happy.exp3.json",
                        "happy.exp3.json",
                    ),
                    (
                        "expression",
                        "live2d/expressions/sad.exp3.json",
                        "sad.exp3.json",
                    ),
                    (
                        "motion",
                        "live2d/motions/idle.motion3.json",
                        "idle.motion3.json",
                    ),
                    (
                        "motion",
                        "live2d/motions/tap.motion3.json",
                        "tap.motion3.json",
                    ),
                    (
                        "attachment",
                        "live2d/model.physics3.json",
                        "model.physics3.json",
                    ),
                    ("attachment", "live2d/model.pose3.json", "model.pose3.json"),
                    ("attachment", "live2d/model.cdi3.json", "model.cdi3.json"),
                ],
            ),
            item("docs/note.md"),
        ],
    );
    (
        ids[0].0.clone(),
        ids[1].0.clone(),
        ids[2].0.clone(),
        ids[3].0.clone(),
    )
}

fn search_model(
    admin: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
) -> SearchResult {
    admin
        .assets_search(&SearchParams {
            query: query.map(str::to_string),
            filters,
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search")
}

#[test]
fn model_search_content_locations_filters_facets_and_acl() {
    let mut ws = Workspace::start();
    let (gltf_id, spine_id, live_id, doc_id) = model_search_fixtures(&mut ws);
    // Wait for derived search documents to be reconciled.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = search_model(&mut ws.admin, Some("walk"), SearchFilters::default());
        if !result.items.is_empty() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "search index timeout");
        std::thread::sleep(std::time::Duration::from_millis(40));
    }

    // Name / type / action / expression / material lexical searches.
    let by_walk = search_model(&mut ws.admin, Some("walk"), SearchFilters::default());
    assert_eq!(by_walk.items.len(), 1);
    assert_eq!(by_walk.items[0].asset_id, spine_id);
    let locations = by_walk.items[0]
        .content_locations
        .as_ref()
        .expect("content locations");
    assert!(
        locations
            .iter()
            .any(|location| location.kind == "spine_animation"
                && location.locator["path"] == json!("/animations/1")),
        "{locations:?}"
    );

    let by_happy = search_model(&mut ws.admin, Some("happy"), SearchFilters::default());
    assert_eq!(by_happy.items.len(), 1);
    assert_eq!(by_happy.items[0].asset_id, live_id);
    assert!(
        by_happy.items[0]
            .content_locations
            .as_ref()
            .is_some_and(|locations| locations.iter().any(|l| l.kind == "live2d_expression"))
    );

    let by_material = search_model(&mut ws.admin, Some("hero_mat"), SearchFilters::default());
    assert_eq!(by_material.items.len(), 1);
    assert_eq!(by_material.items[0].asset_id, gltf_id);
    assert!(
        by_material.items[0]
            .content_locations
            .as_ref()
            .is_some_and(|locations| locations.iter().any(|l| l.kind == "model_material"))
    );

    let by_mesh = search_model(&mut ws.admin, Some("hero_quad"), SearchFilters::default());
    assert_eq!(by_mesh.items.len(), 1);
    assert_eq!(by_mesh.items[0].asset_id, gltf_id);

    // Model filters exclude non-model / unknown facts.
    let family = |value: &str| SearchFilters {
        model_family: Some(value.to_string()),
        ..Default::default()
    };
    let spine_only = search_model(&mut ws.admin, None, family("spine"));
    assert_eq!(spine_only.items.len(), 1);
    assert_eq!(spine_only.items[0].asset_id, spine_id);
    let live_only = search_model(&mut ws.admin, None, family("live2d"));
    assert_eq!(live_only.items.len(), 1);
    assert_eq!(live_only.items[0].asset_id, live_id);
    let three_d = search_model(&mut ws.admin, None, family("3d"));
    assert_eq!(three_d.items.len(), 1);
    assert_eq!(three_d.items[0].asset_id, gltf_id);
    assert!(
        search_model(&mut ws.admin, Some("alpha"), family("3d"))
            .items
            .is_empty()
    );
    let format_filtered = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            format_id: Some("gltf_json".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(format_filtered.items.len(), 1);
    assert_eq!(format_filtered.items[0].asset_id, gltf_id);
    let subtype_filtered = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            format_subtype: Some("spine".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(subtype_filtered.items.len(), 1);
    assert_eq!(subtype_filtered.items[0].asset_id, spine_id);

    let action_filter = |action: &str| SearchFilters {
        model_action: Some(action.to_string()),
        ..Default::default()
    };
    let idle = search_model(&mut ws.admin, None, action_filter("idle"));
    let mut idle_ids: Vec<String> = idle
        .items
        .iter()
        .map(|item| item.asset_id.clone())
        .collect();
    idle_ids.sort();
    let mut expected_idle = vec![gltf_id.clone(), spine_id.clone(), live_id.clone()];
    expected_idle.sort();
    assert_eq!(idle_ids, expected_idle);

    let walk_filtered = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            model_family: Some("spine".to_string()),
            model_action: Some("walk".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(walk_filtered.items.len(), 1);
    assert_eq!(walk_filtered.items[0].asset_id, spine_id);

    let skin_filtered = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            model_skin: Some("hero_rig".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(skin_filtered.items.len(), 1);
    assert_eq!(skin_filtered.items[0].asset_id, gltf_id);
    let alt_skin = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            model_skin: Some("alt".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(alt_skin.items.len(), 1);
    assert_eq!(alt_skin.items[0].asset_id, spine_id);

    let expression = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            model_expression: Some("happy".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(expression.items.len(), 1);
    assert_eq!(expression.items[0].asset_id, live_id);
    let material = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            model_material: Some("hero_mat".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(material.items.len(), 1);
    assert_eq!(material.items[0].asset_id, gltf_id);
    let motion_group = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            model_motion_group: Some("Tap".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(motion_group.items.len(), 1);
    assert_eq!(motion_group.items[0].asset_id, live_id);

    // Explicit model facets; default facet field list stays at 12 fields.
    let facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "model_family".to_string(),
                "model_action".to_string(),
                "model_skin".to_string(),
                "model_expression".to_string(),
                "model_material".to_string(),
                "model_motion_group".to_string(),
            ]),
        })
        .expect("model facets");
    let facet = |name: &str| {
        facets
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("missing facet {name}"))
    };
    let value_count = |name: &str, value: &str| -> u64 {
        facet(name)
            .values
            .iter()
            .find(|item| item.value == value)
            .map(|item| item.count)
            .unwrap_or(0)
    };
    assert_eq!(value_count("model_family", "3d"), 1);
    assert_eq!(value_count("model_family", "spine"), 1);
    assert_eq!(value_count("model_family", "live2d"), 1);
    assert_eq!(facet("model_family").unknown_count, 1);
    assert_eq!(value_count("model_action", "idle"), 3);
    assert_eq!(value_count("model_action", "walk"), 1);
    assert_eq!(value_count("model_skin", "default"), 1);
    assert_eq!(value_count("model_skin", "alt"), 1);
    assert_eq!(value_count("model_expression", "happy"), 1);
    assert_eq!(value_count("model_material", "hero_mat"), 1);
    assert_eq!(value_count("model_motion_group", "Tap"), 1);
    assert_eq!(facet("model_expression").unknown_count, 1);

    let defaults = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("default facets");
    assert_eq!(defaults.fields.len(), 12);
    assert!(
        defaults
            .fields
            .iter()
            .all(|field| !field.name.starts_with("model_"))
    );

    // Independent access control hides the model asset from an allowed-only session.
    let _ = doc_id;
    let rule = ws
        .admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "model-reader".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![doc_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("access rule");
    assert_eq!(rule.rule.principal_id, "model-reader");
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "model-reader".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue reader");
    let mut reader =
        ApiClient::connect_data(&ws.runtime, issued.token.clone()).expect("data client");
    let hidden_search = search_model(&mut reader, Some("hero_mat"), SearchFilters::default());
    assert!(hidden_search.items.is_empty(), "{hidden_search:?}");
    let visible_search = search_model(&mut reader, Some("alpha"), SearchFilters::default());
    assert_eq!(visible_search.items.len(), 1);
    assert_eq!(visible_search.items[0].asset_id, doc_id);
    let hidden_facets = reader
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["model_family".to_string()]),
        })
        .expect("reader facets");
    assert_eq!(hidden_facets.fields[0].values.len(), 0);
    assert_eq!(hidden_facets.fields[0].unknown_count, 1);
    let hidden_inspect = expect_api_error(reader.content_inspect(&ContentInspectParams {
        asset_id: gltf_id.clone(),
        version_id: None,
        include_units: None,
        units_limit: None,
        units_cursor: None,
    }));
    assert_eq!(hidden_inspect.code, ErrorCode::NotFound);
    let hidden_preview = expect_api_error(reader.previews_model(&PreviewsModelParams {
        asset_id: gltf_id.clone(),
        version_id: None,
        selector: None,
        inline: Some(false),
    }));
    assert_eq!(hidden_preview.code, ErrorCode::NotFound);
    let hidden_content_preview = expect_api_error(reader.content_preview(&ContentPreviewParams {
        asset_id: gltf_id,
        version_id: None,
        ..Default::default()
    }));
    assert_eq!(hidden_content_preview.code, ErrorCode::NotFound);
}

fn replace_model_content(
    ws: &mut Workspace,
    root_id: &str,
    asset_id: &str,
    expected_version: &str,
    source: &str,
    files: Vec<(&str, &str, &str)>,
) -> ReplaceContentResult {
    ws.admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.to_string(),
                expected_version: expected_version.to_string(),
                root_id: Some(root_id.to_string()),
                upload_id: None,
                source: source.to_string(),
                files: Some(
                    files
                        .into_iter()
                        .map(|(role, source, name)| FileSpec {
                            role: match role {
                                "texture" => FileRole::Texture,
                                "atlas_metadata" => FileRole::AtlasMetadata,
                                "model" => FileRole::Model,
                                "expression" => FileRole::Expression,
                                "motion" => FileRole::Motion,
                                _ => FileRole::Other,
                            },
                            source: source.to_string(),
                            name: Some(name.to_string()),
                        })
                        .collect(),
                ),
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace content")
}

#[test]
fn model_replace_content_texture_and_animation_versions() {
    let mut ws = Workspace::start();
    let root_id = ws.add_root();
    // Texture-only replacement scenario.
    ws.write("spine/texture/hero.json", spine_fixture_json().as_bytes());
    ws.write("spine/texture/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    ws.write("spine/texture/page1.png", &texture_png(64, 32));
    ws.write("spine/texture/page2.png", &texture_png(64, 32));
    let (tex_asset, tex_v1) = import_one(
        &mut ws,
        item_with_files(
            "spine/texture/hero.json",
            vec![
                ("atlas_metadata", "spine/texture/hero.atlas", "hero.atlas"),
                ("texture", "spine/texture/page1.png", "page1.png"),
                ("texture", "spine/texture/page2.png", "page2.png"),
            ],
        ),
    );
    let old_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: tex_asset.clone(),
            version_id: Some(tex_v1.clone()),
            selector: None,
            inline: Some(true),
        })
        .expect("old preview");
    let old_meta = old_preview.preview.model.clone().expect("old meta");
    let old_sha = old_preview
        .inline
        .as_ref()
        .expect("inline")
        .image_sha256
        .clone();
    let old_cache = ws
        .library
        .join("derived/previews")
        .join(format!("{}.png", old_preview.preview.preview_id));
    assert!(old_cache.is_file());

    // New texture with different pixels but identical skeleton/atlas.
    let old_page1_sha = ws.get_asset(&tex_asset).version.file_refs[2]
        .blob_sha256
        .clone();
    let mut new_tex = vec![0u8; 64 * 32 * 4];
    for (index, chunk) in new_tex.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        chunk[0] = (index % 251) as u8;
        chunk[1] = 200;
        chunk[2] = ((index * 7) % 256) as u8;
        chunk[3] = 255;
    }
    ws.write("spine/texture/page1.png", &encode_png(64, 32, &new_tex));
    let replaced = replace_model_content(
        &mut ws,
        &root_id,
        &tex_asset,
        &tex_v1,
        "spine/texture/hero.json",
        vec![
            ("atlas_metadata", "spine/texture/hero.atlas", "hero.atlas"),
            ("texture", "spine/texture/page1.png", "page1.png"),
            ("texture", "spine/texture/page2.png", "page2.png"),
        ],
    );
    assert!(replaced.applied);
    let tex_v2 = replaced.new_version_id.clone().expect("v2");
    let v2_view = replaced.version.expect("v2 view");
    assert_eq!(v2_view.file_refs[2].role, FileRole::Texture);
    assert_ne!(v2_view.file_refs[2].blob_sha256, old_page1_sha);
    let current = ws.get_asset(&tex_asset);
    assert_eq!(current.current_version_id, tex_v2);
    assert_eq!(current.version.file_refs.len(), 4);
    assert_eq!(current.version.file_refs[2].role, FileRole::Texture);
    assert_eq!(current.version.file_refs[2].name, "page1.png");
    assert_eq!(
        current.version.file_refs[2].relative_path.as_deref(),
        Some("spine/texture/page1.png")
    );

    // Old version derived content was cleaned on replacement.
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM content_profiles WHERE asset_id = ?1 AND version_id = ?2",
                rusqlite::params![tex_asset, tex_v1],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        let units: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM content_units WHERE asset_id = ?1 AND version_id = ?2",
                rusqlite::params![tex_asset, tex_v1],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(units, 0);
    }

    // Historical preview still reads/rebuilds from the old version package.
    let old_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: old_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("old read");
    assert_eq!(old_read.image_sha256, old_sha);
    fs::remove_file(&old_cache).expect("remove old cache");
    let old_rebuilt = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: old_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("old rebuild");
    assert_eq!(old_rebuilt.image_sha256, old_sha);
    let old_again = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: tex_asset.clone(),
            version_id: Some(tex_v1.clone()),
            selector: None,
            inline: Some(true),
        })
        .expect("old preview again");
    assert_eq!(old_again.preview.preview_id, old_preview.preview.preview_id);
    assert_eq!(old_again.inline.unwrap().image_sha256, old_sha);
    assert_eq!(old_meta.skin.as_deref(), Some("default"));

    // New version has a new preview id/hash and updated texture file in inspect.
    let new_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: tex_asset.clone(),
            version_id: Some(tex_v2.clone()),
            selector: None,
            inline: Some(true),
        })
        .expect("new preview");
    assert_ne!(
        new_preview.preview.preview_id,
        old_preview.preview.preview_id
    );
    let new_sha = new_preview
        .inline
        .as_ref()
        .expect("new inline")
        .image_sha256
        .clone();
    assert_ne!(new_sha, old_sha);
    let new_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: tex_asset.clone(),
            version_id: Some(tex_v2.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("new inspect");
    assert_eq!(new_inspect.profile.parse_state, ContentParseState::Parsed);
    let new_model = new_inspect.model.expect("new model");
    assert!(
        new_model.textures[0]
            .relative_path
            .as_deref()
            .is_some_and(|path| path.ends_with("spine/texture/page1.png")),
        "{:?}",
        new_model.textures
    );
    let old_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: tex_asset.clone(),
            version_id: Some(tex_v1.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("old inspect lazy rebuild");
    assert_eq!(old_inspect.capability.format_id, "spine_skeleton");
    let old_model = old_inspect.model.expect("old model");
    assert!(
        old_model.textures[0]
            .relative_path
            .as_deref()
            .is_some_and(|path| path.ends_with("spine/texture/page1.png")),
        "{:?}",
        old_model.textures
    );

    // Animation-only replacement scenario (identical atlas/textures/skin).
    ws.write("spine/anim/hero.json", spine_fixture_json().as_bytes());
    ws.write("spine/anim/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    ws.write("spine/anim/page1.png", &texture_png(64, 32));
    ws.write("spine/anim/page2.png", &texture_png(64, 32));
    let (anim_asset, anim_v1) = import_one(
        &mut ws,
        item_with_files(
            "spine/anim/hero.json",
            vec![
                ("atlas_metadata", "spine/anim/hero.atlas", "hero.atlas"),
                ("texture", "spine/anim/page1.png", "page1.png"),
                ("texture", "spine/anim/page2.png", "page2.png"),
            ],
        ),
    );
    let anim_before = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: anim_asset.clone(),
            version_id: Some(anim_v1.clone()),
            selector: None,
            inline: Some(true),
        })
        .expect("anim before");
    let before_inline = anim_before.inline.as_ref().expect("before inline");
    let before_sha = before_inline.image_sha256.clone();
    let before_frames: Vec<String> = anim_before
        .preview
        .frames
        .iter()
        .map(|frame| frame.pixel_sha256.clone())
        .collect();

    let mut skeleton: Value = serde_json::from_str(&spine_fixture_json()).unwrap();
    let animations = skeleton["animations"].as_object_mut().unwrap();
    let walk_value = animations.remove("walk").expect("walk");
    animations.insert("run".to_string(), walk_value);
    ws.write(
        "spine/anim/hero_v2.json",
        serde_json::to_string_pretty(&skeleton).unwrap().as_bytes(),
    );
    let replaced_anim = replace_model_content(
        &mut ws,
        &root_id,
        &anim_asset,
        &anim_v1,
        "spine/anim/hero_v2.json",
        vec![
            ("atlas_metadata", "spine/anim/hero.atlas", "hero.atlas"),
            ("texture", "spine/anim/page1.png", "page1.png"),
            ("texture", "spine/anim/page2.png", "page2.png"),
        ],
    );
    assert!(replaced_anim.applied);
    let anim_v2 = replaced_anim.new_version_id.expect("anim v2");
    let anim_after = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: anim_asset.clone(),
            version_id: Some(anim_v2.clone()),
            selector: None,
            inline: Some(true),
        })
        .expect("anim after");
    assert_ne!(
        anim_after.preview.preview_id,
        anim_before.preview.preview_id
    );
    let after_inline = anim_after.inline.as_ref().expect("after inline");
    assert_eq!(
        after_inline.image_sha256, before_sha,
        "default cover must not change for an animation-only edit"
    );
    let after_frames: Vec<String> = anim_after
        .preview
        .frames
        .iter()
        .map(|frame| frame.pixel_sha256.clone())
        .collect();
    assert_eq!(after_frames, before_frames);

    let anim_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: anim_asset.clone(),
            version_id: Some(anim_v2.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("anim inspect");
    assert_eq!(
        anim_inspect.profile.statistics["action_names"],
        json!(["idle", "run"])
    );
    let run_unit = content_units_for(&mut ws.admin, &anim_asset, Some("spine_animation"))
        .into_iter()
        .find(|unit| unit.text_preview.as_deref() == Some("spine_animation run"));
    assert!(run_unit.is_some(), "run animation unit missing");
    assert!(
        content_units_for(&mut ws.admin, &anim_asset, Some("spine_animation"))
            .iter()
            .all(|unit| unit.text_preview.as_deref() != Some("spine_animation walk"))
    );
    let run_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: anim_asset.clone(),
            version_id: Some(anim_v2.clone()),
            selector: Some(ModelPreviewSelector {
                animation: Some("run".to_string()),
                sample_ms: Some(100),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("run selector");
    assert_eq!(
        run_preview
            .preview
            .model
            .expect("run meta")
            .animation
            .as_deref(),
        Some("run")
    );
    let old_selector = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
        asset_id: anim_asset.clone(),
        version_id: Some(anim_v2.clone()),
        selector: Some(ModelPreviewSelector {
            animation: Some("walk".to_string()),
            ..Default::default()
        }),
        inline: Some(false),
    }));
    assert_eq!(old_selector.details["field"], json!("selector.animation"));

    // Facet and filter reflect the new action name after search reconciliation.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = search_model(
            &mut ws.admin,
            None,
            SearchFilters {
                model_action: Some("run".to_string()),
                ..Default::default()
            },
        );
        if result.items.iter().any(|item| item.asset_id == anim_asset) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "search reconcile timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    let walk_result = search_model(
        &mut ws.admin,
        None,
        SearchFilters {
            model_action: Some("walk".to_string()),
            ..Default::default()
        },
    );
    assert!(
        walk_result
            .items
            .iter()
            .all(|item| item.asset_id != anim_asset)
    );
}

fn plan_single(ws: &mut Workspace, item: ImportManifestItem) -> ImportPlanResult {
    ws.plan(vec![item])
}

fn plan_error(plan: &ImportPlanResult, index: usize) -> (ErrorCode, Value) {
    let item = &plan.items[index];
    assert!(!item.ok, "expected failed item, got {item:?}");
    let error = item.error.as_ref().expect("error");
    let details: Value = serde_json::to_value(&error.details).expect("details");
    (error.code, details)
}

#[test]
fn model_dependencies_missing_soft_partial_paths_and_versions() {
    let mut ws = Workspace::start();
    // Hard dependency failures.
    ws.write("miss/noatlas/hero.json", spine_fixture_json().as_bytes());
    let plan = plan_single(&mut ws, item("miss/noatlas/hero.json"));
    let (code, details) = plan_error(&plan, 0);
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert_eq!(details["reason"], json!("missing_dependency"));
    assert_eq!(details["dependency_kind"], json!("atlas"));

    ws.write("miss/page/hero.json", spine_fixture_json().as_bytes());
    ws.write("miss/page/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "miss/page/hero.json",
            vec![("atlas_metadata", "miss/page/hero.atlas", "hero.atlas")],
        ),
    );
    let (code, details) = plan_error(&plan, 0);
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert_eq!(details["reason"], json!("missing_dependency"));
    assert_eq!(details["dependency_kind"], json!("texture"));

    let missing_buffer = json!({
        "asset": {"version": "2.0"},
        "buffers": [{"uri": "missing.bin", "byteLength": 12}],
        "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 12}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 1, "type": "VEC3"}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}]
    });
    ws.write(
        "miss/buffer/scene.gltf",
        serde_json::to_string(&missing_buffer).unwrap().as_bytes(),
    );
    let plan = plan_single(&mut ws, item("miss/buffer/scene.gltf"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("missing_dependency"));
    assert_eq!(details["dependency_kind"], json!("buffer"));

    ws.write(
        "miss/moc/model.model3.json",
        live2d_fixture_json().as_bytes(),
    );
    let plan = plan_single(&mut ws, item("miss/moc/model.model3.json"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("missing_dependency"));
    assert_eq!(details["dependency_kind"], json!("moc3"));

    // Invalid moc3 header (magic/version) rejected.
    ws.write(
        "bad/moc/model.model3.json",
        live2d_fixture_json().as_bytes(),
    );
    let mut bad_magic = vec![0u8; 72];
    bad_magic[0..4].copy_from_slice(b"XXXX");
    ws.write("bad/moc/model.moc3", &bad_magic);
    ws.write("bad/moc/textures/tex0.png", &texture_png(8, 8));
    ws.write("bad/moc/textures/tex1.png", &texture_png(8, 8));
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "bad/moc/model.model3.json",
            vec![
                ("model", "bad/moc/model.moc3", "model.moc3"),
                ("texture", "bad/moc/textures/tex0.png", "tex0.png"),
                ("texture", "bad/moc/textures/tex1.png", "tex1.png"),
            ],
        ),
    );
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("invalid_moc3"));

    ws.write(
        "bad/moc2/model.model3.json",
        live2d_fixture_json().as_bytes(),
    );
    ws.write(
        "bad/moc2/model.moc3",
        &moc3_bytes(5, b"unsupported version"),
    );
    ws.write("bad/moc2/textures/tex0.png", &texture_png(8, 8));
    ws.write("bad/moc2/textures/tex1.png", &texture_png(8, 8));
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "bad/moc2/model.model3.json",
            vec![
                ("model", "bad/moc2/model.moc3", "model.moc3"),
                ("texture", "bad/moc2/textures/tex0.png", "tex0.png"),
                ("texture", "bad/moc2/textures/tex1.png", "tex1.png"),
            ],
        ),
    );
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("invalid_moc3"));

    // Path traversal and absolute references are rejected.
    ws.write(
        "traversal/img.gltf",
        gltf_json_fixture("../escape.png", false, false).as_bytes(),
    );
    let plan = plan_single(&mut ws, item("traversal/img.gltf"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("invalid_dependency_path"));

    ws.write(
        "traversal/abs.obj",
        b"mtllib /etc/passwd\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
    );
    let plan = plan_single(&mut ws, item("traversal/abs.obj"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("invalid_dependency_path"));

    let mut live_traversal: Value = serde_json::from_str(&live2d_fixture_json()).unwrap();
    live_traversal["FileReferences"]["Textures"][0] = json!("../escape.png");
    ws.write(
        "traversal/live/model.model3.json",
        serde_json::to_string(&live_traversal).unwrap().as_bytes(),
    );
    ws.write("traversal/live/model.moc3", &moc3_bytes(4, b"ok"));
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "traversal/live/model.model3.json",
            vec![("model", "traversal/live/model.moc3", "model.moc3")],
        ),
    );
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("invalid_dependency_path"));

    ws.write("traversal/spine/hero.json", spine_fixture_json().as_bytes());
    ws.write(
        "traversal/spine/hero.atlas",
        b"../escape.png\nsize: 16, 16\nbody\n  bounds: 0, 0, 16, 16\n",
    );
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "traversal/spine/hero.json",
            vec![("atlas_metadata", "traversal/spine/hero.atlas", "hero.atlas")],
        ),
    );
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("invalid_dependency_path"));

    // Unsupported versions are explicit item errors.
    let mut old_gltf: Value =
        serde_json::from_str(&gltf_json_fixture("hero_tex.png", false, false)).unwrap();
    old_gltf["asset"]["version"] = json!("1.0");
    ws.write(
        "ver/old.gltf",
        serde_json::to_string(&old_gltf).unwrap().as_bytes(),
    );
    let plan = plan_single(&mut ws, item("ver/old.gltf"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("unsupported_gltf_version"));

    let mut old_spine: Value = serde_json::from_str(&spine_fixture_json()).unwrap();
    old_spine["skeleton"]["spine"] = json!("3.7.00");
    ws.write(
        "ver/spine.json",
        serde_json::to_string(&old_spine).unwrap().as_bytes(),
    );
    ws.write("ver/spine.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    let plan = plan_single(&mut ws, item("ver/spine.json"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("unsupported_spine_version"));

    let mut old_live: Value = serde_json::from_str(&live2d_fixture_json()).unwrap();
    old_live["Version"] = json!(2);
    ws.write(
        "ver/live.model3.json",
        serde_json::to_string(&old_live).unwrap().as_bytes(),
    );
    let plan = plan_single(&mut ws, item("ver/live.model3.json"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("unsupported_live2d_version"));

    // Soft dependencies: import succeeds partial with warnings; batch isolation.
    ws.write(
        "soft/gltf/hero.gltf",
        gltf_json_fixture("missing_tex.png", false, false).as_bytes(),
    );
    ws.write("soft/obj/crate.obj", OBJ_FIXTURE.as_bytes());
    ws.write(
        "soft/live/model.model3.json",
        live2d_fixture_json().as_bytes(),
    );
    ws.write("soft/live/model.moc3", &moc3_bytes(4, b"ok"));
    ws.write("soft/live/textures/tex0.png", &texture_png(8, 8));
    ws.write("soft/live/textures/tex1.png", &texture_png(8, 8));
    let mut missing_region: Value = serde_json::from_str(&spine_fixture_json()).unwrap();
    missing_region["skins"][0]["attachments"]["cape"]["cape"]["path"] = json!("ghost_region");
    ws.write(
        "soft/spine/hero.json",
        serde_json::to_string(&missing_region).unwrap().as_bytes(),
    );
    ws.write("soft/spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    ws.write("soft/spine/page1.png", &texture_png(64, 32));
    ws.write("soft/spine/page2.png", &texture_png(64, 32));

    let plan = ws.plan(vec![
        item("soft/gltf/hero.gltf"),
        item("soft/obj/crate.obj"),
        item_with_files(
            "soft/live/model.model3.json",
            vec![
                ("model", "soft/live/model.moc3", "model.moc3"),
                ("texture", "soft/live/textures/tex0.png", "tex0.png"),
                ("texture", "soft/live/textures/tex1.png", "tex1.png"),
            ],
        ),
        item_with_files(
            "soft/spine/hero.json",
            vec![
                ("atlas_metadata", "soft/spine/hero.atlas", "hero.atlas"),
                ("texture", "soft/spine/page1.png", "page1.png"),
                ("texture", "soft/spine/page2.png", "page2.png"),
            ],
        ),
        item("miss/noatlas/hero.json"),
    ]);
    assert_eq!(plan.success_count, 4, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 1, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
        panic!("expected import_commit");
    };
    let soft_ids: Vec<(String, String)> = commit
        .items
        .iter()
        .filter_map(|item| Some((item.asset_id.clone()?, item.version_id.clone()?)))
        .collect();
    assert_eq!(soft_ids.len(), 4);
    let soft_gltf = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: soft_ids[0].0.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("soft gltf inspect");
    assert_eq!(soft_gltf.profile.parse_state, ContentParseState::Partial);
    assert_eq!(
        soft_gltf.profile.preview_state,
        ContentPreviewState::Partial
    );
    assert!(
        soft_gltf
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "missing_texture_dependency")
    );
    let model = soft_gltf.model.expect("model");
    assert!(!model.textures[0].present);
    assert!(
        model.renderable,
        "geometry remains renderable without texture"
    );
    assert_eq!(model.render_state.state, "partial");
    assert!(
        soft_gltf
            .profile
            .dependencies
            .iter()
            .any(|dep| dep.kind == "texture" && !dep.present)
    );
    let soft_gltf_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: soft_ids[0].0.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                views: Some(vec!["front".to_string()]),
                width: Some(32),
                height: Some(32),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("soft gltf preview with base color");
    assert_eq!(
        soft_gltf_preview.preview.processor.id,
        "shiori-model-raster"
    );

    let soft_obj = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: soft_ids[1].0.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("soft obj inspect");
    assert_eq!(soft_obj.profile.parse_state, ContentParseState::Partial);
    assert!(
        soft_obj
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "missing_material_library")
    );

    let soft_live = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: soft_ids[2].0.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("soft live2d inspect");
    assert_eq!(soft_live.profile.parse_state, ContentParseState::Partial);
    let warning_codes: Vec<&str> = soft_live
        .profile
        .warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect();
    assert!(
        warning_codes.contains(&"missing_expression_file"),
        "{warning_codes:?}"
    );
    assert!(
        warning_codes.contains(&"missing_motion_file"),
        "{warning_codes:?}"
    );
    assert!(
        warning_codes.contains(&"missing_optional_dependency"),
        "{warning_codes:?}"
    );
    assert!(
        soft_live
            .units_summary
            .kinds
            .get("live2d_motion")
            .copied()
            .unwrap_or(0)
            == 2
    );

    let soft_spine = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: soft_ids[3].0.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("soft spine inspect");
    assert_eq!(soft_spine.profile.parse_state, ContentParseState::Partial);
    assert!(
        soft_spine
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "missing_atlas_region")
    );
}

#[test]
fn model_bad_geometry_limits_duplicates_and_unsupported_extensions() {
    let mut ws = Workspace::start();
    // Out-of-range face index is a partial warning; valid faces still render.
    ws.write(
        "geo/bad.obj",
        b"o bad\nv -1 -1 0\nv 1 -1 0\nv 0 1 0\nusemtl mat\nf 1 2 99\nf 1 2 3\n",
    );
    let (bad_obj, _) = import_one(&mut ws, item("geo/bad.obj"));
    let bad_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: bad_obj.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("bad obj inspect");
    assert_eq!(bad_inspect.profile.parse_state, ContentParseState::Partial);
    assert!(
        bad_inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "invalid_obj_face_index")
    );
    assert_eq!(bad_inspect.profile.statistics["triangle_count"], json!(1));
    let bad_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: bad_obj.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                views: Some(vec!["front".to_string()]),
                width: Some(32),
                height: Some(32),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("bad obj preview");
    assert_eq!(bad_preview.preview.processor.id, "shiori-model-raster");

    // Vertex budget truncates geometry with a warning.
    let mut big_obj = String::from("o big\nv -1 -1 0\nv 1 -1 0\nv 0 1 0\n");
    for _ in 3..200_001 {
        big_obj.push_str("v 0 0 0\n");
    }
    big_obj.push_str("f 1 2 3\n");
    ws.write("geo/big.obj", big_obj.as_bytes());
    let (big_obj_id, _) = import_one(&mut ws, item("geo/big.obj"));
    let big_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: big_obj_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("big obj inspect");
    assert_eq!(big_inspect.profile.parse_state, ContentParseState::Partial);
    assert!(
        big_inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "model_geometry_truncated")
    );
    assert_eq!(
        big_inspect.profile.statistics["vertex_count"],
        json!(200_000)
    );
    assert_eq!(big_inspect.profile.statistics["triangle_count"], json!(1));

    // Structural node budget is an item error before allocation.
    let many_nodes: Vec<Value> = (0..10_001)
        .map(|i| json!({"name": format!("n{i}")}))
        .collect();
    let limit_gltf = json!({
        "asset": {"version": "2.0"},
        "nodes": many_nodes
    });
    ws.write(
        "geo/nodes.gltf",
        serde_json::to_string(&limit_gltf).unwrap().as_bytes(),
    );
    let plan = plan_single(&mut ws, item("geo/nodes.gltf"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("content_limit_exceeded"));
    assert_eq!(details["limit"], json!("model_nodes"));

    // Accessor out of bufferView bounds fails item parsing.
    let mut bad_accessor: Value =
        serde_json::from_str(&gltf_json_fixture("hero_tex.png", false, false)).unwrap();
    bad_accessor["accessors"][0]["count"] = json!(1_000_000);
    ws.write(
        "geo/accessor.gltf",
        serde_json::to_string(&bad_accessor).unwrap().as_bytes(),
    );
    let plan = plan_single(&mut ws, item("geo/accessor.gltf"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("invalid_model_geometry"));

    // Corrupt GLB declared length fails container validation.
    let mut corrupt_glb = glb_fixture();
    let len = corrupt_glb.len() as u32;
    corrupt_glb[8..12].copy_from_slice(&(len + 4).to_le_bytes());
    ws.write("geo/corrupt.glb", &corrupt_glb);
    let plan = plan_single(&mut ws, item("geo/corrupt.glb"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("invalid_glb"));

    // Duplicate names are disambiguated with #2 and a warning.
    let mut dup_names: Value =
        serde_json::from_str(&gltf_json_fixture("hero_tex.png", false, false)).unwrap();
    dup_names["nodes"][0]["name"] = json!("dup");
    dup_names["nodes"][1]["name"] = json!("dup");
    ws.write(
        "geo/dup.gltf",
        serde_json::to_string(&dup_names).unwrap().as_bytes(),
    );
    ws.write("geo/hero_tex.png", &texture_png(8, 8));
    let (dup_id, _) = import_one(
        &mut ws,
        item_with_files(
            "geo/dup.gltf",
            vec![("texture", "geo/hero_tex.png", "hero_tex.png")],
        ),
    );
    let dup_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: dup_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("dup inspect");
    assert!(
        dup_inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "duplicate_name")
    );
    let dup_nodes = content_units_for(&mut ws.admin, &dup_id, Some("model_node"));
    let previews: Vec<&str> = dup_nodes
        .iter()
        .filter_map(|unit| unit.text_preview.as_deref())
        .collect();
    assert_eq!(previews, vec!["model_node dup", "model_node dup#2"]);

    // Unsupported extension: warning + skipped compressed primitive -> texture fallback.
    let mut ext_gltf: Value =
        serde_json::from_str(&gltf_json_fixture("hero_tex.png", false, true)).unwrap();
    ext_gltf["meshes"][0]["primitives"][0]["extensions"] =
        json!({"KHR_draco_mesh_compression": {"bufferView": 0, "attributes": {"POSITION": 0}}});
    ws.write(
        "geo/ext.gltf",
        serde_json::to_string(&ext_gltf).unwrap().as_bytes(),
    );
    // The fixture references hero_tex.png relative to the primary directory.
    ws.write("geo/hero_tex.png", &texture_png(8, 8));
    let ext_item = item_with_files(
        "geo/ext.gltf",
        vec![("texture", "geo/hero_tex.png", "hero_tex.png")],
    );
    let (ext_id, _) = import_one(&mut ws, ext_item);
    let ext_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ext_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("ext inspect");
    assert_eq!(ext_inspect.profile.parse_state, ContentParseState::Partial);
    let codes: Vec<&str> = ext_inspect
        .profile
        .warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect();
    assert!(codes.contains(&"unsupported_extension"), "{codes:?}");
    assert!(
        codes.contains(&"unsupported_primitive_extension"),
        "{codes:?}"
    );
    assert!(codes.contains(&"no_renderable_geometry"), "{codes:?}");
    let ext_model = ext_inspect.model.expect("ext model");
    assert!(!ext_model.renderable);
    assert_eq!(ext_model.render_state.state, "partial");
    assert_eq!(
        ext_model.render_state.fallback.as_deref(),
        Some("shiori-texture-thumb")
    );
    let ext_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: ext_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                width: Some(32),
                height: Some(32),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("extension fallback preview");
    assert_eq!(ext_preview.preview.processor.id, "shiori-texture-thumb");
    assert_eq!(
        ext_preview
            .preview
            .model
            .expect("ext meta")
            .fallback
            .as_deref(),
        Some("texture_thumb")
    );
    let ext_content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ext_id,
            version_id: None,
            ..Default::default()
        })
        .expect("ext content preview");
    let ext_model_preview = ext_content_preview.model.expect("ext content model");
    assert_eq!(ext_model_preview.previews.len(), 1);
    assert_eq!(
        ext_model_preview.previews[0].fallback.as_deref(),
        Some("texture_thumb")
    );
}

#[test]
fn model_binary_package_reports_and_opaque_unknown() {
    let mut ws = Workspace::start();
    let mut fbx = b"Kaydara FBX Binary  \x00\x1a\x00".to_vec();
    fbx.extend_from_slice(&7400u32.to_le_bytes());
    fbx.extend_from_slice(&[0u8; 16]);
    ws.write("bin/sample.fbx", &fbx);
    ws.write("bin/sample.blend", b"BLENDER-v300");
    ws.write("bin/sample.moc3", &moc3_bytes(4, b"binary moc body"));
    ws.write("bin/sample.skel", b"\x01\x02\x03\x04binary spine skeleton");
    ws.write("bin/unknown.bin", &[0u8, 159, 146, 150, 0, 255, 1, 2, 3, 4]);

    let ids = import_items(
        &mut ws,
        vec![
            item("bin/sample.fbx"),
            item("bin/sample.blend"),
            item("bin/sample.moc3"),
            item("bin/sample.skel"),
            item("bin/unknown.bin"),
        ],
    );
    let expectations: [(usize, &str, &str, &str, Option<Value>); 4] = [
        (0usize, "fbx", "3d", "binary", Some(json!(7400))),
        (1, "blend", "3d", "blend", Some(json!("v300"))),
        (2, "moc3", "live2d", "moc3", None),
        (3, "spine_skel", "spine", "spine", None),
    ];
    for (index, format_id, family, kind, version) in expectations {
        let (asset_id, _) = ids[index].clone();
        let asset = ws.get_asset(&asset_id);
        assert_eq!(asset.asset_class, AssetClass::Model);
        assert_eq!(asset.version.frame_map.mode, FrameStructureMode::None);
        let inspect = ws
            .admin
            .content_inspect(&ContentInspectParams {
                asset_id: asset_id.clone(),
                version_id: None,
                include_units: None,
                units_limit: None,
                units_cursor: None,
            })
            .expect("binary inspect");
        assert_eq!(inspect.capability.format_id, format_id);
        assert_eq!(inspect.capability.asset_class, AssetClass::Model);
        assert_eq!(inspect.profile.parse_state, ContentParseState::Unsupported);
        assert_eq!(
            inspect.profile.preview_state,
            ContentPreviewState::Unsupported
        );
        assert_eq!(inspect.profile.statistics["family"], json!(family));
        if format_id == "moc3" {
            assert_eq!(inspect.profile.statistics["header"]["magic"], json!("MOC3"));
            assert_eq!(inspect.profile.statistics["header"]["version"], json!(4));
        } else if format_id == "spine_skel" {
            assert_eq!(
                inspect.profile.statistics["header"]["header_kind"],
                json!("binary")
            );
        } else {
            assert_eq!(
                inspect.profile.statistics["header"]["header_kind"],
                json!(kind)
            );
            assert_eq!(
                inspect.profile.statistics["header"]["version"],
                version.unwrap()
            );
        }
        let model = inspect.model.expect("binary model summary");
        assert!(model.readable);
        assert!(!model.renderable);
        assert_eq!(model.render_state.state, "unsupported");
        assert_eq!(
            model.render_state.reason.as_deref(),
            Some("unsupported_format")
        );
        let preview = ws
            .admin
            .content_preview(&ContentPreviewParams {
                asset_id: asset_id.clone(),
                version_id: None,
                ..Default::default()
            })
            .expect("binary content preview");
        assert_eq!(preview.kind, ContentPreviewKind::Model);
        assert_eq!(preview.preview_state, ContentPreviewState::Unsupported);
        let preview_model = preview.model.expect("binary preview model");
        assert!(!preview_model.summary.renderable);
        assert!(preview_model.previews.is_empty());
        let preview_error = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: None,
            selector: None,
            inline: Some(false),
        }));
        assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
        assert_eq!(preview_error.details["reason"], json!("unsupported_format"));
        let raw = ws
            .admin
            .content_read(&ContentReadParams {
                asset_id: asset_id.clone(),
                version_id: None,
                file_role: None,
                ordinal: None,
                offset: None,
                max_bytes: None,
            })
            .expect("binary content read");
        assert!(raw.total_size > 0);
        assert_eq!(raw.mime, "application/octet-stream");
    }
    let unknown_asset = ws.get_asset(&ids[4].0);
    assert_eq!(unknown_asset.asset_class, AssetClass::Opaque);
    let unknown_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ids[4].0.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("opaque inspect");
    assert_eq!(unknown_inspect.capability.format_id, "opaque");
    assert_eq!(
        unknown_inspect.profile.parse_state,
        ContentParseState::Unsupported
    );
    assert!(unknown_inspect.model.is_none());
    let formats = ws.admin.content_formats().expect("formats");
    for binary_format in ["fbx", "blend", "moc3", "spine_skel"] {
        let format = formats
            .formats
            .iter()
            .find(|format| format.format_id == binary_format)
            .unwrap();
        assert!(!format.capabilities.parse);
        assert!(!format.capabilities.preview);
        assert!(format.capabilities.export_source);
        assert_eq!(format.supported_versions.len(), 0);
        for renderer in &format.renderers {
            if renderer.id != "shiori-texture-thumb" {
                assert!(!renderer.available, "{binary_format} renderer {renderer:?}");
            }
        }
    }

    // A binary model package with a PNG texture can still use the always
    // available texture thumbnail fallback, consistently across capability,
    // content.preview and previews.model.
    ws.write("bin/textured.moc3", &moc3_bytes(4, b"textured binary body"));
    ws.write("bin/textured.png", &texture_png(16, 16));
    let textured = import_items(
        &mut ws,
        vec![item_with_files(
            "bin/textured.moc3",
            vec![("texture", "bin/textured.png", "textured.png")],
        )],
    );
    let (textured_id, _) = textured[0].clone();
    let textured_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: textured_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("textured binary inspect");
    assert_eq!(
        textured_inspect.profile.statistics["texture_count"],
        json!(1)
    );
    assert_eq!(
        textured_inspect.profile.statistics["texture_files"][0]["present"],
        json!(true)
    );
    assert_eq!(
        textured_inspect.profile.statistics["texture_files"][0]["width"],
        json!(16)
    );
    assert_eq!(
        textured_inspect.capability.preview_state,
        ContentPreviewState::Partial
    );
    let textured_model = textured_inspect.model.expect("textured model summary");
    assert_eq!(textured_model.render_state.state, "unsupported");
    assert_eq!(
        textured_model.render_state.reason.as_deref(),
        Some("unsupported_format")
    );
    assert_eq!(
        textured_model.render_state.fallback.as_deref(),
        Some("shiori-texture-thumb")
    );
    let textured_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: textured_id.clone(),
            version_id: None,
            ..Default::default()
        })
        .expect("textured binary content preview");
    assert_eq!(textured_preview.preview_state, ContentPreviewState::Partial);
    let textured_preview_model = textured_preview.model.expect("textured preview model");
    assert_eq!(textured_preview_model.previews.len(), 1);
    assert_eq!(
        textured_preview_model.previews[0].fallback.as_deref(),
        Some("texture_thumb")
    );
    let textured_manifest = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: textured_id,
            version_id: None,
            selector: None,
            inline: Some(false),
        })
        .expect("textured previews.model");
    assert_eq!(
        textured_manifest
            .preview
            .model
            .as_ref()
            .and_then(|meta| meta.fallback.as_deref()),
        Some("texture_thumb")
    );
}

#[test]
fn model_renderer_disabled_fallback_and_readable_degradation() {
    let mut ws = Workspace::start_env(&[("SHIORI_DISABLE_MODEL_RENDERER", "1")]);
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", true, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    ws.write(
        "models/plain.obj",
        b"o plain\nv -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3\n",
    );
    let ids = import_items(
        &mut ws,
        vec![
            item_with_files(
                "models/hero.gltf",
                vec![("texture", "models/hero_tex.png", "hero_tex.png")],
            ),
            item("models/plain.obj"),
        ],
    );
    let (gltf_id, _) = ids[0].clone();
    let (plain_id, _) = ids[1].clone();
    let formats = ws.admin.content_formats().expect("formats");
    let gltf_format = formats
        .formats
        .iter()
        .find(|format| format.format_id == "gltf_json")
        .unwrap();
    let raster = gltf_format
        .renderers
        .iter()
        .find(|renderer| renderer.id == "shiori-model-raster")
        .unwrap();
    assert!(!raster.available);
    assert_eq!(raster.fallback.as_deref(), Some("shiori-texture-thumb"));
    let thumb = gltf_format
        .renderers
        .iter()
        .find(|renderer| renderer.id == "shiori-texture-thumb")
        .unwrap();
    assert!(thumb.available);

    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("disabled renderer inspect");
    assert_eq!(inspect.capability.parse_state, ContentParseState::Parsed);
    assert_eq!(
        inspect.capability.preview_state,
        ContentPreviewState::Partial
    );
    assert_eq!(inspect.profile.preview_state, ContentPreviewState::Partial);
    assert!(
        inspect
            .capability
            .limitations
            .iter()
            .any(|limit| limit == "model_renderer_disabled")
    );
    assert!(
        inspect
            .capability
            .limitations
            .iter()
            .any(|limit| limit == "texture_thumb_fallback_available")
    );
    let model = inspect.model.expect("model summary");
    assert!(model.readable);
    assert!(!model.renderable);
    assert!(!model.render_state.available);
    assert_eq!(model.render_state.state, "partial");
    assert_eq!(
        model.render_state.reason.as_deref(),
        Some("renderer_disabled")
    );
    assert_eq!(
        model.render_state.fallback.as_deref(),
        Some("shiori-texture-thumb")
    );

    let fallback_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(true),
        })
        .expect("fallback preview");
    assert_eq!(
        fallback_preview.preview.processor.id,
        "shiori-texture-thumb"
    );
    let meta = fallback_preview.preview.model.expect("fallback meta");
    assert_eq!(meta.fallback.as_deref(), Some("texture_thumb"));
    assert_eq!(
        meta.primary_renderer.as_ref().map(|r| r.id.as_str()),
        Some("shiori-model-raster")
    );
    let inline = fallback_preview.inline.expect("fallback inline");
    let fallback_bytes = base64::engine::general_purpose::STANDARD
        .decode(inline.data_base64.as_bytes())
        .expect("base64");
    assert_png(&fallback_bytes);
    let repeat = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("repeat fallback");
    assert_eq!(
        repeat.preview.preview_id,
        fallback_preview.preview.preview_id
    );
    let read_fallback = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: fallback_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read fallback");
    assert_eq!(read_fallback.image_sha256, inline.image_sha256);

    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: gltf_id.clone(),
            version_id: None,
            ..Default::default()
        })
        .expect("disabled content preview");
    let preview_model = content_preview.model.expect("model content preview");
    assert!(preview_model.summary.readable);
    assert!(!preview_model.summary.renderable);
    assert_eq!(preview_model.summary.render_state.state, "partial");
    assert_eq!(preview_model.previews.len(), 1);
    assert_eq!(
        preview_model.previews[0].fallback.as_deref(),
        Some("texture_thumb")
    );
    let read_content_preview = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_model.previews[0].preview_id.clone(),
            max_size: None,
        })
        .expect("read content fallback preview");
    assert!(read_content_preview.byte_length > 0);

    // Source content remains readable when the renderer is disabled.
    let raw = ws
        .admin
        .content_read(&ContentReadParams {
            asset_id: gltf_id,
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: Some(32),
        })
        .expect("source readable");
    assert!(raw.total_size > 0);
    assert!(raw.truncated);

    // Untextured model has no fallback: explicit unsupported state, no import failure.
    let plain_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: plain_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("plain inspect");
    assert_eq!(plain_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(
        plain_inspect.capability.preview_state,
        ContentPreviewState::Unsupported
    );
    let plain_model = plain_inspect.model.expect("plain model");
    assert!(plain_model.readable);
    assert!(!plain_model.renderable);
    assert_eq!(plain_model.render_state.state, "unsupported");
    assert!(plain_model.render_state.fallback.is_none());
    let plain_preview_error = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
        asset_id: plain_id.clone(),
        version_id: None,
        selector: None,
        inline: Some(false),
    }));
    assert_eq!(plain_preview_error.code, ErrorCode::UnsupportedType);
    let plain_content = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: plain_id,
            version_id: None,
            ..Default::default()
        })
        .expect("plain content preview");
    let plain_model_preview = plain_content.model.expect("plain content model");
    assert!(plain_model_preview.previews.is_empty());
    assert_eq!(
        plain_model_preview.summary.render_state.state,
        "unsupported"
    );
}

#[test]
fn model_render_failure_keeps_authority_and_reports_failed_state() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_MODEL_RENDER_FAIL", "1")]);
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", false, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(8, 8));
    let (asset_id, version_id) = import_one(
        &mut ws,
        item_with_files(
            "models/hero.gltf",
            vec![("texture", "models/hero_tex.png", "hero_tex.png")],
        ),
    );
    let before = ws.get_asset(&asset_id);
    let preview_error = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
        asset_id: asset_id.clone(),
        version_id: None,
        selector: None,
        inline: Some(false),
    }));
    assert_eq!(preview_error.code, ErrorCode::InvalidRequest);
    assert_eq!(preview_error.details["reason"], json!("render_failed"));
    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            ..Default::default()
        })
        .expect("render failure still returns summary");
    let model = content_preview.model.expect("model summary");
    assert_eq!(content_preview.preview_state, ContentPreviewState::Failed);
    assert_eq!(
        content_preview.capability.preview_state,
        ContentPreviewState::Failed
    );
    assert!(model.summary.readable);
    assert!(!model.summary.renderable);
    assert_eq!(model.summary.render_state.state, "failed");
    assert_eq!(
        model.summary.render_state.reason.as_deref(),
        Some("render_failed")
    );
    assert!(model.previews.is_empty());
    // Authority remains unchanged and readable.
    let after = ws.get_asset(&asset_id);
    assert_eq!(after.current_version_id, before.current_version_id);
    assert_eq!(after.metadata_revision, before.metadata_revision);
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after render failure");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    let read = ws
        .admin
        .content_read(&ContentReadParams {
            asset_id,
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: Some(16),
        })
        .expect("read after render failure");
    assert!(read.total_size > 0);
}

#[test]
fn model_export_package_roundtrip_preserves_roles_hashes_and_preview() {
    let mut ws = Workspace::start();
    ws.write("spine/hero.json", spine_fixture_json().as_bytes());
    ws.write("spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    ws.write("spine/page1.png", &texture_png(64, 32));
    ws.write("spine/page2.png", &texture_png(64, 32));
    let (asset_id, version_id) = import_one(
        &mut ws,
        item_with_files(
            "spine/hero.json",
            vec![
                ("atlas_metadata", "spine/hero.atlas", "hero.atlas"),
                ("texture", "spine/page1.png", "page1.png"),
                ("texture", "spine/page2.png", "page2.png"),
            ],
        ),
    );
    let original_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selector: Some(ModelPreviewSelector {
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("original preview");
    let original_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: original_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("original read");
    let original_sha = original_read.image_sha256.clone();
    let original_pixels: Vec<String> = original_preview
        .preview
        .frames
        .iter()
        .map(|frame| frame.pixel_sha256.clone())
        .collect();
    let original_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("original inspect");
    let original_stats = original_inspect.profile.statistics.clone();
    let original_kinds = original_inspect.units_summary.kinds.clone();
    let original_asset = ws.get_asset(&asset_id);

    let target = ws._tmp.path().join("model-export");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("pkg".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: None,
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("export-model-spine"),
        )
        .expect("submit export");
    assert_eq!(submit.processor.id, "shiori-export-package");
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "export job: {job:?}");
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("delivery");
    let manifest_json = delivery.manifest_json.expect("manifest json");
    let manifest: Value = serde_json::from_str(&manifest_json).expect("manifest value");
    assert_eq!(
        manifest["items"][0]["processor"]["id"],
        json!("shiori-export-package")
    );
    assert_eq!(
        manifest["items"][0]["source_format"]["format_id"],
        json!("spine_skeleton")
    );
    assert_eq!(manifest["items"][0]["frame_map"]["mode"], json!("none"));
    let source_files = manifest["items"][0]["source_files"].as_array().unwrap();
    assert_eq!(source_files.len(), 4);
    for (index, file_ref) in original_asset.version.file_refs.iter().enumerate() {
        assert_eq!(
            source_files[index]["role"],
            serde_json::to_value(file_ref.role).unwrap()
        );
        assert_eq!(
            source_files[index]["ordinal"].as_u64().unwrap_or(0) as u32,
            file_ref.ordinal
        );
        assert_eq!(
            source_files[index]["blob_sha256"],
            json!(file_ref.blob_sha256)
        );
        assert_eq!(
            source_files[index]["relative_path"],
            json!(file_ref.relative_path)
        );
    }
    let outputs = manifest["items"][0]["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 4);
    let exported_root = target.join("pkg");
    for output in outputs {
        let path = output["path"].as_str().unwrap();
        let bytes = fs::read(exported_root.join(path)).expect("exported output");
        assert_eq!(
            shiori_core::process::auth::sha256_hex(&bytes),
            output["sha256"].as_str().unwrap()
        );
    }
    assert!(
        exported_root
            .join("items/0000/source/spine/hero.json")
            .is_file()
    );
    assert!(
        exported_root
            .join("items/0000/source/spine/hero.atlas")
            .is_file()
    );
    assert!(
        exported_root
            .join("items/0000/source/spine/page1.png")
            .is_file()
    );

    // Re-import the exported source tree into a fresh library and re-parse/preview.
    let mut ws2 = Workspace::start();
    copy_dir_recursive(&exported_root.join("items/0000/source"), &ws2.root);
    let (asset2, version2) = import_one(
        &mut ws2,
        item_with_files(
            "spine/hero.json",
            vec![
                ("atlas_metadata", "spine/hero.atlas", "hero.atlas"),
                ("texture", "spine/page1.png", "page1.png"),
                ("texture", "spine/page2.png", "page2.png"),
            ],
        ),
    );
    let inspect2 = ws2
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset2.clone(),
            version_id: Some(version2.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("reimport inspect");
    assert_eq!(inspect2.capability.format_id, "spine_skeleton");
    assert_eq!(inspect2.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(inspect2.profile.statistics, original_stats);
    assert_eq!(inspect2.units_summary.kinds, original_kinds);
    let preview2 = ws2
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset2,
            version_id: Some(version2),
            selector: Some(ModelPreviewSelector {
                width: Some(64),
                height: Some(64),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("reimport preview");
    let read2 = ws2
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview2.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("reimport read");
    assert_eq!(read2.image_sha256, original_sha);
    let pixels2: Vec<String> = preview2
        .preview
        .frames
        .iter()
        .map(|frame| frame.pixel_sha256.clone())
        .collect();
    assert_eq!(pixels2, original_pixels);
    assert_eq!(
        preview2.preview.processor,
        original_preview.preview.processor
    );
    assert_eq!(
        preview2.preview.model.expect("model meta").selector,
        original_preview.preview.model.expect("orig meta").selector
    );
}

#[test]
fn schema_v20_to_v21_migration_backup_restore_lazy_rebuild_and_index_rebuild() {
    let mut ws = Workspace::start();
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", true, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    let (asset_id, version_id) = import_one(
        &mut ws,
        item_with_files(
            "models/hero.gltf",
            vec![("texture", "models/hero_tex.png", "hero_tex.png")],
        ),
    );
    let original_preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selector: Some(ModelPreviewSelector {
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("original model preview");
    let original_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: original_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("original read");
    let original_image_sha = original_read.image_sha256.clone();
    let original_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("original inspect");
    let original_units_total = original_inspect.units_summary.total;

    // frame_structure.detect returns an explicit unsupported capability for model packages.
    let root_id = ws.add_root();
    let detect_error = expect_api_error(ws.admin.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: "models/hero.gltf".to_string(),
        },
    ));
    assert_eq!(detect_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        detect_error.details["reason"],
        json!("unsupported_asset_class")
    );
    let capability = detect_error.details["capability"].clone();
    assert_eq!(capability["asset_class"], json!("model"));
    assert_eq!(capability["format_id"], json!("gltf_json"));
    assert_eq!(capability["preview_via"], json!("content.preview"));

    ws.stop();
    // Simulate a schema v20 library: remove v21 marker and restore the reserved model row.
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute_batch(
            "DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (21, 22, 23);
             UPDATE asset_classes
             SET support_status = 'reserved',
                 description = 'Reserved for 3D, Spine and Live2D model packages (phase 5.3).'
             WHERE class_id = 'model';",
        )
        .expect("downgrade schema");
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(20);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    ws.restart();
    let info = ws.admin.admin_server_info().expect("info after migration");
    assert_eq!(info.server.library_schema_version, 23);
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v20-to-v23-")),
        "{backups:?}"
    );
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let status: String = db
            .query_row(
                "SELECT support_status FROM asset_classes WHERE class_id = 'model'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "supported");
        let profiles: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM content_profiles WHERE version_id = ?1",
                [&version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            profiles, 1,
            "content profile data preserved across migration"
        );
    }
    let migrated_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after migration");
    assert_eq!(migrated_inspect.capability.format_id, "gltf_json");
    assert_eq!(migrated_inspect.units_summary.total, original_units_total);
    assert_eq!(ws.get_asset(&asset_id).current_version_id, version_id);

    // Backup v21 validation and negative checks for the model class row.
    let backup_parent = ws._tmp.path().join("backup-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("good").to_string_lossy().into_owned(),
            },
            Some("backup-v21"),
        )
        .expect("create backup");
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("verify backup");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.library_schema_version, Some(23));

    let bad_model = ws._tmp.path().join("bad-v21-model");
    copy_dir_recursive(Path::new(&backup.path), &bad_model);
    {
        let db = Connection::open(bad_model.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE asset_classes SET support_status = 'reserved' WHERE class_id = 'model'",
            [],
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_model, |_| {});
    let verify_bad = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: bad_model.to_string_lossy().into_owned(),
        })
        .expect("verify bad model class");
    assert!(!verify_bad.valid);
    assert!(
        verify_bad
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue.detail.as_deref().is_some_and(
                    |detail| detail.contains("schema v21") && detail.contains("model")
                )),
        "{verify_bad:?}"
    );

    let bad_restore = ws._tmp.path().join("bad-v21-restore");
    copy_dir_recursive(Path::new(&backup.path), &bad_restore);
    {
        let db = Connection::open(bad_restore.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE asset_classes SET support_status = 'reserved' WHERE class_id = 'model'",
            [],
        )
        .unwrap();
    }
    rehash_backup_manifest(&bad_restore, |_| {});
    let restore_error = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: bad_restore.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-v21-target")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            Some("restore-bad-v21"),
        ),
    );
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("backup_path"));
    let restore_detail = serde_json::to_string(&restore_error.details).unwrap_or_default();
    assert!(
        restore_detail.contains("schema v21") && restore_detail.contains("model"),
        "{restore_error:?}"
    );

    // Restore a good backup to a new path; derived content is cleared and lazily rebuilt.
    let restore_target = ws._tmp.path().join("restored-v21");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v21"),
        )
        .expect("restore backup");
    assert_eq!(restore.library_schema_version, 23);
    assert!(restore.derived_cleared);
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        for table in ["content_profiles", "content_units", "derived_outputs"] {
            let count: i64 = db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "restored {table} must be cleared");
        }
    }
    let restored_runtime = ws._tmp.path().join("restored-runtime");
    let restored_log = ws._tmp.path().join("restored-core.log");
    let (restored_proc, mut restored_admin) = CoreProc::start(
        &restore_target,
        &restored_runtime,
        &restored_log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
        ],
    );
    let restored_info = restored_admin.admin_server_info().expect("restored info");
    assert_eq!(restored_info.server.library_schema_version, 23);
    // Lazy content rebuild from the restored authoritative package.
    let restored_inspect = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("restored inspect lazy rebuild");
    assert_eq!(restored_inspect.capability.format_id, "gltf_json");
    assert_eq!(restored_inspect.units_summary.total, original_units_total);
    assert_eq!(
        restored_inspect.profile.statistics["triangle_count"],
        json!(4)
    );
    let restored_preview = restored_admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selector: Some(ModelPreviewSelector {
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("restored preview");
    let restored_read = restored_admin
        .previews_read(&PreviewReadParams {
            preview_id: restored_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("restored preview read");
    assert_eq!(restored_read.image_sha256, original_image_sha);

    // Search documents reconcile from the rebuilt content units.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = search_model(
            &mut restored_admin,
            Some("hero_quad"),
            SearchFilters::default(),
        );
        if result.items.iter().any(|item| item.asset_id == asset_id) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "restored search timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }

    // Index rebuild clears preview caches/documents; content and previews recover.
    let rebuild = restored_admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::Search),
            },
            Some("rebuild-model-index"),
        )
        .expect("rebuild index");
    assert!(rebuild.cleared_search_documents >= 1);
    assert!(rebuild.cleared_derived_outputs >= 1);
    assert!(rebuild.removed_preview_files >= 1);
    let missing_old = expect_api_error(restored_admin.previews_read(&PreviewReadParams {
        preview_id: restored_preview.preview.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(missing_old.code, ErrorCode::NotFound);
    let rebuilt_preview = restored_admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selector: Some(ModelPreviewSelector {
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("preview after rebuild");
    let rebuilt_read = restored_admin
        .previews_read(&PreviewReadParams {
            preview_id: rebuilt_preview.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read after rebuild");
    assert_eq!(rebuilt_read.image_sha256, original_image_sha);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = search_model(
            &mut restored_admin,
            Some("hero_quad"),
            SearchFilters::default(),
        );
        if result.items.iter().any(|item| item.asset_id == asset_id) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "rebuilt search timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    let restored_inspect_after = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id,
            version_id: Some(version_id),
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect after rebuild");
    assert_eq!(
        restored_inspect_after.units_summary.total,
        original_units_total
    );
    restored_proc.stop();
}

#[test]
fn model_duplicate_texture_basenames_resolve_by_path_and_role_ordinal() {
    let mut ws = Workspace::start();
    ws.write(
        "same/model.model3.json",
        serde_json::to_string(&json!({
            "Version": 3,
            "Name": "SameName",
            "FileReferences": {
                "Moc": "model.moc3",
                "Textures": ["a/tex.png", "b/tex.png"],
                "Expressions": [],
                "Motions": {}
            }
        }))
        .unwrap()
        .as_bytes(),
    );
    ws.write("same/model.moc3", &moc3_bytes(3, b"moc body"));
    ws.write("same/a/tex.png", &texture_png(16, 16));
    ws.write("same/b/tex.png", &texture_png(8, 8));
    let (asset_id, _) = import_one(
        &mut ws,
        item_with_files(
            "same/model.model3.json",
            vec![
                ("model", "same/model.moc3", "model.moc3"),
                ("texture", "same/a/tex.png", "tex.png"),
                ("texture", "same/b/tex.png", "tex.png"),
            ],
        ),
    );
    let asset = ws.get_asset(&asset_id);
    let textures: Vec<_> = asset
        .version
        .file_refs
        .iter()
        .filter(|file| file.role == FileRole::Texture)
        .collect();
    assert_eq!(textures.len(), 2);
    assert_eq!(textures[0].ordinal, 0);
    assert_eq!(textures[1].ordinal, 1);
    assert_eq!(textures[0].relative_path.as_deref(), Some("same/a/tex.png"));
    assert_eq!(textures[1].relative_path.as_deref(), Some("same/b/tex.png"));
    assert_eq!(textures[0].name, "tex.png");
    assert_eq!(textures[1].name, "tex.png");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("inspect same-name textures");
    let model = inspect.model.expect("model");
    assert_eq!(model.textures.len(), 2);
    assert_eq!(
        model.textures[0].relative_path.as_deref(),
        Some("same/a/tex.png")
    );
    assert_eq!(
        model.textures[1].relative_path.as_deref(),
        Some("same/b/tex.png")
    );
    let units = content_units_for(&mut ws.admin, &asset_id, Some("live2d_texture"));
    assert_eq!(units.len(), 2);
    assert_eq!(units[0].relative_path.as_deref(), Some("same/a/tex.png"));
    assert_eq!(units[1].relative_path.as_deref(), Some("same/b/tex.png"));
    let preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: None,
            selector: Some(ModelPreviewSelector {
                width: Some(48),
                height: Some(48),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("same-name texture preview");
    assert_eq!(preview.preview.frames.len(), 2);
    assert_eq!(
        preview.preview.frames[0].source_file,
        Some(FileRole::Texture)
    );
    assert_eq!(preview.preview.frames[0].source_file_ordinal, 0);
    assert_eq!(
        preview.preview.frames[1].source_file,
        Some(FileRole::Texture)
    );
    assert_eq!(preview.preview.frames[1].source_file_ordinal, 1);
    assert_ne!(
        preview.preview.frames[0].pixel_sha256,
        preview.preview.frames[1].pixel_sha256
    );
}

#[test]
fn model_dependency_paths_are_strict_and_texture_units_search_by_path() {
    let mut ws = Workspace::start();
    // Basename fallback must not bind other/missing.png for textures/missing.png.
    ws.write(
        "depstrict/hero.gltf",
        gltf_json_fixture("textures/missing.png", false, false).as_bytes(),
    );
    ws.write("depstrict/other/missing.png", &texture_png(8, 8));
    // Descriptor-directory relative resolution and exact package-path resolution.
    ws.write(
        "deppos/sub/rel.gltf",
        gltf_json_fixture("textures/rel.png", false, false).as_bytes(),
    );
    ws.write("deppos/sub/textures/rel.png", &texture_png(8, 8));
    ws.write(
        "deppos/exact/exact.gltf",
        gltf_json_fixture("deppos/exact/tex/exact.png", false, false).as_bytes(),
    );
    ws.write("deppos/exact/tex/exact.png", &texture_png(8, 8));
    // Path-search fixtures (glTF and OBJ).
    ws.write(
        "p53g/hero.gltf",
        gltf_json_fixture("p53texdir/probe.png", false, false).as_bytes(),
    );
    ws.write("p53g/p53texdir/probe.png", &texture_png(8, 8));
    ws.write(
        "p53obj/crate.obj",
        b"mtllib crate.mtl\no crate\nv -1 -1 0\nv 1 -1 0\nv 0 1 0\nvt 0 0\nf 1/1 2/1 3/1\n",
    );
    ws.write(
        "p53obj/crate.mtl",
        b"newmtl wood\nKd 0.5 0.5 0.5\nmap_Kd p53objdir/probe.png\n",
    );
    ws.write("p53obj/p53objdir/probe.png", &texture_png(8, 8));

    let ids = import_items(
        &mut ws,
        vec![
            item_with_files(
                "depstrict/hero.gltf",
                vec![("texture", "depstrict/other/missing.png", "missing.png")],
            ),
            item_with_files(
                "deppos/sub/rel.gltf",
                vec![("texture", "deppos/sub/textures/rel.png", "rel.png")],
            ),
            item_with_files(
                "deppos/exact/exact.gltf",
                vec![("texture", "deppos/exact/tex/exact.png", "exact.png")],
            ),
            item_with_files(
                "p53g/hero.gltf",
                vec![("texture", "p53g/p53texdir/probe.png", "probe.png")],
            ),
            item_with_files(
                "p53obj/crate.obj",
                vec![
                    ("material", "p53obj/crate.mtl", "crate.mtl"),
                    ("texture", "p53obj/p53objdir/probe.png", "probe.png"),
                ],
            ),
        ],
    );
    let (missing_id, _) = ids[0].clone();
    let (rel_id, _) = ids[1].clone();
    let (exact_id, _) = ids[2].clone();
    let (path_gltf_id, _) = ids[3].clone();
    let (path_obj_id, _) = ids[4].clone();

    let missing_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: missing_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(200),
            units_cursor: None,
        })
        .expect("missing texture inspect");
    assert_eq!(
        missing_inspect.profile.parse_state,
        ContentParseState::Partial
    );
    let missing_model = missing_inspect.model.expect("missing model");
    assert!(!missing_model.textures[0].present);
    assert_eq!(
        missing_model.textures[0].relative_path.as_deref(),
        Some("textures/missing.png")
    );
    assert!(
        missing_inspect
            .profile
            .dependencies
            .iter()
            .any(|dep| dep.kind == "texture" && !dep.present && dep.path == "textures/missing.png")
    );
    assert!(
        missing_inspect
            .profile
            .dependencies
            .iter()
            .all(|dep| { !(dep.kind == "texture" && dep.path.contains("other/missing.png")) })
    );
    let missing_units = content_units_for(&mut ws.admin, &missing_id, Some("model_texture"));
    assert_eq!(
        missing_units[0].relative_path.as_deref(),
        Some("textures/missing.png")
    );
    assert!(
        missing_units[0]
            .text_preview
            .as_deref()
            .is_some_and(|text| text.contains("textures/missing.png"))
    );

    for (asset_id, expected) in [
        (rel_id, "deppos/sub/textures/rel.png"),
        (exact_id, "deppos/exact/tex/exact.png"),
    ] {
        let inspect = ws
            .admin
            .content_inspect(&ContentInspectParams {
                asset_id,
                version_id: None,
                include_units: None,
                units_limit: None,
                units_cursor: None,
            })
            .expect("resolved texture inspect");
        let model = inspect.model.expect("model");
        assert!(model.textures[0].present, "{expected}");
        assert_eq!(model.textures[0].relative_path.as_deref(), Some(expected));
    }

    // Hard dependency basename fallback is rejected for buffers and Live2D moc3.
    let hard_gltf = json!({
        "asset": {"version": "2.0"},
        "buffers": [{"uri": "buffers/missing.bin", "byteLength": 4}]
    });
    ws.write(
        "dephard/hard.gltf",
        serde_json::to_string(&hard_gltf).unwrap().as_bytes(),
    );
    ws.write("dephard/other/missing.bin", &[1u8, 2, 3, 4]);
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "dephard/hard.gltf",
            vec![("other", "dephard/other/missing.bin", "missing.bin")],
        ),
    );
    let (code, details) = plan_error(&plan, 0);
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert_eq!(details["reason"], json!("missing_dependency"));
    assert_eq!(details["dependency"], json!("buffers/missing.bin"));

    ws.write(
        "dephard/live/model.model3.json",
        serde_json::to_string(&json!({
            "Version": 4,
            "Name": "DepHard",
            "FileReferences": {
                "Moc": "art/model.moc3",
                "Textures": [],
                "Expressions": [],
                "Motions": {}
            }
        }))
        .unwrap()
        .as_bytes(),
    );
    ws.write("dephard/live/other/model.moc3", &moc3_bytes(4, b"body"));
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "dephard/live/model.model3.json",
            vec![("model", "dephard/live/other/model.moc3", "model.moc3")],
        ),
    );
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("missing_dependency"));
    assert_eq!(details["dependency"], json!("art/model.moc3"));

    // Texture unit text includes the package-relative path for directory hits.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = search_model(&mut ws.admin, Some("p53texdir"), SearchFilters::default());
        if result
            .items
            .iter()
            .any(|item| item.asset_id == path_gltf_id)
        {
            let item = result
                .items
                .iter()
                .find(|item| item.asset_id == path_gltf_id)
                .expect("gltf hit");
            assert!(
                item.content_locations
                    .as_ref()
                    .is_some_and(|locations| locations
                        .iter()
                        .any(|location| location.kind == "model_texture")),
                "{:?}",
                item.content_locations
            );
            break;
        }
        assert!(std::time::Instant::now() < deadline, "path search timeout");
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = search_model(&mut ws.admin, Some("p53objdir"), SearchFilters::default());
        if result.items.iter().any(|item| item.asset_id == path_obj_id) {
            let item = result
                .items
                .iter()
                .find(|item| item.asset_id == path_obj_id)
                .expect("obj hit");
            assert!(
                item.content_locations
                    .as_ref()
                    .is_some_and(|locations| locations
                        .iter()
                        .any(|location| location.kind == "model_texture")),
                "{:?}",
                item.content_locations
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "obj path search timeout"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
}

#[test]
fn spine_bone_cycle_and_atlas_region_bounds_validation() {
    let mut ws = Workspace::start();
    // Mutual parent cycle A -> B -> A must be rejected.
    let mut cycle: Value = serde_json::from_str(&spine_fixture_json()).unwrap();
    cycle["bones"][0]["parent"] = json!("hip");
    ws.write(
        "spinecycle/hero.json",
        serde_json::to_string(&cycle).unwrap().as_bytes(),
    );
    ws.write("spinecycle/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    ws.write("spinecycle/page1.png", &texture_png(64, 32));
    ws.write("spinecycle/page2.png", &texture_png(64, 32));
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "spinecycle/hero.json",
            vec![
                ("atlas_metadata", "spinecycle/hero.atlas", "hero.atlas"),
                ("texture", "spinecycle/page1.png", "page1.png"),
                ("texture", "spinecycle/page2.png", "page2.png"),
            ],
        ),
    );
    let (code, details) = plan_error(&plan, 0);
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert_eq!(details["reason"], json!("invalid_spine_skeleton"));
    assert!(
        plan.items[0]
            .error
            .as_ref()
            .is_some_and(|error| error.message.contains("cycle"))
    );

    // Out-of-bounds atlas region is a partial warning and is not rendered.
    let bad_atlas =
        SPINE_ATLAS_FIXTURE.replacen("xy: 0, 0\n  size: 32, 32", "xy: 60, 0\n  size: 32, 32", 1);
    assert_ne!(bad_atlas, SPINE_ATLAS_FIXTURE);
    ws.write("spinebounds/hero.json", spine_fixture_json().as_bytes());
    ws.write("spinebounds/hero.atlas", bad_atlas.as_bytes());
    ws.write("spinebounds/page1.png", &texture_png(64, 32));
    ws.write("spinebounds/page2.png", &texture_png(64, 32));
    let (bounds_id, _) = import_one(
        &mut ws,
        item_with_files(
            "spinebounds/hero.json",
            vec![
                ("atlas_metadata", "spinebounds/hero.atlas", "hero.atlas"),
                ("texture", "spinebounds/page1.png", "page1.png"),
                ("texture", "spinebounds/page2.png", "page2.png"),
            ],
        ),
    );
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: bounds_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("bounds inspect");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Partial);
    assert!(
        inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "atlas_region_out_of_bounds")
    );
    let preview = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: bounds_id,
            version_id: None,
            selector: Some(ModelPreviewSelector {
                width: Some(32),
                height: Some(32),
                ..Default::default()
            }),
            inline: Some(false),
        })
        .expect("bounds preview");
    assert_eq!(preview.preview.processor.id, "shiori-spine-collage");
    assert!(
        preview
            .preview
            .frames
            .iter()
            .any(|frame| frame.frame_key == "cape/cape"),
        "{:?}",
        preview.preview.frames
    );
}

#[test]
fn disabled_model_fallback_validates_selector_values() {
    let mut ws = Workspace::start_env(&[("SHIORI_DISABLE_MODEL_RENDERER", "1")]);
    ws.write("spine/hero.json", spine_fixture_json().as_bytes());
    ws.write("spine/hero.atlas", SPINE_ATLAS_FIXTURE.as_bytes());
    ws.write("spine/page1.png", &texture_png(64, 32));
    ws.write("spine/page2.png", &texture_png(64, 32));
    ws.write("live/model.model3.json", live2d_fixture_json().as_bytes());
    ws.write("live/model.moc3", &moc3_bytes(4, b"body"));
    ws.write("live/textures/tex0.png", &texture_png(16, 16));
    ws.write("live/textures/tex1.png", &texture_png(16, 16));
    let ids = import_items(
        &mut ws,
        vec![
            item_with_files(
                "spine/hero.json",
                vec![
                    ("atlas_metadata", "spine/hero.atlas", "hero.atlas"),
                    ("texture", "spine/page1.png", "page1.png"),
                    ("texture", "spine/page2.png", "page2.png"),
                ],
            ),
            item_with_files(
                "live/model.model3.json",
                vec![
                    ("model", "live/model.moc3", "model.moc3"),
                    ("texture", "live/textures/tex0.png", "tex0.png"),
                    ("texture", "live/textures/tex1.png", "tex1.png"),
                ],
            ),
        ],
    );
    let spine_id = ids[0].0.clone();
    let live_id = ids[1].0.clone();

    let selector = |skin: Option<&str>, animation: Option<&str>, expression: Option<&str>| {
        ModelPreviewSelector {
            skin: skin.map(str::to_string),
            animation: animation.map(str::to_string),
            expression: expression.map(str::to_string),
            width: Some(32),
            height: Some(32),
            ..Default::default()
        }
    };
    let expect_unknown =
        |admin: &mut ApiClient, asset_id: &str, value: ModelPreviewSelector, field: &str| {
            let error = expect_api_error(admin.previews_model(&PreviewsModelParams {
                asset_id: asset_id.to_string(),
                version_id: None,
                selector: Some(value),
                inline: Some(false),
            }));
            assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
            assert_eq!(error.details["reason"], json!("unknown_selector_value"));
            assert_eq!(error.details["field"], json!(field));
        };
    expect_unknown(
        &mut ws.admin,
        &spine_id,
        selector(Some("ghost"), None, None),
        "selector.skin",
    );
    expect_unknown(
        &mut ws.admin,
        &spine_id,
        selector(None, Some("ghost"), None),
        "selector.animation",
    );
    expect_unknown(
        &mut ws.admin,
        &live_id,
        selector(None, Some("ghost"), None),
        "selector.animation",
    );
    expect_unknown(
        &mut ws.admin,
        &live_id,
        selector(None, None, Some("ghost")),
        "selector.expression",
    );

    let spine_fallback = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: spine_id,
            version_id: None,
            selector: Some(selector(Some("default"), Some("walk"), None)),
            inline: Some(false),
        })
        .expect("valid spine selector fallback");
    assert_eq!(spine_fallback.preview.processor.id, "shiori-texture-thumb");
    let live_fallback = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: live_id,
            version_id: None,
            selector: Some(selector(None, Some("Idle"), Some("happy"))),
            inline: Some(false),
        })
        .expect("valid live2d selector fallback");
    assert_eq!(live_fallback.preview.processor.id, "shiori-texture-thumb");
}

#[test]
fn model_cached_primary_preview_refuses_rebuild_when_renderer_disabled() {
    let mut ws = Workspace::start();
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", false, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    let (asset_id, version_id) = import_one(
        &mut ws,
        item_with_files(
            "models/hero.gltf",
            vec![("texture", "models/hero_tex.png", "hero_tex.png")],
        ),
    );
    let selector = ModelPreviewSelector {
        width: Some(48),
        height: Some(48),
        ..Default::default()
    };
    let primary = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selector: Some(selector.clone()),
            inline: Some(false),
        })
        .expect("primary preview");
    let primary_cache = ws
        .library
        .join("derived/previews")
        .join(format!("{}.png", primary.preview.preview_id));
    fs::remove_file(&primary_cache).expect("remove primary cache");

    ws.stop();
    ws.envs
        .push(("SHIORI_DISABLE_MODEL_RENDERER".to_string(), "1".to_string()));
    ws.restart();
    let refused = expect_api_error(ws.admin.previews_read(&PreviewReadParams {
        preview_id: primary.preview.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(refused.code, ErrorCode::UnsupportedType);
    assert_eq!(refused.details["reason"], json!("renderer_unavailable"));
    assert!(!primary_cache.exists());

    // Explicit fallback manifests can still be rebuilt from textures.
    let fallback = ws
        .admin
        .previews_model(&PreviewsModelParams {
            asset_id,
            version_id: Some(version_id),
            selector: Some(selector),
            inline: Some(true),
        })
        .expect("fallback preview");
    assert_eq!(fallback.preview.processor.id, "shiori-texture-thumb");
    let fallback_cache = ws
        .library
        .join("derived/previews")
        .join(format!("{}.png", fallback.preview.preview_id));
    fs::remove_file(&fallback_cache).expect("remove fallback cache");
    let rebuilt = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: fallback.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("fallback rebuild");
    assert_eq!(
        rebuilt.image_sha256,
        fallback.inline.expect("inline").image_sha256
    );
}

#[test]
fn restored_search_repairs_content_without_inspect() {
    let mut ws = Workspace::start();
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", false, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    let (asset_id, _) = import_one(
        &mut ws,
        item_with_files(
            "models/hero.gltf",
            vec![("texture", "models/hero_tex.png", "hero_tex.png")],
        ),
    );
    let backup_parent = ws._tmp.path().join("restore-search-backup");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_parent.join("good").to_string_lossy().into_owned(),
            },
            Some("backup-restore-search"),
        )
        .expect("backup");
    let restore_target = ws._tmp.path().join("restored-search-library");
    ws.admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-search"),
        )
        .expect("restore");
    let restored_runtime = ws._tmp.path().join("restored-search-runtime");
    let restored_log = ws._tmp.path().join("restored-search-core.log");
    let (restored_proc, mut restored_admin) = CoreProc::start(
        &restore_target,
        &restored_runtime,
        &restored_log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
        ],
    );

    // Direct filter and query search repair content profiles/units without
    // any prior content.inspect call.
    let filtered = search_model(
        &mut restored_admin,
        None,
        SearchFilters {
            model_family: Some("3d".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(filtered.items.len(), 1, "{filtered:?}");
    assert_eq!(filtered.items[0].asset_id, asset_id);
    let by_mesh = search_model(
        &mut restored_admin,
        Some("hero_quad"),
        SearchFilters::default(),
    );
    assert_eq!(by_mesh.items.len(), 1, "{by_mesh:?}");
    assert!(
        by_mesh.items[0]
            .content_locations
            .as_ref()
            .is_some_and(|locations| !locations.is_empty()),
        "{:?}",
        by_mesh.items[0].content_locations
    );
    let facets = restored_admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["model_family".to_string()]),
        })
        .expect("restored model facets");
    assert_eq!(
        facets.fields[0].values[0].value, "3d",
        "{:?}",
        facets.fields
    );
    assert_eq!(facets.fields[0].values[0].count, 1);
    restored_proc.stop();
}

#[test]
fn model_text_and_texture_budgets() {
    let mut ws = Workspace::start();

    // Aggregate decoded texture budget (16 images fit, the 17th exceeds).
    let tile = encode_png(1024, 1024, &vec![0u8; 1024 * 1024 * 4]);
    let images: Vec<Value> = (0..17)
        .map(|index| json!({"uri": format!("t{index}.png")}))
        .collect();
    let textures: Vec<Value> = (0..17).map(|index| json!({"source": index})).collect();
    ws.write(
        "budget/many.gltf",
        serde_json::to_string(&json!({
            "asset": {"version": "2.0"},
            "images": images,
            "textures": textures
        }))
        .unwrap()
        .as_bytes(),
    );
    let mut files = Vec::new();
    for index in 0..17 {
        let name = format!("t{index}.png");
        ws.write(&format!("budget/{name}"), &tile);
        files.push(FileSpec {
            role: FileRole::Texture,
            source: format!("budget/{name}"),
            name: Some(name),
        });
    }
    let plan = plan_single(
        &mut ws,
        ImportManifestItem {
            source: "budget/many.gltf".to_string(),
            files: Some(files),
            metadata: None,
            placement: None,
            frame_structure: None,
        },
    );
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("content_limit_exceeded"));
    assert_eq!(details["limit"], json!("model_texture_pixels"));
    assert_eq!(details["limit_value"], json!(16_777_216u64));

    // Oversized GLB JSON chunk.
    let json_length = 8 * 1024 * 1024 + 4;
    let total = 12 + 8 + json_length;
    let mut glb = Vec::with_capacity(total);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total as u32).to_le_bytes());
    glb.extend_from_slice(&(json_length as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    let mut json_chunk = br#"{"asset":{"version":"2.0"}}"#.to_vec();
    json_chunk.resize(json_length, b' ');
    glb.extend_from_slice(&json_chunk);
    ws.write("budget/huge.glb", &glb);
    let plan = plan_single(&mut ws, item("budget/huge.glb"));
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("content_limit_exceeded"));
    assert_eq!(details["limit"], json!("model_input_bytes"));

    // Oversized OBJ material library.
    ws.write(
        "budget/obj.obj",
        b"mtllib big.mtl\no a\nv -1 -1 0\nv 1 -1 0\nv 0 1 0\nf 1 2 3\n",
    );
    ws.write("budget/big.mtl", &vec![b'#'; 8 * 1024 * 1024 + 1]);
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "budget/obj.obj",
            vec![("material", "budget/big.mtl", "big.mtl")],
        ),
    );
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("content_limit_exceeded"));
    assert_eq!(details["limit"], json!("model_input_bytes"));

    // Oversized Spine atlas description.
    ws.write("budget/spine.json", spine_fixture_json().as_bytes());
    ws.write("budget/spine.atlas", &vec![b'x'; 8 * 1024 * 1024 + 1]);
    let plan = plan_single(
        &mut ws,
        item_with_files(
            "budget/spine.json",
            vec![("atlas_metadata", "budget/spine.atlas", "spine.atlas")],
        ),
    );
    let (_, details) = plan_error(&plan, 0);
    assert_eq!(details["reason"], json!("content_limit_exceeded"));
    assert_eq!(details["limit"], json!("model_input_bytes"));
}

#[test]
fn model_content_preview_pause_and_internal_errors() {
    let mut ws = Workspace::start();
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", false, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    let (asset_id, version_id) = import_one(
        &mut ws,
        item_with_files(
            "models/hero.gltf",
            vec![("texture", "models/hero_tex.png", "hero_tex.png")],
        ),
    );
    ws.admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused_preview = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
        asset_id: asset_id.clone(),
        version_id: None,
        selector: Some(ModelPreviewSelector {
            width: Some(32),
            height: Some(32),
            ..Default::default()
        }),
        inline: Some(false),
    }));
    assert_eq!(paused_preview.code, ErrorCode::Conflict);
    assert_eq!(paused_preview.details["reason"], json!("derived_paused"));
    let paused_content = expect_api_error(ws.admin.content_preview(&ContentPreviewParams {
        asset_id: asset_id.clone(),
        version_id: None,
        ..Default::default()
    }));
    assert_eq!(paused_content.code, ErrorCode::Conflict);
    assert_eq!(paused_content.details["reason"], json!("derived_paused"));
    let preview_dir = ws.library.join("derived/previews");
    if let Ok(entries) = fs::read_dir(&preview_dir) {
        let cached: Vec<_> = entries
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("pv_"))
            .collect();
        assert!(cached.is_empty(), "paused preview must not write cache");
    }
    ws.admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    ws.admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id),
            ..Default::default()
        })
        .expect("content preview after resume");

    // Missing authoritative blob is an Internal error, not a swallowed render failure.
    let asset = ws.get_asset(&asset_id);
    let primary_sha = asset
        .version
        .file_refs
        .iter()
        .find(|file| file.role == FileRole::Primary)
        .expect("primary ref")
        .blob_sha256
        .clone();
    let blob_path = ws
        .library
        .join("blobs")
        .join(&primary_sha[..2])
        .join(&primary_sha[2..4])
        .join(&primary_sha);
    fs::remove_file(&blob_path).expect("remove primary blob");
    let internal = expect_api_error(ws.admin.content_preview(&ContentPreviewParams {
        asset_id,
        version_id: None,
        ..Default::default()
    }));
    assert_eq!(internal.code, ErrorCode::Internal, "{internal:?}");
}

#[test]
fn model_missing_textures_without_geometry_do_not_claim_fallback() {
    let mut ws = Workspace::start();
    let gltf = json!({
        "asset": {"version": "2.0"},
        "nodes": [{"name": "empty"}],
        "materials": [{"name": "mat", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "textures": [{"source": 0}],
        "images": [{"uri": "missing.png"}]
    });
    ws.write(
        "notext/empty.gltf",
        serde_json::to_string(&gltf).unwrap().as_bytes(),
    );
    let (asset_id, version_id) = import_one(&mut ws, item("notext/empty.gltf"));
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("no-texture inspect");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Partial);
    let model = inspect.model.expect("model");
    assert!(!model.renderable);
    assert_eq!(model.render_state.state, "unsupported");
    assert!(model.render_state.fallback.is_none());
    assert_eq!(
        inspect.capability.preview_state,
        ContentPreviewState::Unsupported
    );
    let preview_error = expect_api_error(ws.admin.previews_model(&PreviewsModelParams {
        asset_id: asset_id.clone(),
        version_id: Some(version_id),
        selector: None,
        inline: Some(false),
    }));
    assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        preview_error.details["reason"],
        json!("renderer_unavailable")
    );
    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id,
            version_id: None,
            ..Default::default()
        })
        .expect("no-texture content preview");
    assert!(
        content_preview
            .model
            .expect("model preview")
            .previews
            .is_empty()
    );
    assert_eq!(
        content_preview.preview_state,
        ContentPreviewState::Unsupported
    );
}

#[test]
fn previews_get_model_capability_reflects_disabled_renderer() {
    let mut ws = Workspace::start();
    ws.write(
        "models/hero.gltf",
        gltf_json_fixture("hero_tex.png", false, false).as_bytes(),
    );
    ws.write("models/hero_tex.png", &texture_png(16, 16));
    let (asset_id, _) = import_one(
        &mut ws,
        item_with_files(
            "models/hero.gltf",
            vec![("texture", "models/hero_tex.png", "hero_tex.png")],
        ),
    );
    ws.stop();
    ws.envs
        .push(("SHIORI_DISABLE_MODEL_RENDERER".to_string(), "1".to_string()));
    ws.restart();
    let error = expect_api_error(ws.admin.previews_get(&PreviewsGetParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(error.code, ErrorCode::UnsupportedType);
    assert_eq!(error.details["preview_method"], json!("previews.model"));
    assert_eq!(
        error.details["capability"]["preview_state"],
        json!("partial"),
        "{error:?}"
    );
    assert!(
        error.details["capability"]["limitations"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == "model_renderer_disabled")),
        "{error:?}"
    );
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id,
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect disabled");
    assert_eq!(
        inspect.capability.preview_state,
        ContentPreviewState::Partial
    );
}
