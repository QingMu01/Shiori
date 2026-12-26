use super::support::*;
use super::*;

#[test]
fn atlas_formats_parse_geometry_sequences_and_missing_dependencies() {
    let mut ws = Workspace::start();
    write_atlas_fixtures(&ws);
    let items = vec![
        item_with_files(
            "atlas/aseprite.json",
            vec![("texture", "atlas/hero.png", "hero.png")],
        ),
        item_with_files(
            "atlas/texturepacker.json",
            vec![("texture", "atlas/hero.png", "hero.png")],
        ),
        item_with_files(
            "atlas/libgdx.atlas",
            vec![("texture", "atlas/hero.png", "hero.png")],
        ),
        item_with_files(
            "atlas/spine.atlas",
            vec![
                ("texture", "atlas/page1.png", "page1.png"),
                ("texture", "atlas/page2.png", "page2.png"),
            ],
        ),
        item_with_files("atlas/aseprite.json", vec![]),
        item("atlas/missing-doc.txt"),
        item_with_files(
            "atlas/spine.atlas",
            vec![("texture", "atlas/page1.png", "page1.png")],
        ),
    ];
    ws.write("atlas/missing-doc.txt", b"plain document fallback");
    let plan = ws.plan(items);
    assert_eq!(plan.success_count, 5, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 2);
    let failed = plan.items.iter().find(|item| item.index == 4).unwrap();
    assert!(!failed.ok);
    assert_eq!(
        failed.error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        failed
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("missing_dependency")
    );
    let missing_page = plan.items.iter().find(|item| item.index == 6).unwrap();
    assert!(!missing_page.ok);
    assert_eq!(
        missing_page.error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        missing_page
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("missing_dependency")
    );
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");

    let JobResult::ImportCommit(commit_result) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    let ids: Vec<(String, String)> = commit_result
        .items
        .iter()
        .filter_map(|value| Some((value.asset_id.clone()?, value.version_id.clone()?)))
        .collect();
    let aseprite_asset = ws.get_asset(&ids[0].0);
    let tp_asset = ws.get_asset(&ids[1].0);
    let libgdx_asset = ws.get_asset(&ids[2].0);
    let spine_asset = ws.get_asset(&ids[3].0);
    assert_eq!(aseprite_asset.asset_class, AssetClass::FrameSequence);
    assert_eq!(tp_asset.asset_class, AssetClass::FrameSequence);
    assert_eq!(libgdx_asset.asset_class, AssetClass::FrameSequence);
    assert_eq!(spine_asset.asset_class, AssetClass::FrameSequence);

    let frames = |asset: &AssetView| -> Vec<FrameGeometry> {
        asset
            .version
            .frame_map
            .frames
            .iter()
            .map(|frame| {
                (
                    frame.key.clone(),
                    frame.rect,
                    frame.rotated,
                    frame.trim,
                    frame.pivot,
                )
            })
            .collect()
    };
    let ap = frames(&aseprite_asset);
    let tp = frames(&tp_asset);
    let lg = frames(&libgdx_asset);
    assert_eq!(ap.len(), 2);
    assert_eq!(tp.len(), 2);
    assert_eq!(lg.len(), 2);
    assert_eq!(
        ap[0].1,
        Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16
        }
    );
    assert_eq!(
        ap[1].1,
        Rect {
            x: 16,
            y: 0,
            width: 12,
            height: 16
        }
    );
    assert_eq!(ap[1].2, Some(true));
    assert_eq!(
        ap[1].3,
        Some(Rect {
            x: 2,
            y: 4,
            width: 16,
            height: 12
        })
    );
    assert_eq!(tp[1].1, ap[1].1);
    assert_eq!(tp[1].2, ap[1].2);
    assert_eq!(tp[1].3, ap[1].3);
    assert_eq!(lg[1].1, ap[1].1);
    assert_eq!(lg[1].2, ap[1].2);
    assert_eq!(lg[1].3, ap[1].3);
    assert_eq!(ap[0].4, Some(Point { x: 8, y: 8 }));
    assert_eq!(tp[0].4, Some(Point { x: 8, y: 8 }));
    assert_eq!(ap[1].4, Some(Point { x: 9, y: 8 }));
    assert_eq!(tp[1].4, Some(Point { x: 9, y: 8 }));
    // Play order and frame tags are consistent across formats.
    assert_eq!(aseprite_asset.version.sequences[0].name, "play");
    assert_eq!(
        aseprite_asset.version.sequences[0].frames,
        vec!["first".to_string(), "second".to_string()]
    );
    assert_eq!(
        aseprite_asset.version.sequences[0].frame_durations_ms,
        Some(vec![100, 200])
    );
    assert_eq!(
        tp_asset.version.sequences[0].frames,
        vec!["first".to_string(), "second".to_string()]
    );
    assert_eq!(
        libgdx_asset.version.sequences[0].frames,
        vec!["first".to_string(), "second".to_string()]
    );
    // Multi-page Spine atlas with duplicate region names.
    assert_eq!(spine_asset.version.frame_map.frames.len(), 3);
    let spine_keys: Vec<&str> = spine_asset
        .version
        .frame_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .collect();
    assert_eq!(spine_keys, vec!["reg", "reg#2", "other"]);
    assert_eq!(
        spine_asset.version.frame_map.frames[2].source_file_ordinal,
        1
    );
    let spine_file_refs: Vec<(FileRole, Option<String>)> = spine_asset
        .version
        .file_refs
        .iter()
        .map(|file_ref| (file_ref.role, file_ref.relative_path.clone()))
        .collect();
    assert!(spine_file_refs.iter().any(
        |(role, path)| *role == FileRole::Texture && path.as_deref() == Some("atlas/page2.png")
    ));
    assert!(
        spine_file_refs
            .iter()
            .any(|(role, path)| *role == FileRole::Primary
                && path.as_deref() == Some("atlas/spine.atlas"))
    );

    // Content queries expose profile and format capability for frame packages.
    let formats = ws.admin.content_formats().expect("formats");
    let format_ids: Vec<&str> = formats
        .formats
        .iter()
        .map(|format| format.format_id.as_str())
        .collect();
    for expected in [
        "aseprite_json",
        "texture_packer_json",
        "libgdx_atlas",
        "spine_atlas",
        "godot_tres",
        "unity_meta",
        "plain_text",
        "markdown",
        "csv",
        "tsv",
        "srt",
        "webvtt",
        "ass",
        "html",
        "svg",
        "pdf",
        "zip",
        "opaque",
    ] {
        assert!(
            format_ids.contains(&expected),
            "missing format {expected}: {format_ids:?}"
        );
    }
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ids[0].0.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect atlas");
    assert_eq!(inspect.profile.format_id, "aseprite_json");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert!(inspect.capability.preview_via.as_deref() == Some("previews.get"));
    assert_eq!(inspect.units_summary.total, 0);
    // Draft previews were built for the atlas frames.
    assert!(
        !plan.items[0]
            .draft
            .as_ref()
            .unwrap()
            .draft_previews
            .is_empty()
    );

    // Frame packages still use previews.get.
    let preview = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: ids[0].0.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("first".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("atlas frame preview");
    assert_eq!(preview.frames.len(), 1);
    assert_eq!(preview.frames[0].frame_key, "first");
    // content.preview explains that frame packages render through previews.get.
    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[0].0.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("content preview frame");
    assert_eq!(content_preview.kind, ContentPreviewKind::Unsupported);
    assert_eq!(
        content_preview.capability.preview_via.as_deref(),
        Some("previews.get")
    );

    // Export the spine package as source_files and re-parse the exported files.
    let target = ws._tmp.path().join("export-spine");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("bundle".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: ids[3].0.clone(),
                    version_id: Some(ids[3].1.clone()),
                }],
            },
            Some("export-spine"),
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
    let manifest_json = delivery.manifest_json.expect("manifest");
    let manifest: Value = serde_json::from_str(&manifest_json).expect("manifest json");
    assert_eq!(
        manifest["items"][0]["processor"]["id"],
        json!("shiori-export-package")
    );
    assert_eq!(
        manifest["items"][0]["source_format"]["format_id"],
        json!("spine_atlas")
    );
    let exported_root = target.join("bundle");
    assert_eq!(
        fs::read(exported_root.join("items/0000/source/atlas/page1.png")).unwrap(),
        texture_png(32, 16)
    );
    assert!(
        exported_root
            .join("items/0000/source/atlas/spine.atlas")
            .is_file()
    );
    // Re-import the exported package through a fresh workspace to verify the parser
    // reads the same geometry from the exported files.
    let mut ws2 = Workspace::start();
    let exported_target = target.join("bundle");
    ws2.root = ws2._tmp.path().join("reimport");
    // Copy exported files into ws2 import root.
    copy_dir_recursive(&exported_target.join("items/0000/source"), &ws2.root);
    let items2 = vec![item_with_files(
        "atlas/spine.atlas",
        vec![
            ("texture", "atlas/page1.png", "page1.png"),
            ("texture", "atlas/page2.png", "page2.png"),
        ],
    )];
    let plan2 = ws2.plan(items2);
    assert_eq!(plan2.success_count, 1, "reimport plan: {plan2:?}");
    let job2 = ws2.commit_plan(&plan2);
    assert_eq!(job2.status, JobStatus::Succeeded, "reimport job: {job2:?}");
    let JobResult::ImportCommit(commit2) = job2.result.expect("job2 result") else {
        panic!("expected import_commit");
    };
    let asset_id2 = commit2.items[0].asset_id.clone().unwrap();
    let asset2 = ws2.get_asset(&asset_id2);
    assert_eq!(asset2.version.frame_map.frames.len(), 3);
    assert_eq!(
        spine_asset.version.frame_map.frames[1].rect,
        asset2.version.frame_map.frames[1].rect
    );
    ws.stop();
}

