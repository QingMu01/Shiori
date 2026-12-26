use super::support::*;
use super::*;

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
