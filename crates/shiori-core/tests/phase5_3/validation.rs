use super::support::*;
use super::*;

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
