use super::support::*;
use super::*;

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
    let (mut restored_proc, mut restored_admin) = start_core(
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