// ---------------------------------------------------------------------------
// Engine descriptions
// ---------------------------------------------------------------------------

#[test]
fn godot_and_unity_descriptions_parse_dependencies_and_reparse_on_replace() {
    let mut ws = Workspace::start();
    ws.write("engine/hero.png", &texture_png(32, 16));
    ws.write(
        "engine/hero.tres",
        br#"[gd_resource type="SpriteFrames" load_steps=5 format=3]

[ext_resource type="Texture2D" path="res://res/hero.png" id="1_tex"]

[sub_resource type="AtlasTexture" id="AtlasTexture_1"]
atlas = ExtResource("1_tex")
region = Rect2(0, 0, 16, 16)

[sub_resource type="AtlasTexture" id="AtlasTexture_2"]
atlas = ExtResource("1_tex")
region = Rect2(16, 0, 16, 16)

[resource]
animations = [{
"frames": [{
"duration": 1.0,
"texture": SubResource("AtlasTexture_1")
}, {
"duration": 1.0,
"texture": SubResource("AtlasTexture_2")
}],
"loop": false,
"name": &"walk",
"speed": 10.0
}, {
"frames": [{
"duration": 2.0,
"texture": SubResource("AtlasTexture_1")
}],
"loop": true,
"name": &"idle",
"speed": 5.0
}]
"#,
    );
    ws.write("engine/unity.png", &texture_png(64, 64));
    ws.write(
        "engine/unity.png.meta",
        br#"fileFormatVersion: 2
guid: 0123456789abcdef0123456789abcdef
TextureImporter:
  spriteMode: 2
  spritePixelsToUnits: 100
  spriteSheet:
    serializedVersion: 2
    sprites:
    - serializedVersion: 2
      name: hero_0
      rect:
        serializedVersion: 2
        x: 0
        y: 0
        width: 16
        height: 16
      alignment: 0
      pivot: {x: 0.5, y: 0.5}
    - serializedVersion: 2
      name: hero_1
      rect:
        serializedVersion: 2
        x: 16
        y: 0
        width: 16
        height: 16
      alignment: 0
      pivot: {x: 0.5, y: 0.5}
"#,
    );
    let plan = ws.plan(vec![
        item_with_files(
            "engine/hero.tres",
            vec![("texture", "engine/hero.png", "res/hero.png")],
        ),
        item_with_files(
            "engine/unity.png.meta",
            vec![("texture", "engine/unity.png", "unity.png")],
        ),
        item_with_files("engine/hero.tres", vec![]),
    ]);
    assert_eq!(plan.success_count, 2, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 1);
    assert_eq!(
        plan.items[2].error.as_ref().unwrap().details["reason"],
        json!("missing_dependency")
    );
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let JobResult::ImportCommit(commit_result) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    let items = &commit_result.items;
    let godot_asset = ws.get_asset(items[0].asset_id.as_deref().unwrap());
    let unity_asset = ws.get_asset(items[1].asset_id.as_deref().unwrap());
    assert_eq!(godot_asset.version.frame_map.frames.len(), 2);
    assert_eq!(godot_asset.version.sequences.len(), 2);
    let walk = godot_asset
        .version
        .sequences
        .iter()
        .find(|seq| seq.name == "walk")
        .unwrap();
    assert_eq!(walk.frames.len(), 2);
    assert!(!walk.loop_play);
    assert_eq!(walk.frame_durations_ms, Some(vec![100, 100]));
    let idle = godot_asset
        .version
        .sequences
        .iter()
        .find(|seq| seq.name == "idle")
        .unwrap();
    assert!(idle.loop_play);
    assert_eq!(idle.frame_durations_ms, Some(vec![400]));
    assert_eq!(
        godot_asset.version.file_refs[0].relative_path.as_deref(),
        Some("engine/hero.tres")
    );
    assert_eq!(unity_asset.version.frame_map.frames.len(), 2);
    assert_eq!(unity_asset.version.frame_map.frames[0].key, "hero_0");
    assert_eq!(
        unity_asset.version.frame_map.frames[0].rect,
        Rect {
            x: 0,
            y: 48,
            width: 16,
            height: 16
        }
    );
    assert_eq!(unity_asset.version.frame_map.frames[1].rect.x, 16);
    assert_eq!(
        unity_asset.version.frame_map.frames[0].pivot,
        Some(Point { x: 8, y: 8 })
    );
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: items[0].asset_id.clone().unwrap(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect godot");
    assert_eq!(inspect.profile.format_id, "godot_tres");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);

    // Replace the Godot package with a new texture/region; content profile must
    // be re-parsed and the old version content derived rows cleaned.
    ws.write("engine/hero2.png", &texture_png(64, 32));
    ws.write(
        "engine/hero2.tres",
        br#"[gd_resource type="AtlasTexture" load_steps=2 format=3]

[ext_resource type="Texture2D" path="res://res/hero2.png" id="1_tex"]

[resource]
atlas = ExtResource("1_tex")
region = Rect2(0, 0, 24, 24)
"#,
    );
    let old_version_id = items[0].version_id.clone().unwrap();
    let replace_root_id = ws.add_root();
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: items[0].asset_id.clone().unwrap(),
                expected_version: old_version_id.clone(),
                root_id: Some(replace_root_id),
                upload_id: None,
                source: "engine/hero2.tres".to_string(),
                files: Some(vec![FileSpec {
                    role: FileRole::Texture,
                    source: "engine/hero2.png".to_string(),
                    name: Some("res/hero2.png".to_string()),
                }]),
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-godot"),
        )
        .expect("replace godot");
    assert!(replaced.applied);
    let new_version_id = replaced.current_version_id.clone();
    assert_eq!(replaced.version.as_ref().unwrap().frame_map.frames.len(), 1);
    let conn = Connection::open(ws.library.join("catalog.db")).unwrap();
    let old_profile: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM content_profiles WHERE version_id = ?1",
            rusqlite::params![old_version_id],
            |row| row.get(0),
        )
        .unwrap();
    let new_profile: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM content_profiles WHERE version_id = ?1",
            rusqlite::params![new_version_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_profile, 0);
    assert_eq!(new_profile, 1);
    let inspect_new = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: items[0].asset_id.clone().unwrap(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect replaced");
    assert_eq!(inspect_new.profile.format_id, "godot_tres");
    assert_eq!(inspect_new.profile.subtype.as_deref(), Some("godot_tres"));
    assert_eq!(inspect_new.units_summary.total, 0);
    ws.stop();
}

