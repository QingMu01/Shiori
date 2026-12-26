use super::*;

pub(crate) fn step2_exports(st: &mut JointState) {
    let source = &mut st.source;
    let target = &mut st.target;
    let effect_asset = st.effect_asset.clone();
    let effect_v1 = st.effect_v1.clone();
    let effect_v3 = st.effect_v3.clone();
    let clip = st.clip.clone();
    let spine_asset = st.spine_asset.clone();
    let spine_version = st.spine_version.clone();
    let spine_blob = st.spine_blob.clone();

    // Manifest exports: frames, timed frames, source package and previews.
    let frames_export = export_and_verify(
        &mut *source,
        &effect_asset,
        Some(&effect_v3),
        frames_spec(),
        "phase7-frames",
    );
    assert_eq!(frames_export.success_count, 1);
    assert!(frames_export.items[0].output_count >= 7);
    if let Some((clip_id, clip_version)) = &clip {
        let timed_export = export_and_verify(
            &mut *source,
            clip_id,
            Some(clip_version),
            timed_export_spec(800, 1600, Rational::new(12, 1)),
            "phase7-timed",
        );
        assert_eq!(timed_export.success_count, 1);
        assert!(timed_export.items[0].output_count > 0);
        let delivery = source
            .admin
            .deliveries_get(&DeliveriesGetParams {
                delivery_id: timed_export.delivery_id.clone(),
                include_manifest: Some(true),
            })
            .expect("timed delivery");
        let manifest: Value =
            serde_json::from_str(delivery.manifest_json.as_deref().expect("timed manifest"))
                .expect("timed manifest json");
        let timed_frames = &manifest["items"][0]["timed_frames"];
        assert_eq!(
            timed_frames["plan"]["target_count"].as_u64(),
            Some(u64::from(timed_export.items[0].output_count))
        );
        assert_eq!(
            timed_frames["frames"].as_array().unwrap().len(),
            timed_export.items[0].output_count as usize
        );
    }
    let source_export = export_and_verify(
        &mut *target,
        &spine_asset,
        Some(&spine_version),
        source_files_spec(),
        "phase7-source-package",
    );
    assert_eq!(source_export.success_count, 1);
    let source_delivery = target
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: source_export.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("source package delivery");
    let source_manifest: Value = serde_json::from_str(
        source_delivery
            .manifest_json
            .as_deref()
            .expect("source package manifest"),
    )
    .expect("source manifest json");
    let source_files = source_manifest["items"][0]["source_files"]
        .as_array()
        .expect("source files");
    assert_eq!(source_files.len(), 4);
    let primary_entry = source_files
        .iter()
        .find(|entry| entry["role"] == json!("primary"))
        .expect("primary source entry");
    assert_eq!(primary_entry["blob_sha256"], json!(spine_blob));
    let frame_preview = source
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: effect_asset.clone(),
            version_id: Some(effect_v1.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("historical frame preview");
    let frame_read = source
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: frame_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("historical frame read");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(
            base64::engine::general_purpose::STANDARD
                .decode(&frame_read.data_base64)
                .expect("preview png")
        ),
        frame_read.image_sha256
    );
}
