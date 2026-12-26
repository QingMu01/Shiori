use super::support::*;
use super::*;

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