// ---------------------------------------------------------------------------
// Text, table, subtitle, HTML/SVG documents and search locations
// ---------------------------------------------------------------------------

#[test]
fn atlas_rotation_degrees_and_libgdx_index_sequences() {
    let mut ws = Workspace::start();
    ws.write("atlas/page.png", &texture_png(32, 16));
    ws.write(
        "atlas/spine_degrees.atlas",
        b"page.png\nsize: 32, 16\nreg_a\n  bounds: 0, 0, 16, 8\n  rotate: 90\nreg_b\n  bounds: 16, 0, 16, 8\n  degrees: 90\n",
    );
    ws.write(
        "atlas/spine_bad_degrees.atlas",
        b"page.png\nsize: 32, 16\nreg180\n  bounds: 0, 0, 16, 8\n  degrees: 180\n",
    );
    ws.write(
        "atlas/libgdx_index.atlas",
        b"page.png\nsize: 32, 16\nwalk\n  rotate: false\n  xy: 0, 0\n  size: 16, 16\n  orig: 16, 16\n  offset: 0, 0\n  index: 1\nwalk\n  rotate: false\n  xy: 16, 0\n  size: 16, 16\n  orig: 16, 16\n  offset: 0, 0\n  index: 0\npanel\n  rotate: false\n  xy: 0, 0\n  size: 8, 8\n  orig: 8, 8\n  offset: 0, 0\n  index: -1\n  split: 2, 2, 2, 2\n  pad: 1, 1, 1, 1\n",
    );
    let plan = ws.plan(vec![
        item_with_files(
            "atlas/spine_degrees.atlas",
            vec![("texture", "atlas/page.png", "page.png")],
        ),
        item_with_files(
            "atlas/spine_bad_degrees.atlas",
            vec![("texture", "atlas/page.png", "page.png")],
        ),
        item_with_files(
            "atlas/libgdx_index.atlas",
            vec![("texture", "atlas/page.png", "page.png")],
        ),
    ]);
    assert_eq!(plan.success_count, 2, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 1);
    let bad = plan.items[1].error.as_ref().expect("error");
    assert_eq!(bad.code, ErrorCode::InvalidRequest);
    assert_eq!(bad.details["reason"], json!("unsupported_atlas_rotation"));
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let spine_id = commit.items[0].asset_id.clone().unwrap();
    let libgdx_id = commit.items[2].asset_id.clone().unwrap();

    let spine_asset = ws.get_asset(&spine_id);
    assert_eq!(spine_asset.version.frame_map.frames.len(), 2);
    for (index, frame) in spine_asset.version.frame_map.frames.iter().enumerate() {
        assert_eq!(frame.rotated, Some(true), "frame {index}");
        assert_eq!(
            frame.rect,
            Rect {
                x: (index as u32) * 16,
                y: 0,
                width: 16,
                height: 8
            }
        );
    }

    let libgdx_asset = ws.get_asset(&libgdx_id);
    assert_eq!(libgdx_asset.version.frame_map.frames.len(), 3);
    let frame_keys: Vec<&str> = libgdx_asset
        .version
        .frame_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .collect();
    assert_eq!(frame_keys, vec!["walk", "walk#2", "panel"]);
    let walk_sequence = libgdx_asset
        .version
        .sequences
        .iter()
        .find(|sequence| sequence.name == "walk")
        .expect("walk sequence");
    assert_eq!(walk_sequence.frames, vec!["walk#2", "walk"]);
    assert_eq!(walk_sequence.fps, Some(12.0));
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: libgdx_id,
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect libgdx");
    assert_eq!(inspect.profile.format_id, "libgdx_atlas");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Partial);
    assert!(
        inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "atlas_nine_patch_not_represented"),
        "{:?}",
        inspect.profile.warnings
    );
    let regions = inspect.profile.statistics["regions"]
        .as_array()
        .expect("regions statistics");
    let panel = regions
        .iter()
        .find(|region| region["region"] == json!("panel"))
        .expect("panel region");
    assert_eq!(panel["index"], json!(-1));
    assert!(panel["split"].is_string());
    assert!(panel["pad"].is_string());

    let formats = ws.admin.content_formats().expect("formats");
    let libgdx_format = formats
        .formats
        .iter()
        .find(|format| format.format_id == "libgdx_atlas")
        .expect("libgdx format");
    assert_eq!(
        libgdx_format.supported_versions,
        vec!["classic".to_string()]
    );
    assert!(
        libgdx_format
            .limitations
            .iter()
            .any(|limitation| limitation.contains("nine-patch"))
    );
    let spine_format = formats
        .formats
        .iter()
        .find(|format| format.format_id == "spine_atlas")
        .expect("spine format");
    assert!(
        spine_format
            .limitations
            .iter()
            .any(|limitation| limitation.contains("0 and 90"))
    );
    ws.stop();
}
