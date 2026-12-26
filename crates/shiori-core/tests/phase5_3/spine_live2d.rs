use super::support::*;
use super::*;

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
