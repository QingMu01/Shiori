use super::support::*;
use super::*;

#[test]
fn pluggable_processor_switch_and_unavailable() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    // First run with default processor.
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::A)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: manifest.clone(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan default");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit default");
    let job = wait_job(&mut admin, &commit.job_id);
    let asset_id = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result.items[0].asset_id.clone().unwrap(),
        other => panic!("unexpected job result: {other:?}"),
    };
    let default_manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("default preview");
    assert_eq!(default_manifest.processor.id, "shiori-frame-preview");
    let default_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: default_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read default");
    proc.stop();

    // Second run with lossless-crop test processor selected.
    let (mut proc2, mut admin2) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_PREVIEW_PROCESSORS", "lossless-crop"),
        ],
    );
    let alt_manifest = admin2
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("alt preview");
    assert_eq!(alt_manifest.processor.id, "lossless-crop-preview");
    assert_ne!(alt_manifest.preview_id, default_manifest.preview_id);
    assert_eq!(alt_manifest.frames.len(), default_manifest.frames.len());
    for (left, right) in alt_manifest
        .frames
        .iter()
        .zip(default_manifest.frames.iter())
    {
        assert_eq!(left.frame_key, right.frame_key);
        assert_eq!(left.source_rect, right.source_rect);
        assert_eq!(left.preview_rect, right.preview_rect);
        assert_eq!(left.fingerprint, right.fingerprint);
        assert_eq!(left.pixel_sha256, right.pixel_sha256);
    }
    let alt_read = admin2
        .previews_read(&PreviewReadParams {
            preview_id: alt_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read alt");
    let alt_png = base64::engine::general_purpose::STANDARD
        .decode(&alt_read.data_base64)
        .unwrap();
    let default_png = base64::engine::general_purpose::STANDARD
        .decode(&default_read.data_base64)
        .unwrap();
    let _ = &default_png;
    let (_w, _h, alt_rgba) = decode_png_rgba(&alt_png);
    let (_w2, _h2, default_rgba) = decode_png_rgba(&default_png);
    assert_eq!(alt_rgba, default_rgba);
    // Both cache entries are distinct and recorded with their processor ids.
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'preview' AND version_id IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(count >= 2);
        let alt_proc: String = db
            .query_row(
                "SELECT processor_id FROM derived_outputs WHERE cache_key = ?1",
                rusqlite::params![alt_manifest.preview_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(alt_proc, "lossless-crop-preview");
    }
    proc2.stop();

    // Third run back on default can still read the old default cache.
    let (mut proc3, mut admin3) = start_core(&library, &runtime, &log);
    let old_read = admin3
        .previews_read(&PreviewReadParams {
            preview_id: default_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("old default cache");
    assert_eq!(old_read.preview.processor.id, "shiori-frame-preview");
    proc3.stop();

    // Disabled default processor returns clear unsupported error.
    let (mut proc4, mut admin4) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_DISABLE_DEFAULT_PROCESSOR", "1"),
        ],
    );
    let unavailable = expect_api_error(admin4.previews_get(&PreviewsGetParams {
        asset_id,
        version_id: None,
        kind: PreviewKind::Filmstrip,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(unavailable.code, ErrorCode::UnsupportedType);
    assert_eq!(
        unavailable.details.get("reason").and_then(Value::as_str),
        Some("processor_unavailable")
    );
    proc4.stop();
}
