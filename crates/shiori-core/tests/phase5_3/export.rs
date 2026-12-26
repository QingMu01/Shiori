use super::support::*;
use super::*;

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
